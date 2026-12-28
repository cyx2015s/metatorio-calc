//! Material routing for a single solved factory. The LP supplies amounts at
//! ports, not a pairing between producers and consumers. Mix proportionally
//! *at each port*. In particular, a 15 °C feed cannot bypass its heater on
//! the way to a hot-water inlet just because both labels say "water".

use super::{FactoryGraph, FlowEdge, FlowKind, MechanicNode, format_dual_key, mechanic_display};
use crate::solve::{SolveResult, SolveSnapshot, SolveStatus, factory_source_prices, inputs};
use metatorio_core::{Context, DualVar, GameState, Mechanic};
use metatorio_solver::{AIndexMap, CompensatedSum};
use std::collections::{BTreeMap, VecDeque};

type Ports = AIndexMap<DualVar, Port>;

#[derive(Default)]
struct Port {
    // Node IDs here always refer to physical or boundary nodes. Multiple
    // transfer paths from one producer contribute to one source share.
    supply: BTreeMap<usize, f64>,
    demand: Vec<(usize, f64)>,
    // These edges instead refer to other *ports*. No virtual machines.
    transfers: Vec<(usize, f64)>,
    incoming: usize,
    net: f64,
    purchase: f64,
    disposal: f64,
    // Zero coefficients still own a balance, but are not demand.
    expression: Option<bool>,
}

fn material(flow: &DualVar) -> bool {
    matches!(flow, DualVar::Item(_) | DualVar::Fluid { .. })
}

/// Extract a transport estimate from the result and environment of one
/// [SolveSnapshot::solve_with_environment] call. Physical item and fluid
/// amounts use the same enabled row IDs and active transfers as the LP.
/// Energy, emissions and rocket capacity are not belt or pipe shipments.
///
/// Purchases, explicit disposals and transfers come from the solved columns.
/// A joint target reports realized quantities per material. The LP does not
/// assign a material to one of several overlapping target equations.
pub fn extract_factory_graph(
    snapshot: &SolveSnapshot,
    solution: &SolveResult,
    game: &GameState,
    belt_speed: f64,
) -> Result<FactoryGraph, String> {
    let factory = snapshot.frame();
    if (solution.project, solution.factory, solution.revision)
        != (snapshot.project, factory.id, snapshot.revision)
        || solution.report.context_generation != Some(snapshot.context_generation)
    {
        return Err("工厂解与网络分析快照不匹配".into());
    }
    let SolveStatus::Solved {
        mechanics, flows, ..
    } = &solution.status
    else {
        return Err(format!("工厂未求解成功: {:?}", solution.status));
    };
    if !belt_speed.is_finite() || belt_speed <= 0.0 {
        return Err("传送带速率必须为正的有限值".into());
    }

    let mut graph = FactoryGraph {
        name: snapshot.name().to_owned(),
        nodes: vec![],
        edges: vec![],
    };
    let mut ports = Ports::default();
    let ctx = Context::new(&snapshot.store, game);
    let mut enabled = factory.enabled_by_id().map_err(|e| e.to_string())?;
    for row in mechanics {
        let mech = enabled
            .remove(&row.mechanic)
            .ok_or_else(|| format!("工厂解中机制 #{} 无法匹配唯一启用行", row.mechanic.0))?;
        if !row.amount.is_finite() || row.amount < 0. {
            return Err(format!("工厂解中机制 #{} 用量无效", row.mechanic.0));
        }
        if row.amount == 0. {
            continue;
        }
        let id = graph.nodes.len();
        let mut outputs = 0;
        let mut material_port = false;
        for variable in metatorio_core::expand::expand([(id, mech)], &ctx).variables {
            for (flow, coefficient) in variable.flow {
                if !material(&flow) || coefficient == 0. {
                    continue;
                }
                let rate = coefficient * row.amount;
                if !rate.is_finite() || rate == 0. {
                    return Err(format!("机制 #{} 物流量超出可表示范围", row.mechanic.0));
                }
                material_port = true;
                let port = ports.entry(flow).or_default();
                if rate > 0. {
                    outputs += 1;
                    *port.supply.entry(id).or_default() += rate;
                } else {
                    port.demand.push((id, -rate));
                }
            }
        }
        if !material_port {
            continue;
        }
        let (name, machine, is_external_source, setup_complexity) = mechanic_display(mech);
        // Anonymous fuel conversion, heat extraction and disposal end or
        // start a material route. Their rates are not numbers of machines.
        let boundary = matches!(
            mech,
            Mechanic::ItemFuel(_)
                | Mechanic::FluidFuel(_)
                | Mechanic::FluidHeat(_)
                | Mechanic::TileDispose(_)
        );
        graph.nodes.push(MechanicNode {
            id,
            mechanic_id: (!boundary).then_some(row.mechanic),
            name,
            machine,
            machines: if boundary { 0. } else { row.amount },
            is_external_source,
            is_target_sink: false,
            distinct_outputs: outputs.max(1),
            setup_complexity,
        });
    }

    for transfer in &solution.report.transfers {
        if !material(&transfer.from) && !material(&transfer.to) {
            continue;
        }
        let compatible = matches!((&transfer.from, &transfer.to),
            (DualVar::Fluid { name: a, .. }, DualVar::Fluid { name: b, .. }) if a == b);
        if !compatible
            || transfer.location.is_some()
            || !transfer.amount.is_finite()
            || transfer.amount <= 0.
        {
            return Err("普通工厂解含无效的物料转换".into());
        }
        ports.entry(transfer.to.clone()).or_default().incoming += 1;
        let to = ports.get_index_of(&transfer.to).unwrap();
        ports
            .entry(transfer.from.clone())
            .or_default()
            .transfers
            .push((to, transfer.amount));
    }
    for balance in flows {
        if balance.amount != 0. && material(&balance.flow) {
            ports.entry(balance.flow.clone()).or_default().net = balance.amount;
        }
    }
    add_boundaries(snapshot, solution, &mut graph.nodes, &mut ports)?;
    route(ports, &mut graph.edges, belt_speed)?;
    Ok(graph)
}

fn add_boundaries(
    snapshot: &SolveSnapshot,
    solution: &SolveResult,
    nodes: &mut Vec<MechanicNode>,
    ports: &mut Ports,
) -> Result<(), String> {
    let factory = snapshot.frame();
    // One column in each direction per resource. In particular a purchase
    // need not touch a single activity or appear in the physical net flows.
    for (rows, purchase) in [
        (&solution.report.supplies, true),
        (&solution.report.disposals, false),
    ] {
        for receipt in rows {
            let key = &receipt.resource.flow;
            if !material(key) {
                continue;
            }
            let port = ports.entry(key.clone()).or_default();
            let slot = if purchase {
                &mut port.purchase
            } else {
                &mut port.disposal
            };
            if receipt.resource.location.is_some()
                || !receipt.amount.is_finite()
                || receipt.amount <= 0.
                || !receipt.cost.is_finite()
                || *slot != 0.
            {
                return Err(format!("普通工厂解含无效或重复的 {key:?} 交易"));
            }
            *slot = receipt.amount;
        }
    }

    let direct = inputs::targets(&factory.targets);
    for key in direct.keys().filter(|key| material(key)) {
        ports.entry(key.clone()).or_default();
    }
    for term in factory.target_expressions.iter().flat_map(|e| &e.terms) {
        if let Some(port) = ports.get_mut(&term.flow) {
            *port.expression.get_or_insert(false) |= term.coefficient != 0.;
        }
    }
    let mut declared = None;
    for (key, port) in ports {
        let observed = [port.net, port.purchase, -port.disposal]
            .into_iter()
            .sum::<CompensatedSum>()
            .value();
        if !observed.is_finite() {
            return Err(format!("{key:?} 净物流量无效"));
        }
        if port.purchase > 0. {
            let id = boundary(nodes, key, Boundary::Purchase);
            port.supply.insert(id, port.purchase);
        }
        if port.disposal > 0. {
            let id = boundary(nodes, key, Boundary::Disposal);
            port.demand.push((id, port.disposal));
        }

        // A direct target already fixes the signed order. An expression
        // constrains a combination, not each member. Report its realized
        // material quantities once per key, even across overlapping rows.
        let order = direct
            .get(key)
            .copied()
            .or((port.expression == Some(true)).then_some(observed));
        if let Some(amount) = order {
            if amount > 0. {
                let id = boundary(nodes, key, Boundary::Target);
                port.demand.push((id, amount));
            } else if amount < 0. {
                let id = boundary(nodes, key, Boundary::Reverse);
                port.supply.insert(id, -amount);
            }
        } else if observed < 0. {
            // A zero-weight member owns its balance without constraining it.
            // Otherwise only an undeclared loose input can enter freely. A
            // missing purchase receipt must never be reconstructed as free.
            let open = port.expression == Some(false)
                || (!factory.strict_source
                    && port.supply.is_empty()
                    && port.incoming == 0
                    && !declared
                        .get_or_insert_with(|| factory_source_prices(&snapshot.store, factory))
                        .as_ref()
                        .map_err(|e| e.to_string())?
                        .contains_key(key));
            if open {
                let id = boundary(nodes, key, Boundary::Open);
                port.supply.insert(id, -observed);
            }
        }
    }
    Ok(())
}

enum Boundary {
    Purchase,
    Disposal,
    Target,
    Reverse,
    Open,
}

fn boundary(nodes: &mut Vec<MechanicNode>, key: &DualVar, kind: Boundary) -> usize {
    let id = nodes.len();
    let (item, _) = format_dual_key(key).unwrap();
    let (label, machine, sink) = match kind {
        Boundary::Purchase => ("ext", "external", false),
        Boundary::Disposal => ("dispose", "disposal", true),
        Boundary::Target => ("target", "target", true),
        Boundary::Reverse => ("reverse", "reverse", false),
        Boundary::Open => ("open", "open", false),
    };
    nodes.push(MechanicNode {
        id,
        mechanic_id: None,
        name: format!("{label}:{item}"),
        machine: machine.into(),
        machines: 0.,
        is_external_source: !sink,
        is_target_sink: sink,
        distinct_outputs: usize::from(!sink),
        setup_complexity: 0.,
    });
    id
}

fn route(mut ports: Ports, edges: &mut Vec<FlowEdge>, belt_speed: f64) -> Result<(), String> {
    // The conversion graph is acyclic: point temperatures can only fall,
    // intervals can only widen. Handle each active port exactly once, even
    // if the LP enumerated its outgoing transfers before the incoming ones.
    let mut queue = ports
        .values()
        .enumerate()
        .filter_map(|(i, p)| (p.incoming == 0).then_some(i))
        .collect::<VecDeque<_>>();
    let mut left = ports.len();
    while let Some(i) = queue.pop_front() {
        left -= 1;
        let (key, port) = ports.get_index_mut(i).unwrap();
        let port = std::mem::take(port);
        let (item, kind) = format_dual_key(key).unwrap();
        let total = port
            .supply
            .values()
            .copied()
            .sum::<CompensatedSum>()
            .value();
        let outgoing = port
            .demand
            .iter()
            .chain(&port.transfers)
            .map(|&(_, amount)| amount)
            .sum::<CompensatedSum>()
            .value();
        // Reject a missing producer/transfer rather than increasing every
        // remaining supplier's rate. Allow relative LP roundoff, including
        // for very small ports. No amount is filtered by this check.
        if !total.is_finite() || !outgoing.is_finite() || outgoing - total > 2e-7 * outgoing {
            return Err(format!("工厂解缺少 {key:?} 的有效来源"));
        }
        let allocate = |supply: f64, demand: f64| {
            // The larger total keeps the estimate within both sides' capacity.
            // Form the better scaled ratio before multiplying tiny shares.
            supply.min(demand) * (supply.max(demand) / total.max(outgoing))
        };
        for (to, demand) in port.demand {
            for (&from, &supply) in &port.supply {
                if from == to {
                    continue;
                }
                let rate = allocate(supply, demand);
                let logistics_weight = match kind {
                    FlowKind::Item => rate / belt_speed,
                    FlowKind::Fluid => rate / 4800.,
                };
                if !logistics_weight.is_finite() || logistics_weight <= 0. {
                    return Err(format!("{key:?} 物流权重超出可表示范围"));
                }
                edges.push(FlowEdge {
                    from,
                    to,
                    item: item.clone(),
                    kind,
                    rate,
                    logistics_weight,
                });
            }
        }
        for (to, amount) in port.transfers {
            let next = &mut ports[to];
            for (&from, &supply) in &port.supply {
                let share = allocate(supply, amount);
                if share <= 0. || !share.is_finite() {
                    return Err("工厂解的物料转换份额超出可表示范围".into());
                }
                *next.supply.entry(from).or_default() += share;
            }
            next.incoming -= 1;
            if next.incoming == 0 {
                queue.push_back(to);
            }
        }
    }
    if left != 0 {
        return Err("工厂解中的物料转换形成循环".into());
    }
    Ok(())
}
