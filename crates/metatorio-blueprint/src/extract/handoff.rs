//! Cut policy of the compact router. Locally produced material first
//! supplies its local consumers. The net output serves the factory target,
//! then *net* demand outside the site. World purchases, terrain and other
//! conversions can supply each other without passing through this block.
use super::{ExtractError, item_key, temperatures::Temperatures};
use crate::{ProductionBoundary, ProductionDemand};
use metatorio_core::{DualVar, Temperature};
use metatorio_solver::CompensatedSum;
use std::collections::BTreeMap;

/// Mechanical adapters downstream represent grades as name@quality and
/// fluid outlets as fluid:name. Refuse a lossy encoding in this router.
/// The typed demand itself and other planners do not have this limitation.
pub(crate) fn check_names(demand: &ProductionDemand<'_>) -> Result<(), ExtractError> {
    for (flow, _) in demand
        .activities()
        .flat_map(|row| row.ports())
        .chain(demand.goals())
    {
        if let DualVar::Item(id) = flow
            && (id.id.contains('@') || id.quality.contains('@') || id.id.starts_with("fluid:"))
        {
            return Err(ExtractError::Mechanic(format!(
                "紧凑物流无法无损区分物品 {:?} 的名称和品质。",
                id
            )));
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Routing {
    pub items: Streams,
    pub fluids: Streams,
    pub targets: Vec<(String, f64)>,
    pub temperatures: BTreeMap<String, [Temperature; 2]>,
    pub notes: Vec<String>,
}

#[derive(Default)]
pub(super) struct Streams {
    pub incoming: BTreeMap<String, f64>,
    pub outgoing: BTreeMap<String, f64>,
    pub overflow: BTreeMap<String, f64>,
}

#[derive(Default)]
struct Balance {
    net: CompensatedSum,
    gross: f64,
    remote: CompensatedSum,
    disposal: CompensatedSum,
    available: f64,
    /// Only one interval per local pipe. The temperatures on two circuits
    /// situated entirely outside this installation are independent.
    sources: Vec<[Temperature; 2]>,
    sinks: Vec<[Temperature; 2]>,
}

impl Balance {
    // Ignore cancellation error, never a fixed rate. A 1e-9/s inlet
    // with no counterflow still needs a real connection.
    fn net(&self) -> f64 {
        let net = self.net.value();
        if net.abs() <= self.gross * (64. * f64::EPSILON) {
            0.
        } else {
            net
        }
    }
}

impl Routing {
    pub(super) fn project(
        demand: &ProductionDemand<'_>,
        cut: &ProductionBoundary,
    ) -> Result<Self, ExtractError> {
        let mut routing = Self::default();
        let mut balances = BTreeMap::<String, Balance>::new();
        let mut temperatures = Temperatures::default();
        let key = |flow: &DualVar| match flow {
            DualVar::Item(item) => Some(item_key(item)),
            DualVar::Fluid { name, .. } => Some(format!("fluid:{name}")),
            _ => None,
        };
        for rate in &cut.flows {
            let Some(key) = key(&rate.flow) else { continue };
            let b = balances.entry(key).or_default();
            b.net.add(rate.output);
            b.net.add(-rate.input);
            b.gross += rate.input + rate.output;
            b.remote.add(rate.offsite);
            let disposal = rate.exchange.map_or(0., |e| e.disposal);
            b.disposal.add(disposal);
            if let DualVar::Fluid { name, temperature } = &rate.flow {
                if rate.output > 0. || rate.input > 0. {
                    temperatures.require(name, *temperature)?;
                }
                if rate.offsite > 0. {
                    b.sources.push(*temperature);
                }
                if rate.offsite < 0. || disposal > 0. {
                    b.sinks.push(*temperature);
                }
            }
        }
        for (name, b) in &mut balances {
            if !b.gross.is_finite()
                || !b.remote.value().is_finite()
                || !b.disposal.value().is_finite()
            {
                return Err(ExtractError::TargetBalance(format!(
                    "物料 {name} 的端口流量溢出"
                )));
            }
            b.available = b.net().max(0.);
        }
        for (flow, goal) in demand.goals() {
            let Some(k) = key(flow) else { continue };
            let b = balances.get_mut(&k).expect("boundary includes all goals");
            if goal <= 0. {
                if goal < 0.
                    && b.net() < 0.
                    && let DualVar::Fluid { name, temperature } = flow
                {
                    temperatures.require(name, *temperature)?;
                }
                continue;
            }
            let from_site = goal.min(b.available);
            if goal - from_site > 1e-8 * goal {
                routing.notes.push(format!(
                    "目标 {k} 共 {goal}/s，此区净交付 {from_site}/s，其余需场外或外供承担。"
                ));
            }
            // A single local pipe used for a net inlet cannot also
            // certify a disjoint temperature claim for that fluid.
            if (from_site > 0. || b.net() < 0. && b.remote.value() <= 0.)
                && let DualVar::Fluid { name, temperature } = flow
            {
                temperatures.require(name, *temperature)?;
            }
            if from_site == 0. {
                continue;
            }
            b.available -= from_site;
            if let Some((_, amount)) = routing.targets.iter_mut().find(|(label, _)| *label == k) {
                *amount += from_site;
            } else {
                routing.targets.push((k, from_site));
            }
        }
        let mut purchased = BTreeMap::new();
        for (key, b) in balances {
            let net = b.net();
            let remote = b.remote.value();
            let incoming = (-net).max(0.);
            // A contracted disposal needs a scheduled outlet even under
            // strict consumption. Only uncontracted surplus is overflow.
            let destination = (-remote).max(0.) + b.disposal.value();
            if !destination.is_finite() {
                return Err(ExtractError::TargetBalance(format!(
                    "物料 {key} 的场外需求溢出"
                )));
            }
            let outgoing = b.available.min(destination);
            let spill = b.available - outgoing;
            let (flows, name) = if let Some(name) = key.strip_prefix("fluid:") {
                if incoming > 0. && remote > 0. {
                    for range in b.sources {
                        temperatures.require(name, range)?;
                    }
                }
                if outgoing > 0. {
                    for range in b.sinks {
                        temperatures.require(name, range)?;
                    }
                }
                if incoming > remote.max(0.) + incoming * 1e-8 {
                    purchased.insert(name.to_owned(), incoming - remote.max(0.));
                }
                (&mut routing.fluids, name)
            } else {
                (&mut routing.items, key.as_str())
            };
            if incoming > 0. {
                flows.incoming.insert(name.into(), incoming);
            }
            if outgoing > 0. {
                flows.outgoing.insert(name.into(), outgoing);
            }
            if spill > 1e-8 * net.abs() {
                if demand.factory().strict_sink {
                    return Err(ExtractError::TargetBalance(format!(
                        "严格消纳下，{key} 仍有 {spill}/s 未找到出口。"
                    )));
                }
                flows.overflow.insert(name.into(), spill);
            }
        }
        routing.temperatures = temperatures.finish(demand, &purchased)?;
        Ok(routing)
    }
}
