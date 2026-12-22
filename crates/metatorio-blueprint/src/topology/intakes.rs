//! Find a countable stretch of belt ahead of all the hands of a bank.
//! Reconstruct it from physical contacts, including buried spans. Two
//! neighbouring copies of a process can have identical filters and signals.
use super::*;
use crate::{BeltSpec, LayoutReport};
use std::collections::BTreeSet;

type Stems = BTreeMap<usize, Vec<u32>>;

pub(crate) fn find(
    bp: &Blueprint,
    plan: &FactoryPlan,
    layout: &LayoutReport,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Stems {
    let Ok(net) = network(bp, &Geometry::new(plan, options), ports, options) else {
        return Stems::new();
    };
    let mut errors = vec![];
    let assigned = machines::bind(bp, plan, layout, ports, &mut errors);
    if !errors.is_empty() {
        return Stems::new();
    }
    trace(
        bp,
        layout,
        &net.belts,
        &assigned,
        &options.effective_belt_spec(),
    )
}

struct Lines<'a> {
    spec: &'a BeltSpec,
    by_id: HashMap<u32, &'a BlueprintEntity>,
    imports: HashMap<Tile, &'a str>,
    prev: HashMap<u32, Vec<u32>>,
    next: HashMap<u32, Vec<u32>>,
}

impl Lines<'_> {
    fn import(&self, id: u32) -> Option<&str> {
        let e = self.by_id.get(&id)?;
        let p = &e.position;
        self.imports
            .get(&(p.x.floor() as i32, p.y.floor() as i32))
            .copied()
    }

    fn single_parent(&self, id: u32) -> Option<u32> {
        let &[parent] = self.prev.get(&id)?.as_slice() else {
            return None;
        };
        Some(parent)
    }

    // Follow both inputs of upstream splitters. A local producer, another
    // item, a loop or an unaccounted inlet invalidates the measurement.
    fn imported(&self, start: u32, item: &str) -> bool {
        let mut seen = HashSet::new();
        let mut todo = vec![start];
        while let Some(id) = todo.pop() {
            if !seen.insert(id) || !self.by_id.get(&id).is_some_and(|e| belt(e, self.spec)) {
                return false;
            }
            if let Some(key) = self.import(id) {
                if item != key {
                    return false;
                }
            } else if let Some(inputs) = self.prev.get(&id) {
                todo.extend(inputs);
            } else {
                return false;
            }
        }
        true
    }

    /// Go back from any pickup to the last split (or the boundary).
    /// Then walk the entire line forward. Before the first pickup every
    /// surface tile is a possible reader. After it even a single foreign
    /// arm or side load makes the whole line unsuitable.
    fn stem(&self, item: &str, hands: &BTreeSet<u32>) -> Option<Vec<u32>> {
        let mut id = self.single_parent(*hands.first()?)?;
        let mut visited = HashSet::new();
        while self.import(id).is_none() {
            if !visited.insert(id) {
                return None;
            }
            let prev = self.single_parent(id)?;
            if self.by_id.get(&prev)?.name == self.spec.splitter_name {
                break;
            }
            id = prev;
        }
        if !self.imported(id, item) {
            return None;
        }
        visited.clear();
        let mut candidates = vec![];
        let mut pickups = BTreeSet::new();
        loop {
            let e = self.by_id.get(&id)?;
            if !visited.insert(id) || !belt(e, self.spec) || e.name == self.spec.splitter_name {
                return None;
            }
            let mut tail = None;
            for &to in self.next.get(&id).into_iter().flatten() {
                if hands.contains(&to) {
                    pickups.insert(to);
                } else if tail.replace(to).is_some()
                    || self.single_parent(to) != Some(id)
                    || self.import(to).is_some()
                {
                    return None;
                }
            }
            if pickups.is_empty() && e.name == self.spec.belt_name {
                candidates.push(id);
            }
            let Some(next) = tail else {
                break;
            };
            id = next;
        }
        candidates.reverse();
        (pickups == *hands && !candidates.is_empty()).then_some(candidates)
    }
}

fn trace(
    bp: &Blueprint,
    layout: &LayoutReport,
    belts: &Graph,
    machines: &machines::Machines<'_>,
    spec: &BeltSpec,
) -> Stems {
    let mut lines = Lines {
        spec,
        by_id: bp.entities.iter().map(|e| (e.entity_number, e)).collect(),
        imports: layout
            .item_ports
            .iter()
            .filter(|p| !p.output)
            .map(|p| (p.tile(), p.resource.as_str()))
            .collect(),
        prev: HashMap::new(),
        next: HashMap::new(),
    };
    let mut required = BTreeMap::<_, BTreeSet<u32>>::new();
    for &(from, to) in &belts.edges {
        lines.next.entry(from.0).or_default().push(to.0);
        lines.prev.entry(to.0).or_default().push(from.0);
        if let Some(b) = machines.get(&to.0)
            && let [(item, _)] = b.item_inputs.as_slice()
        {
            required
                .entry((b.index, item.as_str()))
                .or_default()
                .insert(from.0);
        }
    }
    required
        .into_iter()
        .filter_map(|((branch, item), hands)| Some((branch, lines.stem(item, &hands)?)))
        .collect()
}

pub(super) fn verify(
    bp: &Blueprint,
    layout: &LayoutReport,
    belts: &Graph,
    machines: &machines::Machines<'_>,
    spec: &BeltSpec,
    errors: &mut Vec<String>,
) {
    let mut meters = HashMap::new();
    for q in &layout.bank_quotas {
        if !q.counter.supplies.is_empty()
            && let Some(&id) = q.counter.gates.values().next()
        {
            if meters.insert(id, q.branch).is_some() {
                errors.push(format!("重复使用供料计量设备 #{id}"));
            }
        }
    }
    if meters.is_empty() {
        return;
    }
    let mut stems = None;
    for e in &bp.entities {
        if e.name == spec.belt_name
            && let Some(&branch) = meters.get(&e.entity_number)
        {
            let lines = stems.get_or_insert_with(|| trace(bp, layout, belts, machines, spec));
            if lines
                .get(&branch)
                .is_none_or(|v| !v.contains(&e.entity_number))
            {
                errors.push(format!(
                    "供料计量带 #{} 不能独立覆盖第 {} 组机器",
                    e.entity_number,
                    branch + 1
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_pickups_must_lie_downstream_of_an_exclusive_reader() {
        let spec = LayoutOptions::default().effective_belt_spec();
        let mut entities = (1..=10)
            .map(|id| BlueprintEntity::new(id, &spec.belt_name, f64::from(id), 0.))
            .collect::<Vec<_>>();
        entities[1].name = spec.splitter_name.clone();
        for (i, kind) in [(3, "input"), (4, "output")] {
            entities[i].name = spec.underground_name.clone();
            entities[i].io_type = Some(kind.into());
        }
        for i in [7, 8] {
            entities[i].name = "test-arm".into();
        }
        let mut lines = Lines {
            spec: &spec,
            by_id: entities.iter().map(|e| (e.entity_number, e)).collect(),
            imports: HashMap::from([((1, 0), "ore")]),
            prev: HashMap::new(),
            next: HashMap::new(),
        };
        // Pickup #8 is on the final tile. Pickup #9 uses a tunnel mouth.
        for (from, to) in [
            (1, 2),
            (2, 3),
            (3, 4),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 8),
            (5, 9),
        ] {
            lines.next.entry(from).or_default().push(to);
            lines.prev.entry(to).or_default().push(from);
        }
        let both = BTreeSet::from([8, 9]);
        assert_eq!(lines.stem("ore", &both), Some(vec![3]));
        assert_eq!(lines.stem("ore@scarce", &both), None);
        assert_eq!(lines.stem("ore", &BTreeSet::from([8])), None);
        assert_eq!(lines.stem("ore", &BTreeSet::from([9])), None);
        lines.prev.insert(6, vec![5, 10]);
        assert_eq!(lines.stem("ore", &both), None);
        lines.prev.insert(6, vec![5]);
        lines.prev.insert(2, vec![1, 10]);
        assert_eq!(lines.stem("ore", &both), None);
        lines.imports.insert((10, 0), "rock");
        assert_eq!(lines.stem("ore", &both), None);
        lines.imports.insert((10, 0), "ore");
        assert_eq!(lines.stem("ore", &both), Some(vec![3]));
        lines.prev.insert(2, vec![1, 7]);
        assert_eq!(lines.stem("ore", &both), None);
        // A single boundary belt without a splitter is also countable.
        lines.prev.remove(&3);
        lines.imports.insert((3, 0), "ore");
        assert_eq!(lines.stem("ore", &both), Some(vec![3]));
    }
}
