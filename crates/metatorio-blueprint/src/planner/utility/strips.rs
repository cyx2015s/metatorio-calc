//! One small search policy, independent of the fluid-box verifier. Use
//! whole stacks directly above a compatible producer when each can be
//! assigned the same duty. Leave independent circuits apart otherwise.
use super::super::{Proposal, equipment};
use crate::{
    Blueprint, BlueprintActivity, LayoutOptions, ProductionDemand, fluid_ports::external_pipe_tile,
    layout::GridBuilder, schema::Direction,
};
use metatorio_core::{DualVar, NORMAL_QUALITY, mechanic::MechanicKind};
use std::collections::{HashMap, HashSet};

/// Only collapse a one-to-one match of solved rows. Ambiguity here does
/// not mean a different router cannot realize a many-to-many manifold.
fn partners(activities: &[BlueprintActivity]) -> HashMap<usize, usize> {
    let mut ports = HashMap::<&DualVar, Vec<(usize, f64)>>::new();
    for (i, a) in activities.iter().enumerate() {
        for p in &a.ports {
            if p.role == crate::PortRole::Operation && matches!(p.flow, DualVar::Fluid { .. }) {
                ports.entry(&p.flow).or_default().push((i, p.rate));
            }
        }
    }
    let mut pairs = HashMap::new();
    for group in ports.values() {
        let [a, b] = group.as_slice() else { continue };
        let (&(i, supply), &(j, demand)) = if a.1 > 0. { (a, b) } else { (b, a) };
        if activities[i].kind == MechanicKind::Boiler
            && activities[j].kind == MechanicKind::Generator
            && (supply + demand).abs() <= supply * 1e-10
        {
            pairs.insert(i, j);
        }
    }
    pairs
}

pub(super) fn pack<'a>(
    d: &'a ProductionDemand<'_>,
    opt: &LayoutOptions,
) -> Result<Proposal<'a>, String> {
    equipment::constraints(opt)?;
    let thermal = d
        .activities()
        .filter(|r| super::thermal(r.mechanic.kind))
        .map(|r| r.sol.mechanic);
    let mut plan = d
        .equipment_plan_for(None, thermal)
        .map_err(|e| e.to_string())?;
    let tasks = &plan.installations;
    let mut counts = Vec::new();
    let mut sizes = Vec::new();
    let mut area = 0;
    for task in tasks {
        let [device] = task.devices.as_slice() else {
            return Err("当前直连布局要求一种主体设备。".into());
        };
        let n = device.dedicated_count()?;
        let Some((w @ 1..=64, h @ 1..=64)) = device.footprint else {
            return Err("设备尺寸超出直连布局的搜索范围。".into());
        };
        area += n as u64 * w as u64 * h as u64;
        if area > 750_000 {
            return Err("设备占地超出直连布局的搜索预算。".into());
        }
        counts.push(n);
        sizes.push((w, h));
    }
    let mut groups = partners(tasks);
    groups
        .retain(|&a, b| counts[*b].is_multiple_of(counts[a]) && sizes[a].0 % 2 == sizes[*b].0 % 2);
    let joined = groups.values().copied().collect::<HashSet<_>>();
    let mut grid = GridBuilder::new();
    let mut placements = Vec::new();
    let mut reserve = Vec::new();
    let (mut x, mut tallest) = (0, 0);
    for (i, &count) in counts.iter().enumerate() {
        if joined.contains(&i) {
            continue;
        }
        let other = groups.get(&i).copied();
        let width = sizes[i].0.max(other.map_or(0, |j| sizes[j].0));
        let height = sizes[i].1 + other.map_or(0, |j| sizes[j].1 * (counts[j] / count) as i32);
        for _ in 0..count {
            let mut y = 0;
            let cluster = std::iter::once(i).chain(
                other
                    .into_iter()
                    .flat_map(|j| std::iter::repeat_n(j, counts[j] / count)),
            );
            for j in cluster {
                let task = &tasks[j];
                let entity = &task.devices[0].entity;
                let (w, h) = sizes[j];
                let left = x + (width - w) / 2;
                y -= h;
                let number = grid
                    .place_rect(&entity.id, left, y, w, h, None, |e| {
                        if !matches!(entity.quality.as_str(), "" | NORMAL_QUALITY) {
                            e.quality = Some(entity.quality.clone());
                        }
                    })
                    .map_err(|e| e.to_string())?;
                placements.push((task.mechanic, number));
                // The pole planner must not block the only valid inlet.
                for port in d.registry.device_boxes(&entity.id).into_iter().flatten() {
                    for face in &port.faces {
                        let ((px, py), _) =
                            external_pipe_tile(left, y, w, h, Direction::North, face);
                        reserve.push((px, py, 1, 1));
                    }
                }
            }
            x += width + 2 + opt.pole_size().0;
            tallest = tallest.max(height);
            if i64::from(x) * i64::from(tallest) > 750_000 {
                return Err("直连布局超过搜索预算。".into());
            }
        }
    }
    let mut bp = Blueprint::new(&plan.name, None, vec![]);
    bp.entities = grid.entities;
    equipment::wire(&mut bp, &plan, opt, d.delivery.store, reserve)?;
    equipment::bind(&mut plan, &bp, placements)?;
    Ok(Proposal::installation(d, bp, plan))
}
