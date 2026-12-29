//! Rebind solved physical conversions to their energy inlets. Re-expanding
//! the actual receiver detects temperature limits, capacity caps, emissions
//! and spent-fluid effects that an abstract power balance cannot establish.
use super::{ActiveRow, Context, DualVar, ExtractError, Flow, FuelAssignment};
use crate::FluidPortRegistry;
use metatorio_core::{
    Fuel,
    expand::recipe_port_flows_components,
    mechanic::{MechanicComponents, MechanicKind},
};
use metatorio_runtime::id::MechanicId;
use metatorio_solver::CompensatedSum;

struct Source {
    energy: DualVar,
    liquid: DualVar,
    joules: f64,
    available: CompensatedSum,
    used: CompensatedSum,
    rows: Vec<usize>,
    demand: Vec<(MechanicId, f64)>,
}

fn energy(k: &DualVar) -> bool {
    matches!(k, DualVar::FluidHeat { .. } | DualVar::FluidFuel { .. })
}

fn accepts(demand: &DualVar, supply: &DualVar) -> bool {
    match (demand, supply) {
        (DualVar::FluidHeat { filter: a }, DualVar::FluidHeat { filter: b })
        | (DualVar::FluidFuel { filter: a }, DualVar::FluidFuel { filter: b }) => {
            a.is_empty() || a == b
        }
        _ => false,
    }
}

fn close(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && (a - b).abs() <= 1e-8 * a.abs().max(b.abs())
}

fn same(a: &Flow, b: &Flow) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(k, &v)| b.get(k).is_some_and(|&w| close(v, w)))
}

pub(crate) fn restore_fluid_inputs(
    rows: &mut [ActiveRow<'_>],
    ports: &FluidPortRegistry,
    ctx: &Context<'_>,
    assignments: &mut Vec<FuelAssignment>,
) -> Result<(), ExtractError> {
    let mut sources: Vec<Source> = Vec::new();
    for (idx, row) in rows.iter().enumerate().filter(|(_, r)| {
        matches!(
            r.mechanic.kind,
            MechanicKind::FluidHeat | MechanicKind::FluidFuel
        )
    }) {
        let [flow] = row.flows.as_slice() else {
            continue;
        };
        let Some((liquid, &quantity)) = flow
            .iter()
            .find(|(k, _)| matches!(k, DualVar::Fluid { .. }))
        else {
            continue;
        };
        let Some((key, &joules)) = flow.iter().find(|(k, _)| energy(k)) else {
            continue;
        };
        if flow.len() != 2 || quantity != -1. || joules <= 0. {
            continue;
        }
        let index = sources
            .iter()
            .position(|s| s.energy == *key && s.liquid == *liquid && s.joules == joules)
            .unwrap_or_else(|| {
                sources.push(Source {
                    energy: key.clone(),
                    liquid: liquid.clone(),
                    joules,
                    available: CompensatedSum::default(),
                    used: CompensatedSum::default(),
                    rows: Vec::new(),
                    demand: Vec::new(),
                });
                sources.len() - 1
            });
        sources[index].available.add(row.sol.amount);
        sources[index].rows.push(idx);
    }
    if sources.is_empty() {
        return Ok(());
    }
    for row in rows.iter_mut() {
        let (Some(recipe), Some(machine)) = (row.mechanic.recipe, row.mechanic.machine) else {
            continue;
        };
        let [input, output] = row.flows.as_slice() else {
            continue;
        };
        let Some((key, &power)) = input.iter().find(|(k, v)| energy(k) && **v < 0.) else {
            continue;
        };
        let mut candidates = sources.iter_mut().filter(|s| accepts(key, &s.energy));
        let Some(source) = candidates.next() else {
            continue;
        };
        let problem = |reason: &str| {
            ExtractError::Fuel(format!(
                "{}（{}）的流体供能{reason}。请在机器上指定实际燃料和温度后重新求解。",
                recipe.id, machine.id
            ))
        };
        if candidates.next().is_some() {
            return Err(problem("存在多个流体来源或供给温区"));
        }
        let DualVar::Fluid { name, temperature } = &source.liquid else {
            unreachable!()
        };
        let fuel = Some(Fuel::Fluid {
            fluid: name.clone(),
            temperature: matches!(key, DualVar::FluidHeat { .. }).then_some(temperature[0]),
        });
        let direct = MechanicComponents {
            fuel: Some(&fuel),
            ..row.mechanic
        };
        ports
            .check_energy(direct, ctx.prototype)
            .map_err(ExtractError::Fuel)?;
        let (actual, products) = recipe_port_flows_components(direct, ctx)
            .ok_or_else(|| problem("无法按实际燃料展开"))?;
        let units = -power / source.joules;
        let mut expected = input.clone();
        expected.shift_remove(key);
        *expected.entry(source.liquid.clone()).or_default() -= units;
        if !same(&expected, &actual) || !same(output, &products) {
            return Err(problem("与实际燃料展开不一致，无法确认速率、温区或副产物"));
        }
        let amount = row.sol.amount * units;
        if !amount.is_finite() || amount <= 0. {
            return Err(problem("的转换量无效"));
        }
        source.used.add(amount);
        source.demand.push((row.sol.mechanic, amount));
        row.flows = vec![actual, products];
    }
    // All supplies in a group have the same liquid, interval, heat per
    // unit and destination class. Split only the covered amount in source
    // order. A residual quantity may serve a separate energy target.
    for source in sources {
        let used = source.used.value();
        let available = source.available.value();
        if !available.is_finite()
            || !used.is_finite()
            || used > available && !close(used, available)
        {
            return Err(ExtractError::Fuel(format!(
                "流体供能 {:?} 的已解转换量不足。请核对降温、外部供给和其他耗能设备，或在机器上指定实际燃料。",
                source.liquid
            )));
        }
        let mut supply = source.rows.into_iter().peekable();
        for (consumer, mut need) in source.demand {
            while need > 0. {
                // Any shortfall beyond roundoff was rejected above.
                let Some(&idx) = supply.peek() else { break };
                let row = &mut rows[idx];
                let rate = need.min(row.remaining);
                assignments.push(FuelAssignment {
                    source: Some(row.sol.mechanic),
                    consumer,
                    fuel: source.liquid.clone(),
                    rate,
                    watts: rate * source.joules,
                });
                row.remaining -= rate;
                need -= rate;
                if row.remaining <= 32. * f64::EPSILON * row.sol.amount {
                    row.remaining = 0.;
                    supply.next();
                }
            }
        }
    }
    Ok(())
}

#[test]
fn fluid_energy_filters_are_directional_and_fuel_is_not_heat() {
    let heat = |name: &str| DualVar::FluidHeat {
        filter: name.into(),
    };
    let fuel = |name: &str| DualVar::FluidFuel {
        filter: name.into(),
    };
    assert!(accepts(&heat(""), &heat("steam")));
    assert!(accepts(&fuel("oil"), &fuel("oil")));
    assert!(!accepts(&heat("steam"), &heat("")));
    assert!(!accepts(&fuel("oil"), &fuel("water")));
    assert!(!accepts(&fuel(""), &heat("steam")));
    assert!(!accepts(&heat("oil"), &fuel("oil")));
}
