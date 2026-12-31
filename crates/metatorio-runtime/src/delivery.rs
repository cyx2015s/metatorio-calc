//! Bind a complete solve to its own World before sharing it with providers.
//! Settlement can also be checked offline. Binding live entities cannot.
use crate::{
    MechanicId, ScopedSolution, SolveResult, SolveSnapshot, SolveStatus, analysis::PlanColumn,
    flow::FlowKey, solve::ScopeSnapshot,
};
use metatorio_core::dual_var::role as port;
use metatorio_core::{Context, DualVar, LocalActivity, Location, Resource, expand::physical_at};
use metatorio_factorio_output::{
    ActivityPorts, FlowChannel, MechanicSolution, Settlement, Solution, SolvedActivity,
};
use std::collections::{HashMap, HashSet};

mod replay;
#[cfg(test)]
mod tests;

impl<T> ScopeSnapshot<T> {
    // A calculation has already resolved the profile, activity bindings
    // and budgets. Only recheck identity, then replay the measured ports.
    fn check_delivery(&self, result: &ScopedSolution) -> Result<(), String> {
        if result.project != self.project
            || result.report.context_generation != Some(self.context_generation)
            || !result.belongs_to(self.version())
        {
            return Err("求解结果与工厂快照的工作区、项目、版本或数据目录不符。".into());
        }
        Ok(())
    }
}

impl SolveSnapshot {
    /// Read a cached result with the production rules captured by this snapshot.
    pub fn delivery<'a>(&'a self, result: &'a ScopedSolution) -> Result<Solution<'a>, String> {
        self.check_delivery(result)?;
        self.replay_point(result)
    }

    /// Check a detached result against the current physical rows and
    /// boundary receipts. This cannot certify edits, budgets or provenance,
    /// and never grants a provider a live activity binding.
    pub fn settlement(&self, result: &SolveResult) -> Result<Settlement<Resource>, String> {
        Ok(self.replay_point(result)?.settlement)
    }

    fn replay_point<'a>(&'a self, result: &'a SolveResult) -> Result<Solution<'a>, String> {
        let SolveStatus::Solved { mechanics, .. } = &result.status else {
            return Err("工厂未求解成功。".into());
        };
        let frame = self.frame();
        let home = frame.environment.default_location();
        let enabled = frame.enabled_by_id().map_err(|e| e.to_string())?;
        let inputs = self.universe_inputs();
        let mut games = HashMap::new();
        let costs = &self.selected.settings.orbital_transport_costs;
        let activities = bind(
            &enabled,
            mechanics,
            |m, reported| m.location().or(home.as_ref()) == reported,
            |m, rate| match m {
                PlanColumn::Local { activity, location } => {
                    let site = location.as_ref().or(home.as_ref());
                    let game = inputs.cached(&mut games, site);
                    local_ports(activity, &Context::new(&self.store, game), rate, site)
                }
                PlanColumn::Cargo(cargo) => {
                    // Public grams, not the private LP grade used to match a lift.
                    let (ports, _) = crate::universe::transport_column(
                        &self.store,
                        cargo.link(),
                        cargo.transport,
                        &cargo.item,
                        costs,
                        None,
                    )?;
                    Ok(ActivityPorts {
                        working: ports.into_iter().map(|(k, v)| (k, v * rate)).collect(),
                        fuel: Vec::new(),
                    })
                }
            },
        )?;
        let (store, _, bound, access) = inputs.parts();
        let settlement = bound.receipts(result, store, access)?;
        replay::check(&activities, &settlement)?;
        Ok(Solution {
            factory: frame.id,
            environment: &frame.environment,
            label: self.name(),
            store: &self.store,
            activities,
            enabled,
            settlement,
        })
    }
}

fn local_ports(
    local: &LocalActivity,
    ctx: &Context<'_>,
    amount: f64,
    site: Option<&Location>,
) -> Result<ActivityPorts<Resource>, String> {
    let ports = physical_at(local.components(), ctx, site)?.ok_or("无法展开为有效生产列")?;
    let scale = |(key, v): (Resource, f64)| (key, v * amount);
    Ok(ActivityPorts {
        working: ports.working.into_iter().map(scale).collect(),
        fuel: ports.fuel.into_iter().map(scale).collect(),
    })
}

fn bind<'a, D, K: FlowKey>(
    enabled: &HashMap<MechanicId, &'a D>,
    rows: impl IntoIterator<Item = &'a MechanicSolution, IntoIter: ExactSizeIterator>,
    matches_site: impl Fn(&D, Option<&Location>) -> bool,
    mut expand: impl FnMut(&'a D, f64) -> Result<ActivityPorts<K>, String>,
) -> Result<Vec<SolvedActivity<'a, D, K>>, String> {
    let rows = rows.into_iter();
    let mut seen = HashSet::with_capacity(rows.len());
    let mut activities = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row.mechanic;
        let Some(&definition) = enabled.get(&id) else {
            return Err(format!("已求解的机制 #{} 不存在或未启用。", id.0));
        };
        if !matches_site(definition, row.location.as_ref()) {
            return Err(format!("机制 #{} 的求解位置与配置不符。", id.0));
        }
        if !seen.insert(id) {
            return Err(format!(
                "已求解的机制 #{} 重复，无法确定对应的物理负载",
                id.0
            ));
        }
        if !row.amount.is_finite() || row.amount < 0. || !row.cost.is_finite() {
            return Err(format!("机制 #{} 的求解用量或成本无效。", id.0));
        }
        let ports = if row.amount == 0. {
            ActivityPorts {
                working: Vec::new(),
                fuel: Vec::new(),
            }
        } else {
            expand(definition, row.amount).map_err(|e| format!("机制 #{} {e}", id.0))?
        };
        if ports.iter().any(|(_, rate)| !rate.is_finite()) {
            return Err(format!("机制 #{} 的交付速率无效。", id.0));
        }
        activities.push(SolvedActivity {
            row,
            definition,
            ports,
        });
    }
    check_draws(&activities)?;
    Ok(activities)
}

/// Metered draws occur only at burners. A source can serve multiple
/// machines, unmetered burns and a direct energy order. Check both ends of
/// the recorded draws without assigning the unmetered remainder.
fn check_draws<D, K: FlowKey>(activities: &[SolvedActivity<'_, D, K>]) -> Result<(), String> {
    if !activities.iter().any(|a| a.row.fuel_draws.is_some()) {
        return Ok(());
    }
    let mut sources: HashMap<_, _> = activities
        .iter()
        .filter_map(|a| {
            let (key, supplied) = a
                .ports
                .iter()
                .find(|(k, v)| k.flow().is::<port::ItemFuelSupply>() && *v > 0.)?;
            matches!(a.row.channel(key.flow()), FlowChannel::Fuel(_))
                .then_some((a.row.mechanic, (key, supplied, 0.)))
        })
        .collect();
    let exceeds =
        |watts: f64, available: f64| !watts.is_finite() || watts - available > 1e-8 * available;
    for a in activities {
        let Some(draws) = &a.row.fuel_draws else {
            continue;
        };
        let id = a.row.mechanic;
        let Some((demand, rate)) = a
            .ports
            .iter()
            .find(|(k, v)| k.flow().is::<port::ItemFuel>() && *v < 0.)
        else {
            return Err(format!("机制 #{} 没有对应的燃料需求。", id.0));
        };
        if !matches!(a.row.channel(demand.flow()), FlowChannel::Fuel(_)) {
            return Err(format!("机制 #{} 的计量记录缺少燃料分组。", id.0));
        }
        let mut consumed = 0.;
        for draw in draws {
            let Some((key, supply, used)) = sources.get_mut(&draw.source) else {
                return Err(format!("燃料来源 #{} 无有效供给。", draw.source.0));
            };
            if key.domain() != demand.domain()
                || !key.flow().supplies_burner(demand.flow())
                || !draw.watts.is_finite()
                || draw.watts <= 0.
                || draw.emission_delta.iter().any(|(_, v)| !v.is_finite())
            {
                return Err(format!("机制 #{} 的燃料分配或排放修正无效。", id.0));
            }
            consumed += draw.watts;
            *used += draw.watts;
            if exceeds(*used, *supply) || exceeds(consumed, -rate) {
                return Err(format!("机制 #{} 的分配超出燃料供应或设备需求。", id.0));
            }
        }
    }
    Ok(())
}
