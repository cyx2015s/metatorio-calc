//! Bind a complete solve to its own World before sharing it with providers.
//! Settlement can also be checked offline. Binding live entities cannot.
use crate::{
    MechanicId, ProjectId, Published, SolveResult, SolveSnapshot, SolveStatus, UniverseSolveResult,
    UniverseSolveStatus,
    flow::FlowKey,
    solve::{ScopeSnapshot, SolveDiagnostics, UniverseSnapshot},
};
use metatorio_core::{
    Context, DualVar, GameState, LocalActivity, LocatedDualVar, LocatedMechanic, Location,
    expand::physical_flows_components,
};
use metatorio_factorio_output::{
    ActivityPorts, FlowChannel, MechanicSolution, Solution, SolvedActivity, UniverseSolution,
};
use std::collections::{HashMap, HashSet};

mod replay;
#[cfg(test)]
mod tests;

impl<T> ScopeSnapshot<T> {
    // A calculation has already resolved the profile, activity bindings
    // and budgets. Only recheck identity, then replay the measured ports.
    fn check_delivery<R>(
        &self,
        result: &Published<R>,
        project: ProjectId,
        report: &SolveDiagnostics,
    ) -> Result<(), String> {
        if project != self.project
            || report.context_generation != Some(self.context_generation)
            || !result.belongs_to(self.version())
        {
            return Err("求解结果与工厂快照的工作区、项目、版本或数据目录不符。".into());
        }
        Ok(())
    }
}

impl SolveSnapshot {
    /// Read a cached result with the production rules captured by this snapshot.
    pub fn delivery<'a>(
        &'a self,
        result: &'a Published<SolveResult>,
    ) -> Result<Solution<'a>, String> {
        self.bind_solution(result, self.game_state())
    }

    /// A fresh computation can move its exact game state directly into
    /// the handoff. Callers outside the runtime cannot substitute another.
    pub(crate) fn bind_solution<'a>(
        &'a self,
        result: &'a Published<SolveResult>,
        game: GameState,
    ) -> Result<Solution<'a>, String> {
        self.check_delivery(result, result.project, &result.report)?;
        let SolveStatus::Solved { mechanics, .. } = &result.status else {
            return Err("工厂未求解成功。".into());
        };
        let frame = self.frame();
        let settlement = frame.settlement(result, &self.store)?;
        let enabled = frame.enabled_by_id().map_err(|e| e.to_string())?;
        let ctx = Context::new(&self.store, &game).for_balance();
        let activities = bind(
            &enabled,
            mechanics.iter().map(|row| (None, row)),
            |_| None,
            |local, rate| local_ports(local, &ctx, rate, std::convert::identity),
        )?;
        replay::check(&activities, &settlement)?;
        Ok(Solution {
            factory: frame.id,
            label: self.name(),
            environment: &frame.environment,
            store: &self.store,
            game,
            activities,
            enabled,
            settlement,
        })
    }
}

impl UniverseSnapshot {
    pub fn delivery<'a>(
        &'a self,
        result: &'a Published<UniverseSolveResult>,
    ) -> Result<UniverseSolution<'a>, String> {
        self.check_delivery(result, result.project, &result.report)?;
        let UniverseSolveStatus::Solved { mechanics, .. } = &result.status else {
            return Err("宇宙工厂未求解成功。".into());
        };
        let frame = self.frame();
        let settlement = frame.settlement(result, &self.store, self.resolve_accessibility())?;
        let enabled = frame.enabled_by_id().map_err(|e| e.to_string())?;
        let inputs = self.universe_inputs();
        let mut games = HashMap::new();
        let costs = &self.selected.settings.orbital_transport_costs;
        let activities = bind(
            &enabled,
            mechanics.iter().map(|row| (Some(&row.location), &row.load)),
            |m| Some(m.location()),
            |m, rate| match m {
                LocatedMechanic::Local(local) => {
                    let site = &local.location;
                    let game = inputs.cached(&mut games, site);
                    let ctx = inputs.lifts().context(&self.store, game);
                    local_ports(&local.mechanic, &ctx, rate, |f| {
                        LocatedDualVar::new(site.clone(), f)
                    })
                }
                LocatedMechanic::Cargo(cargo) => {
                    let (ports, _) = crate::universe::expand_model_cargo(
                        &self.store,
                        cargo,
                        costs,
                        inputs.lifts(),
                    )?;
                    let mut lift = FlowChannel::Shared;
                    let mut working = Vec::with_capacity(ports.len());
                    for (mut key, value) in ports {
                        if let Some(size) = crate::solve::rockets::freight_capacity(&key.flow) {
                            lift = FlowChannel::Freight(size);
                            key.flow = DualVar::RocketWeightCapacity;
                        } else if key.flow.internal() {
                            return Err("当前货物没有可用的火箭运力".into());
                        }
                        working.push((key, value * rate));
                    }
                    Ok(ActivityPorts {
                        lift,
                        working,
                        fuel: Vec::new(),
                    })
                }
            },
        )?;
        replay::check(&activities, &settlement)?;
        Ok(UniverseSolution {
            universe: frame.id,
            label: self.name(),
            store: &self.store,
            activities,
            enabled,
            settlement,
        })
    }
}

fn local_ports<K: FlowKey>(
    local: &LocalActivity,
    ctx: &Context<'_>,
    amount: f64,
    locate: impl Fn(DualVar) -> K,
) -> Result<ActivityPorts<K>, String> {
    let ports = physical_flows_components(local.components(), ctx).ok_or("无法展开为有效生产列")?;
    // The exact batch is a qualifier on a matching public capacity port,
    // not a second source of grams or slots.
    let mut batch = None;
    let mut working = Vec::new();
    let scale = |(flow, rate): (DualVar, f64)| (locate(flow), rate * amount);
    for (flow, rate) in ports.working.into_iter().flatten() {
        if let Some((weight, size)) = metatorio_core::expand::launch::batch_capacity(&flow) {
            if batch.replace((weight, size, rate)).is_some() {
                return Err("单条生产活动包含多组火箭批次".into());
            }
        } else {
            working.push(scale((flow, rate)));
        }
    }
    if let Some((weight, _, rate)) = batch {
        let public = if weight {
            DualVar::RocketWeightCapacity
        } else {
            DualVar::RocketSlotCapacity
        };
        if !working
            .iter()
            .any(|(key, r)| *key.flow() == public && *r == rate * amount)
        {
            return Err("火箭批次与公开运力不一致".into());
        }
    }
    Ok(ActivityPorts {
        lift: batch.map_or(FlowChannel::Shared, |(_, size, _)| FlowChannel::Batch(size)),
        working,
        fuel: ports.fuel.into_iter().map(scale).collect(),
    })
}

/// This is on-demand work on the selected support only. Idle rows can be
/// incomplete configuration drafts. Any positive load must be reproducible.
fn bind<'a, D, K: FlowKey>(
    enabled: &HashMap<MechanicId, &'a D>,
    rows: impl ExactSizeIterator<Item = (Option<&'a Location>, &'a MechanicSolution)>,
    location: impl Fn(&D) -> Option<&Location>,
    mut expand: impl FnMut(&'a D, f64) -> Result<ActivityPorts<K>, String>,
) -> Result<Vec<SolvedActivity<'a, D, K>>, String> {
    let mut seen = HashSet::with_capacity(rows.len());
    let mut activities = Vec::with_capacity(rows.len());
    for (site, row) in rows {
        let id = row.mechanic;
        let Some(&definition) = enabled.get(&id) else {
            return Err(format!("已求解的机制 #{} 不存在或未启用。", id.0));
        };
        if location(definition) != site {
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
                lift: FlowChannel::Shared,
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
        .filter(|a| a.row.fuel_group.is_some())
        .filter_map(|a| {
            let (key, supplied) = a
                .ports
                .iter()
                .find(|(k, v)| matches!(k.flow(), DualVar::ItemFuelSupply { .. }) && *v > 0.)?;
            Some((a.row.mechanic, (key, supplied, 0.)))
        })
        .collect();
    let exceeds =
        |watts: f64, available: f64| !watts.is_finite() || watts - available > 1e-8 * available;
    for a in activities {
        let Some(draws) = &a.row.fuel_draws else {
            continue;
        };
        let id = a.row.mechanic;
        if a.row.fuel_group.is_none() {
            return Err(format!("机制 #{} 的计量记录缺少燃料分组。", id.0));
        }
        let Some((demand, rate)) = a
            .ports
            .iter()
            .find(|(k, v)| matches!(k.flow(), DualVar::ItemFuel { .. }) && *v < 0.)
        else {
            return Err(format!("机制 #{} 没有对应的燃料需求。", id.0));
        };
        let mut consumed = 0.;
        for draw in draws {
            let Some((key, supply, used)) = sources.get_mut(&draw.source) else {
                return Err(format!("燃料来源 #{} 无有效供给。", draw.source.0));
            };
            if key.location() != demand.location()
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
