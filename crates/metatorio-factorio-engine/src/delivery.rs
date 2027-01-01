//! Bind a complete solve to its own World before sharing it with providers.
//! Settlement can also be checked offline. Binding live entities cannot.

use crate::{SolveResult, SolveStatus, combustion::burner_inlet};
use metatorio_core::resource::FlowView;
use metatorio_core::{
    Context,
    dual_var::role as port,
    expand::{AddressedFlows, physical_at},
};
use metatorio_factorio_candidates::FactoryInputs;
use metatorio_factorio_output::{FlowChannel, Solution, SolvedActivity};
use std::collections::{HashMap, HashSet};

mod replay;
#[cfg(test)]
mod tests;

/// Replay a serialized solution against its frozen production configuration.
pub fn replay<'a>(
    inputs: &FactoryInputs<'a>,
    name: &'a str,
    result: &'a SolveResult,
) -> Result<Solution<'a>, String> {
    if result.project != inputs.project || result.scope != inputs.source().id {
        return Err("求解结果与工厂或项目不符。".into());
    }
    let SolveStatus::Solved { mechanics, .. } = &result.status else {
        return Err("工厂未求解成功。".into());
    };
    let frame = inputs.source();
    let home = frame.environment.default_location();
    let enabled = frame.enabled_by_id().map_err(|e| e.to_string())?;
    let mut games = HashMap::new();
    let mut seen = HashSet::with_capacity(mechanics.len());
    let mut activities = Vec::with_capacity(mechanics.len());
    for row in mechanics {
        let id = row.mechanic;
        let Some(&definition) = enabled.get(&id) else {
            return Err(format!("已求解的机制 #{} 不存在或未启用。", id.0));
        };
        let site = definition.location().or(home.as_ref());
        if site != row.location.as_ref() {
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
            AddressedFlows::default()
        } else {
            let game = inputs.cached(&mut games, site);
            physical_at(
                definition.components(),
                &Context::new(inputs.store, game),
                site,
            )
            .map_err(|e| format!("机制 #{} {e}", id.0))?
            .ok_or_else(|| format!("机制 #{} 无法展开为有效生产列", id.0))?
            .scaled(row.amount)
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

    let store = inputs.store;
    let bound = inputs.frame();
    let access = inputs.access;
    let settlement = crate::boundary::receipts(bound, result, store, access)?;
    replay::check(&activities, &settlement)?;
    Ok(Solution {
        factory: frame.id,
        environment: &frame.environment,
        label: name,
        store: inputs.store,
        activities,
        enabled,
        settlement,
    })
}

/// Metered draws occur only at burners. A source can serve multiple
/// machines, unmetered burns and a direct energy order. Check both ends of
/// the recorded draws without assigning the unmetered remainder.
fn check_draws(activities: &[SolvedActivity<'_>]) -> Result<(), String> {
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
            matches!(a.row.channel(key), FlowChannel::Fuel(_))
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
        let Some((demand, rate)) = burner_inlet(a.ports.iter()) else {
            return Err(format!("机制 #{} 没有对应的燃料需求。", id.0));
        };
        if !matches!(a.row.channel(demand), FlowChannel::Fuel(_)) {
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
                || draw.emission_delta.iter().any(|e| {
                    !e.amount.is_finite()
                        || crate::combustion::burner_pollutant(demand, &e.resource).is_none()
                })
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
