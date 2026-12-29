//! Material routing for a single solved factory. The LP supplies amounts at
//! ports, not a pairing between producers and consumers. Mix proportionally
//! *at each port*. In particular, a 15 °C feed cannot bypass its heater on
//! the way to a hot-water inlet just because both labels say "water".

use super::{FactoryGraph, FlowEdge, MechanicNode, mechanic_display, qualified_name};
use metatorio_core::{Context, DualVar, GameState, expand::expand_one, mechanic::MechanicKind};
use metatorio_runtime::{
    boundary::FactoryBoundary,
    factorio::network::FactoryClusterAnchor,
    solve::{SolveResult, SolveSnapshot, SolveStatus},
};
use metatorio_solver::{AIndexMap, CompensatedSum};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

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
}

fn material(flow: &DualVar) -> bool {
    matches!(flow, DualVar::Item(_) | DualVar::Fluid { .. })
}

/// Extract a transport estimate from the result and environment of one
/// [SolveSnapshot::solve_with_environment] call. Physical item and fluid
/// amounts use the same enabled row IDs and active transfers as the LP.
/// Edges estimate transfers between distinct activities. Internal returns
/// such as a recirculating catalyst are netted at their own device. Delivery
/// planners must use metatorio_core::expand::port_flows_components for gross loads.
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
        || solution.report.accessibility_epoch != snapshot.accessibility_epoch
    {
        return Err("工厂解与网络分析快照不匹配".into());
    }
    let SolveStatus::Solved { mechanics, .. } = &solution.status else {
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
        let fields = mech.components();
        let variable = expand_one(id, fields, &ctx)
            .ok_or_else(|| format!("工厂解中机制 #{} 无法展开为有效生产列", row.mechanic.0))?;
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
        if !material_port {
            continue;
        }
        let (name, machine, is_external_source, setup_complexity) = mechanic_display(fields, &ctx);
        // Anonymous fuel conversion, heat extraction and disposal end or
        // start a material route. Their rates are not numbers of machines.
        let boundary = matches!(
            fields.kind,
            MechanicKind::ItemFuel
                | MechanicKind::FluidFuel
                | MechanicKind::FluidHeat
                | MechanicKind::TileDispose
        );
        graph.nodes.push(MechanicNode {
            id,
            anchor: (!boundary).then_some(FactoryClusterAnchor::Mechanic(row.mechanic)),
            name,
            machine,
            machines: if boundary { 0. } else { row.amount },
            is_external_source,
            is_target_sink: false,
            distinct_outputs: outputs.max(1),
            setup_complexity,
        });
    }

    // The shared boundary verifies direction, identity, amount and heat
    // yield of each conversion before its material is routed.
    let settled = FactoryBoundary::from_result(factory, solution, &snapshot.store)?;
    for transfer in &solution.report.transfers {
        if !material(&transfer.from) {
            continue;
        }
        ports.entry(transfer.to.clone()).or_default().incoming += 1;
        let to = ports.get_index_of(&transfer.to).unwrap();
        ports
            .entry(transfer.from.clone())
            .or_default()
            .transfers
            .push((to, transfer.amount));
    }
    for (key, balance) in settled.ports().filter(|(key, _)| material(key)) {
        let e = balance.exchange.expect("complete solution");
        let order = balance.goal.unwrap_or_default();
        if e.purchase == 0. && e.disposal == 0. && e.open_input == 0. && order == 0. {
            continue;
        }
        let port = ports.entry(key.clone()).or_default();
        if e.purchase > 0. {
            let id = boundary(&mut graph.nodes, key, Boundary::Purchase);
            port.supply.insert(id, e.purchase);
        }
        if e.disposal > 0. {
            let id = boundary(&mut graph.nodes, key, Boundary::Disposal);
            port.demand.push((id, e.disposal));
        }
        if order > 0. {
            let id = boundary(&mut graph.nodes, key, Boundary::Target);
            port.demand.push((id, order));
        } else if order < 0. {
            let id = boundary(&mut graph.nodes, key, Boundary::Reverse);
            port.supply.insert(id, -order);
        }
        // An open inlet is possible only with no physical producer. A
        // missing transfer must never turn into a new external source.
        if e.open_input > 0. && port.supply.is_empty() && port.incoming == 0 {
            let id = boundary(&mut graph.nodes, key, Boundary::Open);
            port.supply.insert(id, e.open_input);
        }
    }
    route(ports, &mut graph.edges, belt_speed)?;
    Ok(graph)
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
    let item = match key {
        DualVar::Item(item) => qualified_name(item),
        DualVar::Fluid {
            name,
            temperature: [lo, hi],
        } if lo == hi => format!("{name} ({lo} °C)"),
        DualVar::Fluid {
            name,
            temperature: [lo, hi],
        } => format!("{name} ({lo}–{hi} °C)"),
        _ => unreachable!("only material ports have a transport boundary"),
    };
    let (label, machine, sink) = match kind {
        Boundary::Purchase => ("ext", "external", false),
        Boundary::Disposal => ("dispose", "disposal", true),
        Boundary::Target => ("target", "target", true),
        Boundary::Reverse => ("reverse", "reverse", false),
        Boundary::Open => ("open", "open", false),
    };
    nodes.push(MechanicNode {
        id,
        anchor: Some(FactoryClusterAnchor::Flow(key.clone())),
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
        let capacity = match key {
            DualVar::Item(_) => belt_speed,
            DualVar::Fluid { .. } => 4800.,
            _ => return Err(format!("{key:?} 不属于物品或流体运输端口")),
        };
        let material = Arc::new(key.clone());
        for (to, demand) in port.demand {
            for (&from, &supply) in &port.supply {
                if from == to {
                    continue;
                }
                let rate = allocate(supply, demand);
                let logistics_weight = rate / capacity;
                if !logistics_weight.is_finite() || logistics_weight <= 0. {
                    return Err(format!("{key:?} 物流权重超出可表示范围"));
                }
                edges.push(FlowEdge {
                    from,
                    to,
                    material: material.clone(),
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
