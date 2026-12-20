//! Recognise an auxiliary pair only after checking its complete circulation.
//! Do not exempt arbitrary extra furnaces, storage or hands from the
//! branch, cleanup and wiring checks for the production plan.
use super::*;
use crate::schema::{INVENTORY_FURNACE_MODULES, build_module_insert_plans};

#[derive(Default)]
pub(super) struct Checked {
    pub transfers: HashMap<u32, (Option<u32>, u32)>,
    pub units: HashSet<u32>,
}

pub(super) fn check(
    bp: &Blueprint,
    plan: &FactoryPlan,
    layout: &LayoutReport,
    ports: &crate::FluidPortRegistry,
    indices: &HashMap<u32, usize>,
    tiles: &HashMap<(i32, i32), usize>,
) -> Option<Checked> {
    let mut checked = Checked::default();
    let mut isolated = HashSet::new();
    let mut expected = HashSet::new();
    let get = |id: u32| indices.get(&id).and_then(|i| bp.entities.get(*i));
    for q in &layout.recovery_loops {
        if plan
            .external_items
            .iter()
            .chain(&plan.target_outputs)
            .chain(&plan.overflow_items)
            .chain(&plan.terrain_demand_items)
            .any(|(k, _)| k == &q.item)
        {
            return None;
        }
        let paired = q
            .units
            .into_iter()
            .chain(q.bins)
            .chain(q.hands)
            .chain([q.feed]);
        if paired.into_iter().any(|id| !isolated.insert(id)) {
            return None;
        }
        let first = get(q.units[0])?;
        let model = plan.branches.iter().find(|b| {
            b.is_direct_drop
                && b.machine == first.name
                && b.machine_quality == first.quality.as_deref().unwrap_or("normal")
                && first.items
                    == build_module_insert_plans(&b.machine_modules, INVENTORY_FURNACE_MODULES)
                && b.item_outputs.iter().any(|(k, _)| k == &q.item)
                && ports.can_reclaim(b, &q.item, |_| 0.)
        })?;
        for side in 0..2 {
            let unit = get(q.units[side])?;
            let chest = get(q.bins[side])?;
            let dir = unit
                .direction
                .and_then(Direction::from_u8)
                .unwrap_or(Direction::North);
            let drop =
                ports.direct_drop_tile(&unit.name, (unit.position.x, unit.position.y), dir)?;
            if unit.name != model.machine
                || unit.recipe.is_some()
                || unit.recipe_quality.is_some()
                || unit.quality.as_deref().unwrap_or("normal") != model.machine_quality
                || unit.items
                    != build_module_insert_plans(&model.machine_modules, INVENTORY_FURNACE_MODULES)
                || unit.control_behavior.is_some()
                || tiles.get(&drop) != indices.get(&q.bins[side])
                || Some(chest.name.as_str()) != ports.buffer(16)
                || chest.control_behavior.is_some()
                || layout.branch_layouts.iter().any(|area| {
                    area.machine == unit.name
                        && area.contains_machine(unit.position.x, unit.position.y)
                })
            {
                return None;
            }
            checked.units.insert(q.units[side]);
            checked
                .transfers
                .insert(q.hands[side], (Some(q.bins[side]), q.units[1 - side]));
            expected.insert([q.feed, 1, q.bins[side], 1]);
        }
        checked.transfers.insert(q.feed, (None, q.bins[0]));
        for id in [q.feed, q.hands[0], q.hands[1]] {
            let e = get(id)?;
            let control = (id == q.feed).then(|| crate::layout::sorting::stock_limit(32));
            if Some(e.name.as_str()) != ports.cleanup_arm(1)
                || e.use_filters == Some(true)
                || !e.filters.is_empty()
                || e.control_behavior != control
                || e.override_stack_size.is_some()
            {
                return None;
            }
        }
    }
    for &[a, u, b, v] in &bp.wires {
        if (isolated.contains(&a) || isolated.contains(&b))
            && !expected.remove(&[a, u, b, v])
            && !expected.remove(&[b, v, a, u])
        {
            return None;
        }
    }
    expected.is_empty().then_some(checked)
}
