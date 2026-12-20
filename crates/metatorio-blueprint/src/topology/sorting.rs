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

pub(super) fn check(
    bp: &Blueprint,
    by_id: &HashMap<u32, &BlueprintEntity>,
    lanes: &Lanes,
    machines: &Machines<'_>,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<Checked, String> {
    let mut checked = Checked::default();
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
        if edges.is_empty() || edges.iter().any(|(p, _)| p.1.is_some()) {
            continue;
        }
        let error = || format!("invalid controlled discharge at {} #{machine}", b.recipe);
        let mut s = Sorter::new(b, ports, options).ok_or_else(error)?;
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
            if e.control_behavior != Some(json!({"read_contents":true})) {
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
