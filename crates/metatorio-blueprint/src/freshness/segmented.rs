//! Additional inventory controls for dedicated, slow, perishable imports.
use super::*;
use crate::extract::BranchSpec;
use crate::topology::stock::{self, Supply};

fn belt_meter(item: &str, gate: u32, readers: Vec<u32>, limit: u32, terminal: bool) -> MeteredFeed {
    MeteredFeed {
        item: item.into(),
        gate,
        readers,
        limit,
        terminal,
        output_arm: None,
        outlet: None,
    }
}

fn controls(
    supply: &Supply<'_>,
    assigned: &HashMap<u32, &BranchSpec>,
    layout: &LayoutReport,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    item: &str,
) -> Result<(Vec<MeteredFeed>, bool), String> {
    let spec = options.effective_belt_spec();
    let life = ports.spoil_ticks(item).unwrap_or(0) as f64 / 60.;
    let stack = f64::from(options.belt_stack_size.max(1));
    let tile = 8. * stack;
    let velocity = spec.items_per_sec / tile;
    if !ports.spoils_without_item(item)
        || stack > 1.
        || life <= 0.
        || !velocity.is_finite()
        || velocity <= 0.
    {
        return Err(format!("{item} 需要独立的低速供料带"));
    }
    let tree = supply
        .trace(layout, item, &spec, assigned)
        .ok_or_else(|| format!("{item} 供料树不独立"))?;
    let map = &supply.entities;
    let distance = |u, v| {
        let a = map[&u];
        let b = map[&v];
        (a.position.x - b.position.x).abs() + (a.position.y - b.position.y).abs()
    };
    let mut used = BTreeSet::new();
    let mut result = Vec::new();
    let mut ages = vec![];
    let mut risk = false;
    for line in &tree {
        let length = 1.
            + line
                .path
                .windows(2)
                .map(|w| distance(w[0], w[1]))
                .sum::<f64>();
        let travel = length / velocity;
        let mut age = line.parent.map_or(0., |p| ages[p]);
        let leaf = !line.pickups.is_empty();
        if line.parent.is_none() || leaf {
            let gate = line.path[0];
            let reader =
                line.path.iter().skip(1).find(|&&i| {
                    map[&i].name == spec.belt_name && distance(i, gate) <= BELT_WIRE_REACH
                });
            let Some(&reader) = reader.filter(|_| map[&gate].name == spec.belt_name) else {
                return Err(format!("{item} 支路入口无法读带"));
            };
            let budget = if leaf {
                (tile + 1. + travel * line.rate).max(2. * tile + 1.)
            } else {
                2. * tile + 1. + 1.25 * travel * line.rate
            };
            let limit = budget.ceil() as u32;
            age += travel.max(f64::from(limit) / line.rate);
            result.push(belt_meter(item, gate, vec![reader], limit, false));
        } else {
            age += length * tile / line.rate;
        }
        // A very short lifetime is advisory. The player may supply
        // fewer items, insert them locally, or tolerate some losses.
        risk |= age * 2. > life;
        ages.push(age);
        // The gate sits *before* a pickup. Read all surface tiles up
        // to the next gate, otherwise an unobserved hole can take the
        // next pulse while the previous one still sits on the line.
        let mut flow = line.rate;
        for (i, pick) in line.pickups.iter().enumerate() {
            let first = pick.at;
            let end = match line.pickups.get(i + 1) {
                Some(p) => p.at - 1,
                None => first + 1,
            };
            if first == 0 || first >= end || end - first > BELT_WIRE_REACH as usize {
                return Err(format!("{item} 取料间隔无法分段"));
            }
            let gate = line.path[first - 1];
            let cells = &line.path[first..end];
            let gate_dir = dir(map[&gate]);
            if map[&gate].name != spec.belt_name
                || cells
                    .iter()
                    .any(|v| map[v].name != spec.belt_name || dir(map[v]) != gate_dir)
            {
                return Err(format!("{item} 分段需要连续直带"));
            }
            // Allow one slot on each side of the window (four
            // positions per tile per lane) plus two logic ticks for
            // stopping and restarting. Keep the terminal at one.
            let period = (cells.len() as f64 + 0.5) / velocity + 2. / 60.;
            let limit = if flow * period <= 1. + 1e-6 {
                1
            } else if i + 1 < line.pickups.len() && flow * period <= 2. + 1e-6 {
                2
            } else {
                return Err(format!("{item} 分段运力不足 {flow:.2}"));
            };
            result.push(belt_meter(item, gate, cells.to_vec(), limit, true));
            flow -= pick.rate;
        }
    }
    if result
        .iter()
        .any(|m| !used.insert(m.gate) || m.readers.iter().any(|id| !used.insert(*id)))
    {
        return Err(format!("{item} 计量范围重叠"));
    }
    Ok((result, risk))
}

/// Prepare and check all affected inputs before changing the blueprint.
/// Keep existing terminal and entry circuits, updating only their limits.
pub(crate) fn apply(
    bp: &mut Blueprint,
    layout: &mut LayoutReport,
    plan: &FactoryPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    items: &[String],
) -> Result<(), String> {
    let (supply, assigned) = stock::analyze(bp, plan, layout, ports, options)?;
    let mut meters = Vec::new();
    let mut risks = Vec::new();
    for item in items {
        let (controls, risk) = controls(&supply, &assigned, layout, ports, options, item)?;
        meters.extend(controls);
        if risk {
            risks.push(item.clone());
        }
    }
    let index: HashMap<_, _> = bp
        .entities
        .iter()
        .enumerate()
        .map(|(i, e)| (e.entity_number, i))
        .collect();
    let existing: HashMap<_, _> = layout
        .metered_inputs
        .iter()
        .filter(|m| items.contains(&m.item))
        .map(|m| (m.gate, m))
        .collect();
    for old in existing.values() {
        if old.output_arm.is_some()
            || old.outlet.is_some()
            || !meters.iter().any(|m| {
                m.item == old.item
                    && m.gate == old.gate
                    && m.readers == old.readers
                    && m.terminal == old.terminal
            })
            || supply
                .entities
                .get(&old.gate)
                .and_then(|e| e.control_behavior.as_ref())
                != Some(&old.condition())
        {
            return Err(format!("{} 不能替换现有控制", old.item));
        }
    }
    let mut busy = BTreeSet::new();
    for [a, _, b, _] in &bp.wires {
        busy.extend([*a, *b]);
    }
    for m in &meters {
        if !existing.contains_key(&m.gate)
            && std::iter::once(&m.gate)
                .chain(&m.readers)
                .any(|id| supply.entities[id].control_behavior.is_some() || !busy.insert(*id))
        {
            return Err(format!("{} 支路与其他控制冲突", m.item));
        }
    }
    for m in &meters {
        bp.entities[index[&m.gate]].control_behavior = Some(m.condition());
        if existing.contains_key(&m.gate) {
            continue;
        }
        for id in &m.readers {
            bp.entities[index[id]].control_behavior = Some(m.sensor());
            bp.wires.push(m.wire(*id));
        }
    }
    layout.metered_inputs.retain(|m| !items.contains(&m.item));
    layout.metered_inputs.extend(meters);
    layout.segmented_inputs.extend_from_slice(items);
    layout.spoilage_risks.extend(risks);
    layout.total_wires = bp.wires.len();
    Ok(())
}

// Reconstruct both the path and the budgets from the final entities.
// A locally correct wire does not certify that no pickup was skipped.
pub(crate) fn verify(
    supply: &Supply<'_>,
    assigned: &HashMap<u32, &BranchSpec>,
    layout: &LayoutReport,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    errors: &mut Vec<String>,
) {
    let mut seen = BTreeSet::new();
    for item in &layout.segmented_inputs {
        let expected = controls(supply, assigned, layout, ports, options, item);
        let actual: HashMap<_, _> = layout
            .metered_inputs
            .iter()
            .filter(|m| m.item == *item)
            .map(|m| (m.gate, m))
            .collect();
        if !seen.insert(item)
            || !expected.is_ok_and(|(v, risk)| {
                risk == layout.spoilage_risks.contains(item)
                    && v.len() == actual.len()
                    && v.iter().all(|a| {
                        actual.get(&a.gate).is_some_and(|b| {
                            a.terminal == b.terminal
                                && a.limit == b.limit
                                && a.readers == b.readers
                                && b.output_arm.is_none()
                                && b.outlet.is_none()
                        })
                    })
            })
        {
            errors.push(format!("{item} 的分段计量与实际取料点或支路库存不符"));
        }
    }
}

#[cfg(test)]
#[path = "segmented_tests.rs"]
mod tests;
