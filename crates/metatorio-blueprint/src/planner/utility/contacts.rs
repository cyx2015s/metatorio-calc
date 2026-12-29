use super::{FluidCircuit, FluidContact, thermal};
use crate::{
    Blueprint, FactoryPlan, FluidPortKind, FluidPortRegistry, LayoutOptions,
    fluid_ports::rotate_offset,
    schema::Direction,
    topology::{Geometry, Tile, contact, dir},
};
use metatorio_core::DualVar;
use metatorio_data::{BoilerComponent, store::PrototypeStore, types::BoilerMode};
use metatorio_solver::CompensatedSum;
use std::collections::{HashMap, HashSet};

struct BoxLoad<'a> {
    entity: u32,
    flow: &'a DualVar,
    rate: f64,
    rect: (i32, i32, i32, i32),
    limit: i32,
}

#[derive(Clone, Copy)]
struct Face {
    node: usize,
    kind: FluidPortKind,
    dir: Direction,
}

impl Face {
    fn permits(self, output: bool) -> bool {
        self.kind == FluidPortKind::InputOutput || (self.kind == FluidPortKind::Output) == output
    }
}

/// Rebuild from physical entities. The direct-contact implementation
/// supports one box per signed fluid rate, with no hidden mixing, pumps,
/// heating of a second fuel, or inferred temperature conversion.
pub(crate) fn circuits(
    bp: &Blueprint,
    plan: &FactoryPlan,
    opts: &LayoutOptions,
    registry: &FluidPortRegistry,
    store: &PrototypeStore,
) -> Result<Vec<FluidCircuit>, String> {
    if !plan.installations.iter().any(|a| thermal(a.kind)) {
        return Ok(vec![]);
    }
    let geometry = Geometry::new(plan, opts);
    let mut occupied = HashSet::new();
    let mut entities = HashMap::new();
    for e in &bp.entities {
        let (x, y, w, h) = geometry.rect(e);
        for col in x..x + w {
            occupied.extend((y..y + h).map(|row| (col, row)));
        }
        entities.insert(e.entity_number, e);
    }
    let mut nodes = Vec::new();
    let mut contacts = HashMap::new();
    for a in plan.installations.iter().filter(|a| thermal(a.kind)) {
        let [device] = a.devices.as_slice() else {
            return Err("独立热机必须对应单一主体设备。".into());
        };
        let name = &device.entity.id;
        // A solved temperature change does not prove a second storage.
        // Consult the installed device even when replaying an older layout
        // whose plumbing registry still has a separate working outlet.
        if store
            .entity(name)
            .and_then(|r| r.component::<BoilerComponent>())
            .is_some_and(|boiler| boiler.mode() == BoilerMode::HeatFluidInside)
        {
            return Err(format!(
                "锅炉「{name}」在同一流体箱内加热，直连布局无法确认独立的工作出口。"
            ));
        }
        let boxes = registry
            .device_boxes(name)
            .ok_or_else(|| format!("无法核对「{name}」的管口类型、连接类别和方向。"))?;
        let mut flows = a
            .ports
            .iter()
            .filter(|p| matches!(p.flow, DualVar::Fluid { .. }))
            .collect::<Vec<_>>();
        for port in boxes {
            let mut candidates = flows.iter().enumerate().filter(|(_, p)| {
                p.role == port.role
                    && (p.rate > 0.) == port.output
                    && matches!(&p.flow, DualVar::Fluid { name, .. }
                    if port.filter.as_ref().is_none_or(|k| k == name))
            });
            let Some((idx, _)) = candidates.next().filter(|_| candidates.next().is_none()) else {
                return Err(format!("无法唯一匹配「{name}」的流体箱。"));
            };
            let load = flows.remove(idx);
            device.check_loads()?;
            for placement in &device.placements {
                let id = &placement.entity;
                let e = entities
                    .get(id)
                    .ok_or_else(|| format!("缺少独立设备 #{id}"))?;
                let rect = geometry.rect(e);
                let node = nodes.len();
                nodes.push(BoxLoad {
                    entity: *id,
                    flow: &load.flow,
                    rate: load.rate * (placement.load / device.equivalents),
                    rect,
                    limit: port
                        .extent
                        .or_else(|| registry.default_pipeline_extent())
                        .ok_or_else(|| format!("无法核对「{name}」的流体箱跨度限制"))?,
                });
                for f in &port.faces {
                    let direction = crate::fluid_ports::rotate_direction(f.direction, dir(e));
                    let pair = contact(rotate_offset(f.position, dir(e)), rect, direction)?;
                    let face = Face {
                        node,
                        kind: f.kind,
                        dir: direction,
                    };
                    if contacts.insert(pair, face).is_some() {
                        return Err(format!("设备 #{id} 存在重叠的流体接口。"));
                    }
                }
            }
        }
        if !flows.is_empty() {
            return Err(format!("「{name}」仍有未对接的流体需求。"));
        }
    }
    trace(&nodes, contacts, &occupied)
}

fn trace(
    nodes: &[BoxLoad<'_>],
    faces: HashMap<(Tile, Tile), Face>,
    occupied: &HashSet<Tile>,
) -> Result<Vec<FluidCircuit>, String> {
    let mut links = vec![Vec::new(); nodes.len()];
    let mut open = vec![Vec::new(); nodes.len()];
    let mut claims = HashMap::<Tile, usize>::new();
    for (&(_, tile), _) in &faces {
        *claims.entry(tile).or_default() += 1;
    }
    for (&(p, q), &a) in &faces {
        let Some(&b) = faces.get(&(q, p)) else {
            // A connecting pipe at this tile must not join a second box.
            if !occupied.contains(&q) && claims[&q] == 1 {
                open[a.node].push((q, a));
            }
            continue;
        };
        let (u, v) = (&nodes[a.node], &nodes[b.node]);
        if u.flow != v.flow || !a.permits(u.rate > 0.) {
            return Err(format!(
                "设备 #{} 与 #{} 的流体、温区或接口方向冲突。",
                u.entity, v.entity
            ));
        }
        links[a.node].push((b.node, a.kind));
    }
    let mut taken = HashSet::new();
    let mut seen = vec![false; nodes.len()];
    let mut circuits = Vec::new();
    for (root, start) in nodes.iter().enumerate() {
        if seen[root] {
            continue;
        }
        let mut connected = Vec::new();
        let mut stack = vec![root];
        let mut faces = Vec::new();
        let mut edges = Vec::new();
        let mut limit = i32::MAX;
        let mut limits = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        while let Some(i) = stack.pop() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            let load = &nodes[i];
            connected.push(i);
            let (x, y, w, h) = load.rect;
            limits.0 = limits.0.min(x);
            limits.1 = limits.1.min(y);
            limits.2 = limits.2.max(x + w - 1);
            limits.3 = limits.3.max(y + h - 1);
            if load.limit > 0 {
                limit = limit.min(load.limit);
            }
            // Bidirectional backs are pass-through. A one-way linked
            // terminal may only source or consume its own signed load.
            let terminal = links[i]
                .iter()
                .any(|(_, k)| *k != FluidPortKind::InputOutput);
            if terminal && links[i].len() > 1 {
                return Err(format!(
                    "设备 #{} 通过单向管口转送流体，当前无法验证。",
                    load.entity
                ));
            }
            if !terminal {
                faces.extend_from_slice(&open[i]);
            }
            for &(j, _) in &links[i] {
                if load.entity < nodes[j].entity {
                    edges.push((load.entity, nodes[j].entity));
                }
                stack.push(j);
            }
        }
        connected.sort_unstable_by_key(|i| nodes[*i].entity);
        edges.sort_unstable();
        let mut net = CompensatedSum::default();
        let mut gross = CompensatedSum::default();
        let mut members = Vec::new();
        for i in connected {
            let m = &nodes[i];
            members.push(m.entity);
            net.add(m.rate);
            gross.add(m.rate.abs());
        }
        let residual = net.value();
        if !residual.is_finite() || !gross.value().is_finite() {
            return Err("流体回路负载无效。".into());
        }
        let rate = if residual.abs() <= gross.value() * 1e-10 {
            0.
        } else {
            residual
        };
        let access = if rate == 0. {
            None
        } else {
            let Some((tile, face)) = faces
                .into_iter()
                .filter(|(tile, f)| {
                    f.permits(rate > 0.)
                        && [(0, 1), (0, -1), (1, 0), (-1, 0)]
                            .iter()
                            .all(|(dx, dy)| !taken.contains(&(tile.0 + dx, tile.1 + dy)))
                })
                .min_by_key(|(tile, f)| (nodes[f.node].entity, *tile))
            else {
                return Err(format!(
                    "设备 #{} 的 {:?} 回路净负载为 {rate}，没有方向正确且独立的接管位置。",
                    start.entity, start.flow
                ));
            };
            taken.insert(tile);
            limits.0 = limits.0.min(tile.0);
            limits.1 = limits.1.min(tile.1);
            limits.2 = limits.2.max(tile.0);
            limits.3 = limits.3.max(tile.1);
            Some(FluidContact {
                entity: nodes[face.node].entity,
                tile,
                direction: face.dir.as_u8(),
            })
        };
        let extent = (limits.2 - limits.0).max(limits.3 - limits.1) + 1;
        if extent > limit {
            return Err(format!(
                "设备 #{} 的回路超过管线范围 {limit}。",
                start.entity
            ));
        }
        circuits.push(FluidCircuit {
            flow: start.flow.clone(),
            rate,
            extent,
            entities: members,
            links: edges,
            access,
        });
    }
    Ok(circuits)
}
