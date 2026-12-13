//! Compile string-keyed flows once. A resource's cut cost is constant
//! between consecutive changes, so only walk changes and the final cut.
use super::{BTreeMap, BranchSpec, FluidPortRegistry};

#[derive(Clone, Copy)]
struct Resource {
    external: bool,
    initial: f64,
    exit: f64,
    weight: f64,
}

#[derive(Clone, Copy, Default)]
struct Flow {
    net: f64,
    first: Option<usize>,
    next: usize,
    width: f64,
}

impl Flow {
    fn extend(&mut self, end: usize, speed: f64) {
        if end > self.next && self.net.abs() > 1e-6 {
            let lanes = (self.net.abs() / speed).ceil();
            self.width +=
                (end - self.next) as f64 * if self.net > 0.0 { lanes } else { 1.5 * lanes };
            self.first.get_or_insert(self.next);
        }
    }
}

pub(super) struct Objective {
    resources: Vec<Resource>,
    changes: Vec<Vec<(usize, f64)>>,
    flows: Vec<Flow>,
    speed: f64,
}

impl Objective {
    pub(super) fn new(
        branches: &[BranchSpec],
        external: &BTreeMap<String, f64>,
        targets: &BTreeMap<String, f64>,
        ports: &FluidPortRegistry,
        speed: f64,
    ) -> Self {
        let mut ids = BTreeMap::<&str, usize>::new();
        for key in external.keys() {
            ids.insert(key, 0);
        }
        for branch in branches {
            for (key, _) in branch.item_inputs.iter().chain(&branch.item_outputs) {
                ids.insert(key, 0);
            }
        }
        let resources: Vec<_> = ids
            .iter_mut()
            .enumerate()
            .map(|(i, (&item, index))| {
                *index = i;
                Resource {
                    external: external.contains_key(item),
                    initial: external.get(item).copied().unwrap_or(0.),
                    exit: targets.get(item).copied().unwrap_or(0.),
                    weight: ports
                        .spoil_ticks(item)
                        .map(|ticks| (36_000.0 / ticks.max(600) as f64).clamp(0.25, 6.0))
                        .unwrap_or(0.05),
                }
            })
            .collect();
        // Keep additions in the same order, including products consumed
        // by the same recipe, to avoid moving a cut across a belt boundary.
        let changes = branches
            .iter()
            .map(|b| {
                b.item_outputs
                    .iter()
                    .map(|(k, r)| (ids[k.as_str()], *r))
                    .chain(b.item_inputs.iter().map(|(k, r)| (ids[k.as_str()], -*r)))
                    .collect()
            })
            .collect();
        Self {
            flows: vec![Flow::default(); resources.len()],
            resources,
            changes,
            speed,
        }
    }
    pub(super) fn identical(&self, a: usize, b: usize) -> bool {
        self.changes[a] == self.changes[b]
    }

    pub(super) fn cost(&mut self, order: &[usize]) -> f64 {
        for (flow, res) in self.flows.iter_mut().zip(&self.resources) {
            *flow = Flow {
                net: res.initial,
                first: (res.initial > 1e-6).then_some(0),
                ..Flow::default()
            };
        }
        for (pos, &i) in order.iter().enumerate() {
            for &(id, delta) in &self.changes[i] {
                let f = &mut self.flows[id];
                f.extend(pos + 1, self.speed);
                f.first.get_or_insert(pos);
                f.next = pos + 1;
                f.net += delta;
            }
        }
        let m = order.len();
        let mut total = 0.0;
        for (f, res) in self.flows.iter_mut().zip(&self.resources) {
            if f.next == 0 && !res.external {
                continue;
            }
            f.extend(m, self.speed);
            total += f.width;
            let mut last = f.next;
            if f.net.abs() > 1e-6 || res.exit > 1e-6 {
                total += (f.net.abs().max(res.exit) / self.speed).ceil();
                f.first.get_or_insert(m);
                last = m;
            }
            if let Some(first) = f.first {
                total += res.weight * last.saturating_sub(first) as f64;
            }
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Evaluate the exact directional cut-width objective for a branch ordering `order`.
    /// Lower is better: minimizes total bus lanes crossing all cuts, with a mild penalty on
    /// Westbound feedback lanes (`1.5x`) and active span length (`0.05x`).
    fn reference_cost(
        branches: &[BranchSpec],
        order: &[usize],
        external_items: &BTreeMap<String, f64>,
        target_items: &BTreeMap<String, f64>,
        proto_meta: &FluidPortRegistry,
        belt_speed: f64,
    ) -> f64 {
        let m = order.len();
        // Collect all items involved.
        let mut items: Vec<&str> = Vec::new();
        for k in external_items.keys() {
            items.push(k.as_str());
        }
        for &bi in order {
            for (k, _) in &branches[bi].item_inputs {
                items.push(k.as_str());
            }
            for (k, _) in &branches[bi].item_outputs {
                items.push(k.as_str());
            }
        }
        items.sort_unstable();
        items.dedup();

        let mut total_cost = 0.0;
        for item in items {
            let mut net = external_items.get(item).copied().unwrap_or(0.0);
            let mut first_active: Option<usize> = if net > 1e-6 { Some(0) } else { None };
            let mut last_active: Option<usize> = first_active;

            for (pos, &bi) in order.iter().enumerate() {
                let cut = pos;
                if net.abs() > 1e-6 {
                    let lanes = (net.abs() / belt_speed).ceil();
                    total_cost += if net > 0.0 { lanes } else { lanes * 1.5 };
                    first_active.get_or_insert(cut);
                    last_active = Some(cut);
                }
                let b = &branches[bi];
                for (k, r) in &b.item_outputs {
                    if k == item {
                        net += *r;
                        first_active.get_or_insert(pos);
                        last_active = Some(pos + 1);
                    }
                }
                for (k, r) in &b.item_inputs {
                    if k == item {
                        net -= *r;
                        first_active.get_or_insert(pos);
                        last_active = Some(pos + 1);
                    }
                }
            }
            // Final cut `m` (target export).
            let out_dem = target_items.get(item).copied().unwrap_or(0.0);
            if net.abs() > 1e-6 || out_dem > 1e-6 {
                let lanes = (net.abs().max(out_dem) / belt_speed).ceil();
                total_cost += lanes;
                first_active.get_or_insert(m);
                last_active = Some(m);
            }
            if let (Some(a), Some(b)) = (first_active, last_active) {
                let span = b.saturating_sub(a) as f64;
                let base_item = item.split('@').next().unwrap_or(item);
                let spoil_weight = proto_meta
                    .spoil_ticks(base_item)
                    .map(|ticks| (36_000.0 / ticks.max(600) as f64).clamp(0.25, 6.0))
                    .unwrap_or(0.05);
                total_cost += spoil_weight * span;
            }
        }
        total_cost
    }

    #[test]
    fn sparse_objective_matches_independent_cut_scan() {
        let ports = FluidPortRegistry::default();
        let make = |index, inputs: &[(&str, f64)], outputs: &[(&str, f64)]| BranchSpec {
            index,
            recipe: format!("r{index}"),
            recipe_quality: "normal".to_owned(),
            machine: "assembling-machine-3".into(),
            machine_quality: "normal".into(),
            exact_machines: 1.,
            machine_count: 1,
            footprint: (3, 3),
            is_direct_drop: false,
            can_mirror: false,
            is_spoil_buffer: false,
            machine_modules: vec![],
            beacon: None,
            catalyst_items: vec![],
            item_inputs: inputs.iter().map(|&(k, r)| (k.to_string(), r)).collect(),
            item_outputs: outputs.iter().map(|&(k, r)| (k.to_string(), r)).collect(),
            fluid_inputs: vec![],
            fluid_outputs: vec![],
        };
        let branches = [
            make(0, &[("copper", 30.)], &[("wire", 60.)]),
            make(1, &[("wire", 30.), ("ore", 0.03)], &[("green", 10.)]),
            make(2, &[("wire", 30.), ("ore", 0.01)], &[("green", 10.)]),
            make(
                3,
                &[("green", 20.), ("cat", 10.)],
                &[("cat", 10.1), ("red", 1.)],
            ),
            make(4, &[("cat", 0.1)], &[("ore", 0.04)]),
        ];
        let external = BTreeMap::from([("copper".into(), 30.), ("unconsumed".into(), 1.)]);
        let targets = BTreeMap::from([("red".into(), 1.), ("unconsumed".into(), 2.)]);
        let mut scorer = Objective::new(&branches, &external, &targets, &ports, 30.);
        // Enumerate every order, including cycles, self-use, duplicate resources, exact multiples.
        for mut code in 0..120 {
            let mut order = [0, 1, 2, 3, 4];
            for i in 0..order.len() {
                order.swap(i, i + code % (5 - i));
                code /= 5 - i;
            }
            let reference = reference_cost(&branches, &order, &external, &targets, &ports, 30.);
            assert_eq!(scorer.cost(&order), reference, "{order:?}");
        }
    }
}
