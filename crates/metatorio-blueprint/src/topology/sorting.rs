//! Prove the controlled handoff from the physical contacts and both
//! circuit networks. Uncontrolled direct drops keep one-layer capacity.
use super::{
    Blueprint, BlueprintEntity, FluidPortRegistry, HashMap, HashSet, LayoutOptions, Port,
    RECYCLER_CHUTE,
    machines::Machines,
    transport_lanes::{Lanes, Point},
};
use crate::layout::sorting::{Sorter, stock_limit};
use serde_json::json;

#[derive(Default)]
pub(super) struct Checked {
    pub hands: HashMap<u32, HashSet<String>>,
    pub buffers: HashSet<u32>,
    pub all_controlled: bool,
}

impl Checked {
    pub fn allows(
        &self,
        item: &str,
        from: Port,
        to: Port,
        entities: &HashMap<u32, &BlueprintEntity>,
    ) -> bool {
        if let Some(owned) = self.hands.get(&to.0) {
            return owned.contains(item);
        }
        super::allows_item(item, from, to, entities)
    }
}

/// Inventory topology is proven from emitted contacts, including every
/// chute and extraction arm. In particular an LP stream name or a nearby
/// rectangle is not enough to authorize an unfiltered transport edge.
fn check_transfers(
    plan: &crate::FactoryPlan,
    by_id: &HashMap<u32, &BlueprintEntity>,
    lanes: &Lanes,
    machines: &Machines<'_>,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
    checked: &mut Checked,
) -> Result<(), String> {
    use std::collections::BTreeSet;
    let batch = options.belt_stack_size.max(1);
    for (&id, inventory) in &plan.transfer_inventories {
        let fault = || format!("unsafe transfer inventory #{id}");
        let stock = by_id.get(&id).ok_or_else(fault)?;
        let point = Point(id, None);
        if machines.contains_key(&id)
            || stock.control_behavior.is_some()
            || stock.quality.is_some()
            || stock.direction.unwrap_or(0) != 0
            || stock.mirror == Some(true)
            || !stock.items.is_empty()
            || stock.infinity_settings.is_some()
            || !stock.filters.is_empty()
        {
            return Err(fault());
        }
        let mut items = BTreeSet::new();
        for (source, (from, _)) in lanes.incoming.get(&point).ok_or_else(fault)? {
            let b = machines.get(&source.0).ok_or_else(fault)?;
            if !b.is_direct_drop
                || from.1 != RECYCLER_CHUTE
                || lanes.outgoing.get(source).is_none_or(|v| v.len() != 1)
                || ports.changes_quality(&b.machine_modules)
            {
                return Err(fault());
            }
            items.extend(b.item_outputs.iter().map(|(item, _)| item.clone()));
        }
        let setting = ports
            .transfer
            .setting(&stock.name, &items)
            .ok_or_else(fault)?;
        if items != inventory.items
            || !ports.transfer_items(&items, batch)
            || stock.recipe.as_deref() != setting.recipe
            || stock.recipe_quality.as_deref() != setting.quality
        {
            return Err(fault());
        }
        // Each filter owns one and only one item-quality key. A hand
        // waiting to fill cannot starve any other product of its outlet.
        for (tip, _) in lanes.outgoing.get(&point).ok_or_else(fault)? {
            let arm = by_id[&tip.0];
            let [filter] = arm.filters.as_slice() else {
                return Err(fault());
            };
            let Some(quality) = filter.quality.as_deref() else {
                return Err(fault());
            };
            let key = if quality == "normal" {
                filter.name.clone()
            } else {
                format!("{}@{quality}", filter.name)
            };
            if filter.index != 1
                || arm.use_filters != Some(true)
                || arm.control_behavior.is_some()
                || !ports.can_filter(&arm.name)
                || ports.inserter_reach(&arm.name) != Some(1)
                || !items.remove(&key)
                || lanes.incoming.get(tip).is_none_or(|v| v.len() != 1)
                || lanes
                    .outgoing
                    .get(tip)
                    .is_none_or(|v| v.len() != 1 || v[0].0.1.is_none())
                || (batch > 1
                    && (!ports.waits_for_hand(&arm.name)
                        || arm.override_stack_size != Some(batch)
                        || ports.arm_delivery_stack(&arm.name, options.tech_bonuses, Some(batch))
                            < batch))
                || (batch == 1
                    && ports.waits_for_hand(&arm.name)
                    && arm.override_stack_size != Some(1))
            {
                return Err(fault());
            }
        }
        if !items.is_empty() {
            return Err(fault());
        }
        checked.buffers.insert(id);
    }
    Ok(())
}

pub(super) fn check(
    bp: &Blueprint,
    plan: &crate::FactoryPlan,
    by_id: &HashMap<u32, &BlueprintEntity>,
    lanes: &Lanes,
    machines: &Machines<'_>,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<Checked, String> {
    let mut checked = Checked::default();
    check_transfers(plan, by_id, lanes, machines, ports, options, &mut checked)?;
    if options.belt_stack_size <= 1 || !machines.values().any(|b| b.is_direct_drop) {
        return Ok(checked);
    }
    let mut wires = HashMap::<(u32, u32), Vec<(u32, u32)>>::new();
    for &[a, x, b, y] in &bp.wires {
        wires.entry((a, x)).or_default().push((b, y));
        wires.entry((b, y)).or_default().push((a, x));
    }
    let neighbours = |id, pin| wires.get(&(id, pin)).map_or(&[][..], Vec::as_slice);
    let mut controlled = 0;
    let mut total = 0;
    for e in &bp.entities {
        let machine = e.entity_number;
        let Some(b) = machines.get(&machine).filter(|b| b.is_direct_drop) else {
            continue;
        };
        total += 1;
        let outgoing = |id| {
            lanes
                .outgoing
                .get(&Point(id, None))
                .map_or(&[][..], Vec::as_slice)
        };
        let edges = outgoing(machine);
        if let [(p, _)] = edges
            && plan.transfer_inventories.contains_key(&p.0)
        {
            controlled += 1;
            continue;
        }
        if edges.is_empty() || edges.iter().any(|(p, _)| p.1.is_some()) {
            continue;
        }
        let error = || format!("invalid controlled discharge at {} #{machine}", b.recipe);
        let mut s = if e.control_behavior.is_some() {
            Sorter::hopper(b, ports, options)
        } else {
            Sorter::new(b, ports, options)
        }
        .ok_or_else(error)?;
        let mut expected = HashSet::new();
        let stock = if let Some((name, stop)) = s.buffer {
            let [(p, (port, _))] = edges else {
                return Err(error());
            };
            if port.1 != RECYCLER_CHUTE
                || by_id[&p.0].name != name
                || !checked.buffers.insert(p.0)
                || lanes.incoming.get(p).is_none_or(|inlets| inlets.len() != 1)
            {
                return Err(error());
            }
            for (arm, _) in lanes
                .incoming
                .get(&Point(machine, None))
                .into_iter()
                .flatten()
            {
                if by_id[&arm.0].control_behavior != Some(stock_limit(stop))
                    || neighbours(arm.0, 1) != [(p.0, 1)]
                    || !neighbours(arm.0, 2).is_empty()
                {
                    return Err(error());
                }
                expected.insert((arm.0, 1));
            }
            if expected.is_empty() {
                return Err(error());
            }
            p.0
        } else {
            // A wired hand elsewhere on the perimeter can pick from
            // the machine but cannot stop its automatic discharge. Prove
            // that this very hand occupies the rotated landing tile.
            let [(p, _)] = edges else {
                return Err(error());
            };
            let arm = by_id[&p.0];
            let origin = (e.position.x, e.position.y);
            let target = (arm.position.x.floor() as i32, arm.position.y.floor() as i32);
            let distance = (origin.0 - arm.position.x).hypot(origin.1 - arm.position.y);
            if e.control_behavior != Some(json!({"read_contents":true}))
                || ports.direct_drop_tile(&e.name, origin, super::dir(e)) != Some(target)
                || !ports.can_read_result(&e.name, &arm.name, distance)
            {
                return Err(error());
            }
            machine
        };
        let arms = outgoing(stock);
        let mut assigned = HashSet::new();
        if arms.len() != s.loads.len() && !s.resize(b, ports, options, arms.len(), 0.94) {
            return Err(error());
        }
        for (p, _) in arms {
            let arm = by_id[&p.0];
            if arm.name != s.arm
                || arm.use_filters != Some(true)
                || !arm.filters.is_empty()
                || arm.override_stack_size != Some(s.hand)
                || arm.control_behavior != Some(json!({"circuit_set_filters":true}))
                || neighbours(p.0, 1) != [(stock, 1)]
                || outgoing(p.0).len() != 1
                || outgoing(p.0)[0].0.1.is_none()
            {
                return Err(error());
            }
            expected.insert((p.0, 1));
            let &[(bias, 2)] = neighbours(p.0, 2) else {
                return Err(error());
            };
            let constant = by_id.get(&bias).ok_or_else(error)?;
            if constant.name != "constant-combinator" || neighbours(bias, 2) != [(p.0, 2)] {
                return Err(error());
            }
            let i = (0..s.loads.len())
                .find(|&i| constant.control_behavior.as_ref() == Some(&s.selector(i)))
                .ok_or_else(error)?;
            if !assigned.insert(i) {
                return Err(error());
            }
            let keys = s
                .owners
                .iter()
                .filter(|(_, index)| **index == i)
                .map(|(k, _)| (*k).to_owned())
                .collect();
            checked.hands.insert(p.0, keys);
        }
        if neighbours(stock, 1).len() != expected.len()
            || neighbours(stock, 1).iter().any(|k| !expected.remove(k))
        {
            return Err(error());
        }
        controlled += 1;
    }
    checked.all_controlled = controlled > 0 && controlled == total;
    Ok(checked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::GridBuilder;
    use crate::schema::Direction::{East, North, West};
    use crate::topology::{Geometry, network};

    #[test]
    fn result_inventory_requires_an_actual_blocker_and_excludes_ingredients() {
        let registry = |slots, quality| {
            FluidPortRegistry::from_raw_dump(&json!({
                "item":{"ore":{"stack_size":50},"dust":{"stack_size":50},"salt":{"stack_size":50},
                    "bias":{"place_result":"constant-combinator"}},
                "constant-combinator":{"constant-combinator":{"collision_box":[[-0.3,-0.3],[0.3,0.3]],
                    "circuit_wire_max_distance":9}},
                "furnace":{"drum":{"circuit_connector":{},"circuit_wire_max_distance":9,
                    "result_inventory_size":slots,"vector_to_place_result":{"x":-0.8,"y":-2.9},
                    "effect_receiver":{"base_effect":{"quality":quality}}}},
                "inserter":{"grab":{"pickup_position":[0,-1],"insert_position":[0,1],
                    "rotation_speed":0.04,"extension_speed":0.1,"energy_source":{"type":"electric"},
                    "circuit_connector":{},"circuit_wire_max_distance":7,"filter_count":1,
                    "wait_for_full_hand":true,"max_belt_stack_size":4,"stack_size_bonus":7}}
            }))
        };
        let mut plan = crate::FactoryPlan::default();
        plan.branches.push(
            serde_json::from_value(json!({
                "index":0,"recipe":"separate","recipe_quality":"normal","machine":"drum",
                "machine_quality":"normal","machine_count":1,"exact_machines":1.,
                "footprint":[5,3],"is_direct_drop":true,"machine_modules":[],
                "item_inputs":[["ore",1.]],"item_outputs":[["dust",1.],["salt",1.]],
                "fluid_inputs":[],"fluid_outputs":[]
            }))
            .unwrap(),
        );
        let b = &plan.branches[0];
        let mut opt = LayoutOptions {
            inserter_name: "grab".into(),
            output_inserter_name: None,
            belt_stack_size: 4,
            ..Default::default()
        };
        opt.tech_bonuses.belt_stack_size_bonus = 3;
        let ports = registry(2, 0.);
        let s = Sorter::hopper(b, &ports, &opt).unwrap();
        assert_eq!(s.hand, 8);
        assert_eq!(s.owners["ore"], usize::MAX);
        assert!(Sorter::hopper(b, &registry(1, 0.), &opt).is_none());
        assert!(Sorter::hopper(b, &registry(2, 0.1), &opt).is_none());
        assert!(!ports.can_read_result("drum", "grab", 7.01));
        let mut looped = b.clone();
        looped.item_inputs[0].0 = "salt".into();
        assert!(Sorter::hopper(&looped, &ports, &opt).is_none());

        let spec = opt.effective_belt_spec();
        let mut grid = GridBuilder::new();
        let m = grid
            .place_rect("drum", -5, -3, 5, 3, Some(East), |e| {
                e.control_behavior = Some(json!({"read_contents":true}));
            })
            .unwrap();
        let arm = grid
            .place_rect("grab", 0, -3, 1, 1, Some(West), |e| {
                e.control_behavior = Some(json!({"circuit_set_filters":true}));
                e.use_filters = Some(true);
                e.override_stack_size = Some(s.hand);
            })
            .unwrap();
        let bias = grid
            .place_rect("constant-combinator", 0, -2, 1, 1, None, |e| {
                e.control_behavior = Some(s.selector(0));
            })
            .unwrap();
        for y in -3..=-1 {
            grid.place_belt_spec(&spec, 1, y, North).unwrap();
        }
        let mut bp = Blueprint::new("offset chute", None, vec![]);
        bp.entities = grid.entities;
        bp.wires = vec![[m, 1, arm, 1], [arm, 2, bias, 2]];
        let verify = |bp: &Blueprint| {
            let graph = network(bp, &Geometry::new(&plan, &opt), &ports, &opt).unwrap();
            let ids = bp.entities.iter().map(|e| (e.entity_number, e)).collect();
            let lanes = Lanes::new(&graph.belts, &ids, &spec, &ports);
            check(
                bp,
                &plan,
                &ids,
                &lanes,
                &HashMap::from([(m, b)]),
                &ports,
                &opt,
            )
            .is_ok_and(|v| v.all_controlled && v.hands[&arm].len() == 2)
        };
        assert!(verify(&bp));
        // Both tiles can reach the machine and the same belt. Only
        // one blocks the offset chute.
        let mut moved = bp.clone();
        moved
            .entities
            .iter_mut()
            .find(|e| e.entity_number == arm)
            .unwrap()
            .position
            .y += 2.;
        assert!(!verify(&moved));
        bp.wires.pop();
        assert!(!verify(&bp));
    }
}
