//! Attribute a solved production mix to independent terminal products.
//! The unknowns are fractions of the ORIGINAL solved columns. Oil
//! processing, for example, must account for all three products at once.
//! A logistics-weight attribution is insufficient for material balance.
use super::{
    BranchSpec, BusPlan, balance, recycling, scaled_branch, split_high_throughput_branches,
};
use crate::{FluidPortRegistry, LayoutOptions};
use std::collections::{BTreeMap, BTreeSet};

const EPS: f64 = 1e-8;
const MAX_COLUMNS: usize = 128;
// Subset packing is exponential. For identical templates a rectangular
// grid only needs to test divisors of the number of copies.
pub(crate) const MAX_LINES: usize = 8;
pub(crate) const MAX_COPIES: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Material<'a> {
    Item(&'a str),
    Fluid(&'a str),
}

fn inputs(b: &BranchSpec) -> impl Iterator<Item = (Material<'_>, f64)> {
    b.item_inputs
        .iter()
        .map(|(k, r)| (Material::Item(k), *r))
        .chain(b.fluid_inputs.iter().map(|(k, r)| (Material::Fluid(k), *r)))
}
fn outputs(b: &BranchSpec) -> impl Iterator<Item = (Material<'_>, f64)> {
    b.item_outputs
        .iter()
        .map(|(k, r)| (Material::Item(k), *r))
        .chain(
            b.fluid_outputs
                .iter()
                .map(|(k, r)| (Material::Fluid(k), *r)),
        )
}

/// Solve the small, row-scaled system with one right-hand side per
/// product. Do not guess when multiple recipe mixes fit. An additional
/// conservation check below also covers overdetermined and ill-conditioned
/// cases, including after tiny fractions have been set to zero.
fn solve_shares(mut rows: Vec<Vec<f64>>, n: usize) -> Option<Vec<Vec<f64>>> {
    if rows.len() < n || n == 0 {
        return None;
    }
    for row in &mut rows {
        let scale = row.iter().map(|x| x.abs()).fold(0., f64::max);
        if !scale.is_finite() || scale <= 1e-12 {
            return None;
        }
        for x in row {
            *x /= scale;
        }
    }
    for i in 0..n {
        let pivot =
            (i..rows.len()).max_by(|&a, &b| rows[a][i].abs().total_cmp(&rows[b][i].abs()))?;
        rows.swap(i, pivot);
        let p = rows[i][i];
        if p.abs() < EPS {
            return None;
        }
        for v in &mut rows[i][i..] {
            *v /= p;
        }
        let (above, rest) = rows.split_at_mut(i);
        let (unit, below) = rest.split_first_mut()?;
        for row in above.iter_mut().chain(below) {
            let factor = row[i];
            if factor == 0. {
                continue;
            }
            for (v, u) in row[i..].iter_mut().zip(&unit[i..]) {
                *v -= factor * u;
            }
        }
    }
    let mut shares: Vec<_> = rows
        .into_iter()
        .take(n)
        .map(|mut row| row.split_off(n))
        .collect();
    for row in &mut shares {
        for x in row.iter_mut() {
            if !(-EPS..=1. + EPS).contains(x) {
                return None;
            }
            if x.abs() < 1e-11 {
                *x = 0.;
            }
        }
        let sum = row.iter().sum::<f64>();
        if (sum - 1.).abs() > EPS {
            return None;
        }
        for x in row {
            *x = (*x).max(0.) / sum;
        }
    }
    Some(shares)
}

fn fractions(raw: &[BranchSpec], plan: &BusPlan) -> Option<Vec<Vec<f64>>> {
    let n = raw.len();
    let m = plan.target_outputs.len();
    if !(2..=MAX_LINES).contains(&m) || n > MAX_COLUMNS {
        return None;
    }
    let external: BTreeMap<_, _> = plan
        .external_items
        .iter()
        .map(|(k, r)| (Material::Item(k), *r))
        .chain(
            plan.external_fluids
                .iter()
                .map(|(k, r)| (Material::Fluid(k), *r)),
        )
        .collect();
    let mut rows = BTreeMap::new();
    for (i, b) in raw.iter().enumerate() {
        for (key, r) in outputs(b) {
            if external.contains_key(&key) {
                return None;
            }
            rows.entry(key).or_insert_with(|| vec![0.; n + m])[i] += r;
        }
        for (key, r) in inputs(b) {
            rows.entry(key).or_insert_with(|| vec![0.; n + m])[i] -= r;
        }
    }
    for (key, rate) in external {
        let row = rows.remove(&key)?;
        if (row.iter().sum::<f64>() + rate).abs() > EPS * rate.max(1.) {
            return None;
        }
    }
    for (i, (key, rate)) in plan.target_outputs.iter().enumerate() {
        if !rate.is_finite() || *rate <= EPS || key.starts_with("fluid:") {
            return None;
        }
        let row = rows.get_mut(&Material::Item(key))?;
        // An intermediate with a net export needs a shared terminal.
        if row[..n].iter().any(|&x| x < 0.) {
            return None;
        }
        row[n + i] = *rate;
    }
    let shares = solve_shares(rows.values().cloned().collect(), n)?;
    for row in rows.values() {
        for t in 0..m {
            let net: f64 = shares.iter().zip(row).map(|(s, r)| s[t] * r).sum();
            if !net.is_finite() || (net - row[n + t]).abs() > EPS * row[n + t].max(1.) {
                return None;
            }
        }
    }
    Some(shares)
}

/// Two small product families that together fit on a single lane of
/// every item can also share a line. Prefer the greatest overlap in
/// upstream machinery to avoid rounding up a second set of tiny recipes.
fn groups(raw: &[BranchSpec], shares: &[Vec<f64>], capacity: f64) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = (0..shares[0].len()).map(|i| vec![i]).collect();
    loop {
        let mut best = None;
        for (i, g) in groups.iter().enumerate() {
            for (j, h) in groups.iter().enumerate().skip(i + 1) {
                let mut totals = BTreeMap::<&str, f64>::new();
                let mut common = 0;
                for (b, row) in raw.iter().zip(shares) {
                    let x = g.iter().map(|&t| row[t]).sum::<f64>();
                    let y = h.iter().map(|&t| row[t]).sum::<f64>();
                    if x > EPS && y > EPS {
                        common += 1;
                    }
                    for (name, r) in &b.item_inputs {
                        *totals.entry(name).or_default() += (x + y) * r;
                    }
                }
                if common > 0
                    && totals.values().all(|&r| r <= capacity + EPS)
                    && best.is_none_or(|(score, _, _)| common > score)
                {
                    best = Some((common, i, j));
                }
            }
        }
        let Some((_, i, j)) = best else {
            break;
        };
        let other = groups.remove(j);
        groups[i].extend(other);
        groups[i].sort_unstable();
    }
    groups
}

fn make_line(
    raw: &[BranchSpec],
    plan: &BusPlan,
    shares: impl Iterator<Item = f64>,
    group: &[usize],
    copies: usize,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<BusPlan> {
    let mut branches = Vec::new();
    let mut demand = BTreeMap::new();
    let mut supply = BTreeMap::new();
    for (fraction, b) in shares.zip(raw) {
        let share = fraction / copies as f64;
        if share == 0. {
            continue;
        }
        let count = (b.exact_machines * share - 1e-9).ceil().max(1.) as usize;
        for (k, r) in inputs(b) {
            *demand.entry(k).or_insert(0.) += r * share;
        }
        for (k, r) in outputs(b) {
            *supply.entry(k).or_insert(0.) += r * share;
        }
        branches.push(scaled_branch(b, share, count));
    }
    if branches.is_empty() {
        return None;
    }
    let speed = options.effective_belt_spec().items_per_sec;
    let mut items = Vec::new();
    let mut fluids = Vec::new();
    let mut item_imports = BTreeMap::new();
    let mut fluid_imports = BTreeMap::new();
    for k in supply
        .keys()
        .chain(demand.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        let available = supply.get(&k).copied().unwrap_or(0.);
        let required = demand.get(&k).copied().unwrap_or(0.);
        let (name, inventory, ports) = match k {
            Material::Item(name) => (name, &mut items, &mut item_imports),
            Material::Fluid(name) => (name, &mut fluids, &mut fluid_imports),
        };
        let peak = available.max(required);
        // Do not drop a low-rate input that would have no physical port.
        if peak <= 1e-6 {
            return None;
        }
        inventory.push((name.to_owned(), peak));
        if available == 0. {
            ports.insert(name.to_owned(), required);
        }
    }
    let external: Vec<_> = item_imports.keys().cloned().collect();
    let parts = split_high_throughput_branches(branches, &external, ports, speed, options);
    let targets: Vec<_> = group
        .iter()
        .map(|&i| {
            let (name, rate) = &plan.target_outputs[i];
            (name.clone(), rate / copies as f64)
        })
        .collect();
    let exits = targets.iter().cloned().collect();
    let (order, initial_cost, _) =
        super::optimize_branch_order(&parts, &item_imports, &exits, ports, speed);
    let mut line = BusPlan {
        branches: order
            .into_iter()
            .enumerate()
            .map(|(idx, i)| {
                let mut b = parts[i].clone();
                b.index = idx;
                b
            })
            .collect(),
        bus_items: items,
        bus_fluids: fluids,
        target_outputs: targets,
        external_items: item_imports.into_iter().collect(),
        external_fluids: fluid_imports.into_iter().collect(),
        converted_terrain_mechanics: Vec::new(),
        ..plan.clone()
    };
    line.bus_opt.initial_cost = initial_cost;
    balance::rebuild(
        &mut line,
        ports,
        speed,
        crate::bus_opt::Allocation::Standard,
    );
    Some(line)
}

/// A shared producer on an independent line cannot borrow supply from
/// neighbouring lines during warm-up. Leave some physical headroom for
/// buffered taps. Apply it only after ordering, never to solved rates.
/// When at least three consumers lie before their source, the last tap
/// sees two or more consecutive reverse splits. Boost shared upstream
/// producers together: speeding up just the last step can *increase* the
/// amount sitting idle on the input belt and delay the rest of the line.
pub(crate) fn reserve_shared_capacity(
    parts: &mut [BranchSpec],
    external: &[(String, f64)],
    speed: f64,
) {
    let mut consumers = BTreeMap::<String, usize>::new();
    let mut peak_draw = BTreeMap::<String, f64>::new();
    let mut sources = BTreeMap::<String, usize>::new();
    let mut reserve = BTreeSet::new();
    for b in parts.iter() {
        for (k, _) in &b.item_outputs {
            *sources.entry(k.clone()).or_default() += 1;
            if consumers.get(k).is_some_and(|&n| n >= 3) {
                reserve.insert(k.clone());
            }
        }
        for (k, r) in &b.item_inputs {
            *consumers.entry(k.clone()).or_default() += 1;
            if b.exact_machines > EPS {
                *peak_draw.entry(k.clone()).or_default() +=
                    r * b.machine_count as f64 / b.exact_machines;
            }
        }
    }
    while !reserve.is_empty() {
        let old = reserve.len();
        for b in parts.iter() {
            if b.item_outputs.iter().any(|(k, _)| reserve.contains(k)) {
                reserve.extend(b.item_inputs.iter().map(|(k, _)| k.clone()));
            }
        }
        if old == reserve.len() {
            break;
        }
    }
    for b in parts {
        if b.exact_machines <= 1.
            || !b
                .item_outputs
                .iter()
                .any(|(k, _)| consumers.get(k).is_some_and(|&n| n > 1))
        {
            continue;
        }
        // Empirical warm-up allowances. The joint layout still has to
        // reduce area and stay within the factory-wide machine budget.
        let factor = if b.item_outputs.iter().any(|(k, _)| reserve.contains(k)) {
            1.06
        } else {
            1.04
        };
        b.machine_count = b
            .machine_count
            .max((b.exact_machines * factor - 1e-9).ceil() as usize);
        // Two consecutive splits can exhaust a shared feed while
        // rounding small consumers up to one machine each. When their
        // installed peak reaches twice the steady demand, allow a single
        // extra machine on a direct import, within both lane limits.
        let ([(key, rate)], [(raw, input)]) = (b.item_outputs.as_slice(), b.item_inputs.as_slice())
        else {
            continue;
        };
        let next = (b.exact_machines - EPS).ceil() as usize + 1;
        if b.fluid_inputs.is_empty()
            && b.fluid_outputs.is_empty()
            && sources[key] == 1
            && consumers[key] >= 3
            && peak_draw.get(key).is_some_and(|r| *r >= 2. * rate)
            && external.iter().any(|(k, _)| k == raw)
            && input.max(*rate) * next as f64 / b.exact_machines
                <= crate::belt_lanes::lane_capacity(speed) + EPS
        {
            b.machine_count = b.machine_count.max(next);
        }
    }
}

/// A design is an ordered list of indices into a common pool of
/// factories. Reuse a routed panel across alternatives and when a
/// single layout needs two independent copies of that panel.
pub(crate) struct Partitions {
    pub lines: Vec<BusPlan>,
    pub designs: Vec<Design>,
}

pub(crate) struct Design {
    pub templates: Vec<usize>,
    pub kind: DesignKind,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum DesignKind {
    Products,
    DuplicateProducts,
    EqualShares,
}

impl Partitions {
    pub(crate) fn copies(template: BusPlan, copies: usize) -> Self {
        Self {
            lines: vec![template],
            designs: vec![Design {
                templates: vec![0; copies],
                kind: DesignKind::EqualShares,
            }],
        }
    }
}

fn machine_count(plan: &BusPlan) -> usize {
    plan.branches.iter().map(|b| b.machine_count).sum()
}

fn splittable(
    raw: &[BranchSpec],
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> bool {
    // Independent beaconed lines retain the exact beacon geometry on
    // their original machines. The stacked bank layout reserves one
    // west-side feed aisle for each panel. Keep single-target replication
    // on its existing path: a full belt is a useful output boundary.
    let stacked_panels = options.belt_stack_size > 1 && plan.target_outputs.len() > 1;
    raw.len() <= MAX_COLUMNS
        && !plan.target_outputs.is_empty()
        && plan
            .target_outputs
            .iter()
            .all(|(k, r)| !k.starts_with("fluid:") && r.is_finite() && *r > EPS)
        && plan.overflow_items.is_empty()
        && plan.overflow_fluids.is_empty()
        && plan.terrain_demand_items.is_empty()
        && plan.terrain_demand_fluids.is_empty()
        && plan.cold_start_loops.is_empty()
        && (options.belt_stack_size == 1 || stacked_panels)
        && !raw.iter().any(|b| {
            b.is_direct_drop
                || b.is_spoil_buffer
                || (b.beacon.is_some() && !stacked_panels)
                || !b.catalyst_items.is_empty()
                || b.item_inputs.len() > 4
                || b.item_outputs
                    .iter()
                    .any(|(k, _)| ports.spoil_ticks(k).is_some())
        })
        && recycling::variable_products(raw, ports).is_empty()
}

mod parallel;
pub(crate) use parallel::{equal_shares, whole_transfers};

pub(crate) fn partition(
    raw: &[BranchSpec],
    plan: &BusPlan,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<Partitions> {
    if !splittable(raw, plan, ports, options) {
        return None;
    }
    let shares = fractions(raw, plan)?;
    let groups = groups(
        raw,
        &shares,
        crate::belt_lanes::lane_capacity(options.effective_belt_spec().items_per_sec),
    );
    if groups.len() < 2 {
        return None;
    }
    let build = |g: &[usize], copies| {
        let weights = shares
            .iter()
            .map(|row| g.iter().map(|&i| row[i]).sum::<f64>());
        make_line(raw, plan, weights, g, copies, ports, options)
    };
    let mut lines = groups
        .iter()
        .map(|g| build(g, 1))
        .collect::<Option<Vec<_>>>()?;
    let grouped = (0..groups.len()).collect();
    let count = machine_count;
    let budget = count(plan) * 9 / 8;

    // Sharing small recipes reduces rounding but can force a very
    // wide panel. Try single-product lines too, with the SAME material
    // attribution. Only build the panels that differ.
    let individual = (groups.len() < plan.target_outputs.len())
        .then(|| {
            let mut added = Vec::new();
            let mut ids = Vec::new();
            let mut machines = 0;
            for target in 0..plan.target_outputs.len() {
                if let Some(id) = groups.iter().position(|g| g == &[target]) {
                    ids.push(id);
                    machines += count(&lines[id]);
                } else {
                    let line = build(&[target], 1)?;
                    ids.push(lines.len() + added.len());
                    machines += count(&line);
                    added.push(line);
                }
                if machines > budget {
                    return None;
                }
            }
            lines.extend(added);
            Some(ids)
        })
        .flatten();

    // Recompute from continuous shares. Dividing already rounded
    // equipment would duplicate spare machines and can lose a port.
    // Contention is not monotonic in the copy count. Halving a busy
    // line may still leave a split which disappears with three copies.
    // Only build one template per distinct line, within both budgets.
    let mut designs = vec![Design {
        templates: grouped,
        kind: DesignKind::Products,
    }];
    if let Some(templates) = individual {
        designs.push(Design {
            templates,
            kind: DesignKind::Products,
        });
    }
    if lines[..groups.len()]
        .iter()
        .all(|p| balance::band_pressure(p).split_transfers >= 4)
    {
        for copies in 2..=MAX_LINES / groups.len() {
            let Some(templates) = groups
                .iter()
                .map(|g| build(g, copies))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            if templates.iter().map(count).sum::<usize>() > budget / copies {
                continue;
            }
            let start = lines.len();
            lines.extend(templates);
            let templates = (0..copies).flat_map(|_| start..lines.len()).collect();
            designs.push(Design {
                templates,
                kind: DesignKind::DuplicateProducts,
            });
        }
    }
    Some(Partitions { lines, designs })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Both products use gas. Only the second should crack the residual
    // heavy oil. A solid raw material and a fluid deliberately share a name.
    fn mix() -> BusPlan {
        let mut plan = crate::tests::many_plan(1, 1);
        let mut blank = plan.branches[0].clone();
        blank.item_inputs.clear();
        blank.item_outputs.clear();
        let mut refinery = blank.clone();
        refinery.recipe = "refinery".into();
        refinery.fluid_inputs = vec![("feed".into(), 20.)];
        refinery.fluid_outputs = vec![("gas".into(), 10.), ("heavy".into(), 10.)];
        let mut cracker = blank.clone();
        cracker.recipe = "cracking".into();
        cracker.fluid_inputs = vec![("heavy".into(), 6.)];
        cracker.fluid_outputs = vec![("gas".into(), 6.)];
        let mut a = blank.clone();
        a.recipe = "make-a".into();
        a.fluid_inputs = vec![("gas".into(), 4.), ("heavy".into(), 4.)];
        a.item_inputs = vec![("feed".into(), 24.)];
        a.item_outputs = vec![("a@rare".into(), 1.)];
        let mut b = blank;
        b.recipe = "make-b".into();
        b.fluid_inputs = vec![("gas".into(), 12.)];
        b.item_inputs = vec![("feed".into(), 6.)];
        b.item_outputs = vec![("b".into(), 3.)];
        plan.external_fluids = vec![("feed".into(), 20.)];
        plan.external_items = vec![("feed".into(), 30.)];
        plan.target_outputs = vec![("a@rare".into(), 1.), ("b".into(), 3.)];
        plan.branches = vec![refinery, cracker, a, b];
        plan
    }

    #[test]
    fn shares_preserve_cracking_quality_equipment_and_raw_inputs() {
        let plan = mix();
        let parts = fractions(&plan.branches, &plan).unwrap();
        assert!((parts[0][0] - 0.4).abs() < EPS);
        assert!((parts[0][1] - 0.6).abs() < EPS);
        assert_eq!(parts[1], [0., 1.]);
        assert_eq!(parts[2], [1., 0.]);
        assert_eq!(parts[3], [0., 1.]);
        assert_eq!(groups(&plan.branches, &parts, 15.), [vec![0], vec![1]]);
        assert_eq!(groups(&plan.branches, &parts, 30.), [vec![0, 1]]);
        let ports = FluidPortRegistry::default();
        let lines = partition(&plan.branches, &plan, &ports, &LayoutOptions::default())
            .unwrap()
            .lines;
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].target_outputs, [("a@rare".to_string(), 1.)]);
        assert_eq!(lines[0].external_items, [("feed".to_string(), 24.)]);
        assert!((lines[0].external_fluids[0].1 - 8.).abs() < EPS);
        assert!((lines[1].external_fluids[0].1 - 12.).abs() < EPS);
        for b in &plan.branches {
            let total: f64 = lines
                .iter()
                .flat_map(|l| &l.branches)
                .filter(|x| x.recipe == b.recipe)
                .map(|x| x.exact_machines)
                .sum();
            assert!((total - b.exact_machines).abs() < EPS);
        }
    }

    #[test]
    fn merged_and_individual_designs_reuse_the_same_large_panel() {
        let mut plan = mix();
        let mut split = scaled_branch(&plan.branches[3], 0.5, 10);
        plan.branches[3] = split.clone();
        split.recipe = "make-c".into();
        split.item_outputs[0].0 = "c".into();
        plan.branches.push(split);
        plan.target_outputs[1].1 = 1.5;
        plan.target_outputs.push(("c".into(), 1.5));
        for (i, b) in plan.branches.iter_mut().enumerate() {
            b.index = i;
            b.machine_count = 10;
            b.exact_machines = 10.;
        }
        let pool = partition(
            &plan.branches,
            &plan,
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(pool.lines.len(), 4);
        assert_eq!(pool.designs.len(), 2);
        assert_eq!(pool.designs[0].templates, [0, 1]);
        assert_eq!(pool.designs[1].templates, [0, 2, 3]);
        for selection in &pool.designs {
            let chosen = selection
                .templates
                .iter()
                .map(|&i| &pool.lines[i])
                .collect::<Vec<_>>();
            let output = chosen
                .iter()
                .flat_map(|l| l.target_outputs.clone())
                .collect::<Vec<_>>();
            assert_eq!(output, plan.target_outputs);
            for b in &plan.branches {
                let work = chosen
                    .iter()
                    .flat_map(|l| &l.branches)
                    .filter(|x| x.recipe == b.recipe)
                    .map(|x| x.exact_machines)
                    .sum::<f64>();
                assert!((work - b.exact_machines).abs() < EPS, "{}", b.recipe);
            }
        }
    }

    #[test]
    fn rounding_surge_on_a_unique_import_consumer_preserves_flows_and_lane_capacity() {
        let mut producer = crate::tests::many_plan(1, 7).branches.remove(0);
        producer.exact_machines = 6.5;
        producer.item_inputs = vec![("raw".into(), 4.)];
        producer.item_outputs = vec![("shared".into(), 4.)];
        let mut parts = vec![producer];
        for i in 0..3 {
            let mut user = crate::tests::many_plan(1, 1).branches.remove(0);
            user.exact_machines = 0.4;
            user.item_inputs = vec![("shared".into(), 4. / 3.)];
            user.item_outputs = vec![(format!("out-{i}"), 0.1)];
            parts.push(user);
        }
        let raw = vec![("raw".into(), 4.)];
        let mut tight = parts.clone();
        reserve_shared_capacity(&mut tight, &raw, 9.);
        assert_eq!(parts, tight);
        let mut nested = parts.clone();
        reserve_shared_capacity(&mut nested, &[], 30.);
        assert_eq!(parts, nested);
        let mut enough = parts.clone();
        reserve_shared_capacity(&mut enough, &raw, 30.);
        parts[0].machine_count = 8;
        assert_eq!(parts, enough);
    }

    #[test]
    fn only_shared_feeds_of_a_reverse_chain_receive_the_extra_margin() {
        let branch = |input: &str, output: &str| {
            let mut b = crate::tests::many_plan(1, 19).branches.remove(0);
            b.exact_machines = 18.1;
            b.item_inputs = vec![(input.into(), 1.)];
            b.item_outputs = vec![(output.into(), 1.)];
            b
        };
        let mut trial = vec![
            branch("ore", "plate"),
            branch("plate", "other"),
            branch("wire", "target-a"),
            branch("wire", "target-b"),
            branch("wire", "target-c"),
            branch("plate", "wire"),
        ];
        let mut forward = trial.clone();
        forward.swap(2, 5);
        reserve_shared_capacity(&mut forward, &[], 30.);
        assert!(forward.iter().all(|b| b.machine_count == 19));
        reserve_shared_capacity(&mut trial, &[], 30.);
        assert_eq!(trial[0].machine_count, 20);
        assert_eq!(trial[5].machine_count, 20);
        assert!(trial[1..5].iter().all(|b| b.machine_count == 19));
        assert!(
            trial
                .iter()
                .all(|b| b.exact_machines == 18.1 && b.item_outputs[0].1 == 1.)
        );
    }

    #[test]
    fn refuse_inseparable_or_ambiguous_mixes() {
        let mut plan = mix();
        // The first product needs heavy oil but cannot consume the gas
        // co-product. Negative cracking would be needed to isolate it.
        plan.branches[2].fluid_inputs.remove(0);
        plan.branches[3].fluid_inputs[0].1 += 4.;
        assert!(fractions(&plan.branches, &plan).is_none());
        let mut plan = mix();
        plan.external_fluids[0].1 += 1.;
        assert!(fractions(&plan.branches, &plan).is_none());
        let mut plan = mix();
        plan.branches.push(plan.branches[1].clone());
        assert!(fractions(&plan.branches, &plan).is_none());
        let mut plan = mix();
        plan.target_outputs[0].0 = "a".into();
        assert!(fractions(&plan.branches, &plan).is_none());
        let mut plan = mix();
        plan.target_outputs[0].1 *= 2.;
        assert!(fractions(&plan.branches, &plan).is_none());
        let mut plan = mix();
        plan.terrain_demand_items.push(("feed".into(), 10.));
        assert!(
            partition(
                &plan.branches,
                &plan,
                &Default::default(),
                &Default::default()
            )
            .is_none()
        );
    }

    #[test]
    fn reject_singular_or_unstable_pivots() {
        assert!(solve_shares(vec![vec![1., 2., 1., 0.], vec![2., 4., 0., 1.]], 2).is_none());
        assert!(
            solve_shares(vec![vec![1., 2., 1., 0.], vec![2., 4. + 1e-12, 0., 1.]], 2).is_none()
        );
        assert!(solve_shares(vec![vec![f64::NAN, 0.5, 0.5]], 1).is_none());
        assert!(solve_shares(vec![vec![1., 1.1, -0.1]], 1).is_none());
    }
}
