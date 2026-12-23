//! Follow a dedicated external supply through its physical splitters.
//! A belt, a pair of tunnel mouths and a hand are distinct in this graph.
//! The production row geometry is used only to bind the entity a hand serves.
use super::*;

#[derive(Debug)]
pub(crate) struct Pickup {
    pub at: usize,
    pub rate: f64,
}

#[derive(Debug, Default)]
pub(crate) struct Reach {
    /// Conveyor IDs in travel order. A splitter terminates a reach.
    pub path: Vec<u32>,
    pub pickups: Vec<Pickup>,
    pub rate: f64,
    pub parent: Option<usize>,
}

pub(crate) struct Supply<'a> {
    pub(crate) entities: HashMap<u32, &'a BlueprintEntity>,
    pub(super) upstream: HashMap<u32, Vec<u32>>,
    pub(super) downstream: HashMap<u32, Vec<u32>>,
    pub(super) hands: HashMap<u32, Vec<u32>>,
    drops: HashMap<u32, u32>,
}

impl<'a> Supply<'a> {
    pub(super) fn new(
        bp: &'a Blueprint,
        edges: &Graph,
        spec: &crate::BeltSpec,
        ports: &FluidPortRegistry,
    ) -> Self {
        let entities: HashMap<_, _> = bp.entities.iter().map(|e| (e.entity_number, e)).collect();
        let mut index = Self {
            entities,
            upstream: HashMap::new(),
            downstream: HashMap::new(),
            hands: HashMap::new(),
            drops: HashMap::new(),
        };
        for &(Port(src, _), Port(dst, _)) in &edges.edges {
            let a = index.entities[&src];
            let b = index.entities[&dst];
            if belt(b, spec) {
                index.upstream.entry(dst).or_default().push(src);
                index.downstream.entry(src).or_default().push(dst);
            }
            if ports.inserter_reach(&b.name).is_some() {
                index.hands.entry(src).or_default().push(dst);
            }
            if ports.inserter_reach(&a.name).is_some() {
                index.drops.insert(src, dst);
            }
        }
        index
    }

    pub(crate) fn trace(
        &self,
        layout: &crate::LayoutReport,
        item: &str,
        spec: &crate::BeltSpec,
        assigned: &HashMap<u32, &crate::extract::BranchSpec>,
    ) -> Option<Vec<Reach>> {
        let mut inlets = layout.item_ports.iter().filter(|p| p.resource == item);
        let port = inlets.next()?;
        if port.output
            || inlets.next().is_some()
            || assigned
                .values()
                .any(|b| b.item_outputs.iter().any(|(key, _)| key == item))
        {
            return None;
        }
        let start = self.entities.values().find(|e| {
            e.name == spec.belt_name
                && (e.position.x.floor() as i32, e.position.y.floor() as i32) == port.tile()
        })?;
        let mut todo = vec![(start.entity_number, None, None)];
        let mut visited = HashSet::new();
        let mut served = HashSet::new();
        let mut lines = Vec::new();
        while let Some((mut id, mut prev, parent)) = todo.pop() {
            let mut line = Reach {
                parent,
                ..Default::default()
            };
            loop {
                let e = self.entities[&id];
                // Reject a merge, a second producer or a cycle. A whole
                // line reader cannot attribute inventory across joins.
                if !visited.insert(id)
                    || self.upstream.get(&id).map_or(&[][..], Vec::as_slice) != prev.as_slice()
                {
                    return None;
                }
                let next = self.downstream.get(&id).map_or(&[][..], Vec::as_slice);
                if e.name == spec.splitter_name {
                    if e.filter.is_some()
                        || e.output_priority.is_some()
                        || e.input_priority.is_some()
                        || e.control_behavior.is_some()
                        || self.hands.contains_key(&id)
                        || next.len() != 2
                        || line.path.is_empty()
                        || !line.pickups.is_empty()
                    {
                        return None;
                    }
                    for &child in next.iter().rev() {
                        todo.push((child, Some(id), Some(lines.len())));
                    }
                    break;
                }
                if let Some(arms) = self.hands.get(&id) {
                    let &[hand] = arms.as_slice() else {
                        return None;
                    };
                    let arm = self.entities[&hand];
                    let &machine = self.drops.get(&hand)?;
                    let b = assigned.get(&machine)?;
                    // Two hands on one consumer have no independent LP
                    // rate. Do not charge that machine twice.
                    if !served.insert(machine)
                        || arm.use_filters == Some(true)
                        || arm.control_behavior.is_some()
                        || b.machine_count == 0
                    {
                        return None;
                    }
                    let (_, need) = b
                        .item_inputs
                        .iter()
                        .find(|(key, _)| *key == port.resource)?;
                    let rate = need / b.machine_count as f64;
                    if !(rate.is_finite() && rate > 0.) {
                        return None;
                    }
                    line.pickups.push(Pickup {
                        at: line.path.len(),
                        rate,
                    });
                    line.rate += rate;
                }
                line.path.push(id);
                match next {
                    [] if line.pickups.last()?.at + 1 == line.path.len() => break,
                    &[target] => {
                        prev = Some(id);
                        id = target;
                    }
                    _ => return None,
                }
            }
            lines.push(line);
        }
        for i in (1..lines.len()).rev() {
            let p = lines[i].parent?;
            lines[p].rate += lines[i].rate;
        }
        let count = assigned
            .values()
            .filter(|b| {
                b.item_inputs
                    .iter()
                    .any(|(k, rate)| k == &port.resource && *rate > 0.)
            })
            .count();
        (served.len() == count
            && (lines.first()?.rate - port.rate).abs() <= 1e-6 * port.rate.max(1.))
        .then_some(lines)
    }
}

/// Bind once even if a blueprint has several unrelated perishable imports.
pub(crate) fn analyze<'a>(
    bp: &'a Blueprint,
    plan: &'a FactoryPlan,
    layout: &crate::LayoutReport,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Result<(Supply<'a>, HashMap<u32, &'a crate::extract::BranchSpec>), String> {
    let net = network(bp, &Geometry::new(plan, options), ports, options)?;
    let mut errors = Vec::new();
    let assigned = machines::bind(bp, plan, layout, ports, &mut errors);
    if let Some(err) = errors.into_iter().next() {
        return Err(err);
    }
    Ok((
        Supply::new(bp, &net.belts, &options.effective_belt_spec(), ports),
        assigned,
    ))
}
