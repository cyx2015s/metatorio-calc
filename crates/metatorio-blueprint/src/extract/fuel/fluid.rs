//! Rebind solved physical conversions to their energy inlets. Re-expanding
//! the actual receiver detects temperature limits, capacity caps, emissions
//! and spent-fluid effects that an abstract power balance cannot establish.
use super::{ActiveRow, Context, DualVar, ExtractError, FuelAssignment};
use metatorio_core::{
    Flow, Fuel,
    expand::{PhysicalFlows, physical_flows_components},
    mechanic::{MechanicComponents, MechanicKind},
};
use metatorio_runtime::{boundary::FactoryBoundary, id::MechanicId, solve::ResourceTransfer};
use metatorio_solver::CompensatedSum;
use std::collections::{HashMap, HashSet};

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

// Native watts from a named conversion that stay on its own balance vs.
// watts crossing the solved named → wildcard edge. Never let a flexible
// inlet steal a dedicated consumer's fuel by appearing earlier in the file.
#[derive(Default)]
struct Shares {
    named: CompensatedSum,
    wildcard: CompensatedSum,
}

fn shares(
    sources: &[Source],
    boundary: &FactoryBoundary,
    edges: &[ResourceTransfer],
) -> (HashMap<DualVar, Shares>, HashSet<DualVar>) {
    let mut power = HashMap::<DualVar, Shares>::new();
    for source in sources {
        power
            .entry(source.energy.clone())
            .or_default()
            .named
            .add(source.available.value() * source.joules);
    }
    // A purchase of abstract watts, a negative order and virtual cooling
    // do not identify material entering a physical inlet.
    let mut unknown = HashSet::new();
    for (key, port) in boundary.ports() {
        if energy(key)
            && (port.goal.is_some_and(|q| q < 0.)
                || port
                    .exchange
                    .is_some_and(|e| e.open_input > 0. || e.purchase > 0.))
        {
            unknown.insert(key.clone());
        }
    }
    for edge in edges {
        if let DualVar::Fluid { name, .. } = &edge.from
            && edge.released_heat_watts > 0.
        {
            unknown.insert(DualVar::FluidHeat {
                filter: name.clone(),
            });
        }
    }
    for edge in edges.iter().filter(|e| energy(&e.from)) {
        if unknown.contains(&edge.from) || !power.contains_key(&edge.from) {
            unknown.insert(edge.to.clone());
        }
        if let Some(available) = power.get_mut(&edge.from) {
            available.named.add(-edge.amount);
            available.wildcard.add(edge.amount);
        }
    }
    (power, unknown)
}

fn replay(
    row: &ActiveRow<'_>,
    ctx: &Context<'_>,
    key: &DualVar,
    power: f64,
    source: &Source,
) -> Option<PhysicalFlows> {
    let DualVar::Fluid { name, temperature } = &source.liquid else {
        return None;
    };
    let fuel = Some(Fuel::Fluid {
        fluid: name.clone(),
        temperature: matches!(key, DualVar::FluidHeat { .. }).then_some(temperature[0]),
    });
    let direct = MechanicComponents {
        fuel: Some(&fuel),
        ..row.mechanic
    };
    let actual = physical_flows_components(direct, ctx)?;
    let [input, output] = &row.flows.working;
    let mut expected = input.clone();
    expected.shift_remove(key);
    // A large ingredient rate must not hide a discrepancy at the much
    // smaller energy inlet. A spent output must be modelled too.
    (matches!(actual.fuel.as_slice(), [(liquid, rate)] if *liquid == source.liquid && close(*rate, power / source.joules))
        && same(&expected, &actual.working[0])
        && same(output, &actual.working[1]))
        .then_some(actual)
}

pub(crate) fn restore_fluid_inputs(
    rows: &mut [ActiveRow<'_>],
    witness: Option<(&FactoryBoundary, &[ResourceTransfer])>,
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
        let [take, make] = &row.flows.working;
        let Some((liquid, &quantity)) = take
            .iter()
            .find(|(k, _)| matches!(k, DualVar::Fluid { .. }))
        else {
            continue;
        };
        let Some((key, &joules)) = make.iter().find(|(k, _)| energy(k)) else {
            continue;
        };
        if take.len() != 1 || make.len() != 1 || quantity != -1. || joules <= 0. {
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
    let (mut available, unknown) = witness
        .map(|(boundary, edges)| shares(&sources, boundary, edges))
        .unwrap_or_default();
    let mut pending: Vec<_> = (0..rows.len()).collect();
    while !pending.is_empty() {
        let mut progress = false;
        let mut deferred = Vec::new();
        'consumer: for index in pending {
            let row = &mut rows[index];
            let (Some(None), Some(machine)) = (row.mechanic.fuel, row.mechanic.machine) else {
                continue;
            };
            let input = &row.flows.working[0];
            let Some((key, &power)) = input.iter().find(|(k, v)| energy(k) && **v < 0.) else {
                continue;
            };
            let problem = |reason: &str| {
                ExtractError::Fuel(format!(
                    "机制 #{}（{}）的流体供能{reason}。请在机器上指定实际燃料和温度后重新求解。",
                    row.sol.mechanic.0, machine.id
                ))
            };
            let watts = -power * row.sol.amount;
            if !(watts > 0. && watts.is_finite()) {
                return Err(problem("的转换量无效"));
            }
            let mut matched = false;
            let mut enough = false;
            let mut selected = None;
            for (idx, source) in sources
                .iter()
                .enumerate()
                .filter(|(_, s)| accepts(key, &s.energy))
            {
                matched = true;
                if unknown.contains(key) {
                    return Err(problem("含无物料凭据的外部功率或降温热量"));
                }
                if let Some(share) = available.get(&source.energy) {
                    let budget = if key == &source.energy {
                        share.named.value()
                    } else {
                        share.wildcard.value()
                    };
                    let physical = (source.available.value() - source.used.value()) * source.joules;
                    let room = budget.min(physical);
                    if room < watts && !close(room, watts) {
                        continue;
                    }
                }
                enough = true;
                let Some(actual) = replay(row, ctx, key, power, source) else {
                    continue;
                };
                if selected.is_some() {
                    // Another receiver may have a uniquely admissible draw,
                    // ruling out one alternative on the next pass.
                    deferred.push(index);
                    continue 'consumer;
                }
                selected = Some((idx, actual));
            }
            if !matched {
                continue;
            }
            let Some((idx, actual)) = selected else {
                return Err(problem(if enough {
                    "与实际燃料展开不一致，无法确认速率、温区或副产物"
                } else {
                    "的已解转换量无法证明可由单一来源覆盖整行入口"
                }));
            };
            let source = &mut sources[idx];
            if let Some(share) = available.get_mut(&source.energy) {
                if key == &source.energy {
                    share.named.add(-watts);
                } else {
                    share.wildcard.add(-watts);
                }
            }
            let amount = watts / source.joules;
            if !amount.is_finite() || amount <= 0. {
                return Err(problem("的转换量无效"));
            }
            source.used.add(amount);
            source.demand.push((row.sol.mechanic, amount));
            row.flows = actual;
            progress = true;
        }
        // Failure to establish a unique draw does not imply infeasibility.
        // Splitting a row across devices or searching combinations of loads
        // would introduce layout choices not witnessed by the solved frame.
        if !progress && !deferred.is_empty() {
            return Err(ExtractError::Fuel(format!(
                "机制 #{} 的流体供能存在多个流体来源或供给温区，当前证据无法确认唯一归属。请在机器上指定实际燃料和温度后重新求解。",
                rows[deferred[0]].sol.mechanic.0
            )));
        }
        pending = deferred;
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
