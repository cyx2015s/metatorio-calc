//! Group flows before allocating tile coordinates. Collapse independent
//! direct-drop cells on a shared collector, then minimize the weighted
//! edges crossing the gaps between consecutive groups.
use super::*;
use metatorio_runtime::cluster::SplitCostConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Strategy {
    Network(network::Mode),
    Distributed(local::Mode),
    MinCut,
    Stable,
    Local,
}

pub(super) fn strategies(wet: bool) -> impl Iterator<Item = (Strategy, i32)> {
    [
        Strategy::Network(network::Mode::Deferred),
        Strategy::Network(network::Mode::Separate),
        Strategy::Network(network::Mode::Adjacent),
        Strategy::Distributed(local::Mode::Mixed),
        Strategy::Distributed(local::Mode::Opposed),
        Strategy::MinCut,
        Strategy::Stable,
        Strategy::Local,
    ]
    .into_iter()
    .flat_map(move |s| (2..=if wet { 5 } else { 2 }).map(move |pad| (s, pad)))
}

pub(super) fn eligible(plan: &FactoryPlan) -> bool {
    plan.branches.iter().any(|b| b.item_outputs.len() >= 2) && plan.branches.len() > 1
}

fn secondary(b: &Block, links: &Links) -> bool {
    let b = &b.branch;
    b.is_direct_drop
        && b.item_inputs.len() == 1
        && b.machine_count == 1
        && !b.item_outputs.is_empty()
        && b.fluid_inputs.is_empty()
        && b.fluid_outputs.is_empty()
        && links.index(&b.item_inputs[0].0, 0).imports == 0.
}

fn overlap_rate(a: &[(String, f64)], b: &[(String, f64)]) -> f64 {
    a.iter()
        .flat_map(|(key, r)| {
            b.iter()
                .filter(move |p| &p.0 == key)
                .map(move |p| r.min(p.1))
        })
        .sum()
}

fn affinity(a: &BranchSpec, b: &BranchSpec, speed: f64) -> f64 {
    let cost = SplitCostConfig::default();
    let mut value = 0.;
    for (from, to, capacity) in [
        (&a.item_outputs, &b.item_inputs, speed),
        (&a.fluid_outputs, &b.fluid_inputs, 100.),
    ] {
        for (key, prod) in from {
            for (_, used) in to.iter().filter(|p| &p.0 == key) {
                value += cost.inter_zone_type_cost
                    + cost.inter_zone_flow_cost * prod.min(*used) / capacity;
            }
        }
    }
    value
}

// Avoid merging endpoints of any path, including dependencies through
// other recipes. Such a merge would introduce a cycle in the quotient.
fn pair_drops(blocks: &mut Vec<Block>, links: &Links, speed: f64) {
    if blocks.len() > super::super::MAX_STEPS || !blocks.iter().any(|b| secondary(b, links)) {
        return;
    }
    let n = blocks.len();
    let mut reachable = vec![0u128; n];
    for i in (0..n).rev() {
        for j in i + 1..n {
            if affinity(&blocks[i].branch, &blocks[j].branch, speed) > 0. {
                reachable[i] |= 1u128 << j | reachable[j];
            }
        }
    }
    let mut pairs = vec![];
    for (i, a) in blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| secondary(b, links))
    {
        let x = &a.branch;
        for (j, b) in blocks
            .iter()
            .enumerate()
            .skip(i + 1)
            .filter(|(_, b)| secondary(b, links))
        {
            let y = &b.branch;
            if reachable[i] & (1u128 << j) != 0
                || x.machine != y.machine
                || x.footprint != y.footprint
                || x.item_inputs[0].0 == y.item_inputs[0].0
            {
                continue;
            }
            let load = x
                .item_outputs
                .iter()
                .chain(&y.item_outputs)
                .map(|p| p.1)
                .sum::<f64>();
            // A mixed discharge cannot drain if an unconsumed
            // ingredient backs up. Give closed products their own lane.
            if load > speed * 0.49
                || x.item_outputs
                    .iter()
                    .chain(&y.item_outputs)
                    .any(|p| links.index(&p.0, 0).exports.is_none())
            {
                continue;
            }
            let common = blocks
                .iter()
                .map(|p| {
                    let p = &p.branch;
                    overlap_rate(&x.item_outputs, &p.item_inputs)
                        .min(overlap_rate(&y.item_outputs, &p.item_inputs))
                        + overlap_rate(&p.item_outputs, &x.item_inputs)
                            .min(overlap_rate(&p.item_outputs, &y.item_inputs))
                })
                .sum::<f64>();
            let value = common + overlap_rate(&x.item_outputs, &y.item_outputs);
            if value > EPS {
                pairs.push((value, i, j));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut matched = 0u128;
    let mut removed = BTreeSet::new();
    for (_, i, j) in pairs {
        let pair = (1u128 << i) | (1u128 << j);
        if matched & pair != 0 || !contract(&mut reachable, i, j) {
            continue;
        }
        matched |= pair;
        removed.insert(j);
        let b = blocks[j].branch.clone();
        let a = &mut blocks[i];
        a.rows = vec![a.branch.clone(), b.clone()];
        a.branch.machine_count += 1;
        a.branch.item_inputs.extend(b.item_inputs);
        for (k, v) in b.item_outputs {
            if let Some((_, r)) = a.branch.item_outputs.iter_mut().find(|p| p.0 == k) {
                *r += v
            } else {
                a.branch.item_outputs.push((k, v))
            }
        }
    }
    for i in removed.into_iter().rev() {
        blocks.remove(i);
    }
}

// Legality must be checked after every contraction. For example
// A->B, C->D permits either A+D or B+C, but not both.
fn contract(reachable: &mut [u128], a: usize, b: usize) -> bool {
    let pair = (1u128 << a) | (1u128 << b);
    let descendants = reachable[a] | reachable[b];
    if descendants & pair != 0 {
        return false;
    }
    for (i, paths) in reachable.iter_mut().enumerate() {
        if i == a || i == b || *paths & pair != 0 {
            *paths |= descendants | pair;
        }
    }
    true
}

// Treat the parallel primary sorters as a fixed source. Enumerate ideals
// of the remaining DAG, minimizing the integral of active cross-group
// flows over the estimated width of the next group.
pub(super) fn arrange(
    blocks: Vec<Block>,
    links: &Links,
    speed: f64,
    weighted: bool,
) -> Result<Vec<Block>> {
    let first = blocks
        .iter()
        .take_while(|b| {
            b.branch.is_direct_drop && links.index(&b.branch.item_inputs[0].0, b.inlet).imports > 0.
        })
        .count();
    let n = blocks.len() - first;
    if n < 2 {
        return Ok(blocks);
    }
    if n > 16 {
        return Err("超出聚类排序预算".into());
    }
    let mut needs = vec![0usize; n];
    let mut delta = vec![0.; n];
    let mut widths = vec![0.; n];
    for (i, t) in blocks[first..].iter().enumerate() {
        let b = &t.branch;
        widths[i] = b.footprint.0 as f64
            + b.item_inputs.len() as f64
            + if b.is_direct_drop { 5. } else { 3. };
        for (j, p) in blocks.iter().enumerate() {
            if i + first == j {
                continue;
            }
            let flow = affinity(&p.branch, b, speed);
            if flow == 0. {
                continue;
            }
            if j >= first {
                needs[i] |= 1 << (j - first);
                delta[j - first] += flow;
                delta[i] -= flow;
            } else {
                delta[i] -= flow / first as f64;
            }
        }
    }
    let order = topological_order(&needs, &delta, &widths, weighted)?;
    let mut pool = blocks.into_iter().map(Some).collect::<Vec<_>>();
    Ok((0..first)
        .chain(order.into_iter().map(|i| first + i))
        .map(|i| pool[i].take().unwrap())
        .collect())
}

// Delta records outgoing minus incoming weight. For an ideal (a set
// closed under prerequisites) the negative sum of the remaining deltas
// equals the active cut, including flows from the fixed primary sorters.
fn topological_order(
    needs: &[usize],
    delta: &[f64],
    widths: &[f64],
    weighted: bool,
) -> Result<Vec<usize>> {
    let n = needs.len();
    // The stable order already solves the index objective whenever
    // no merge has brought a downstream consumer ahead of its input.
    if !weighted && needs.iter().enumerate().all(|(i, deps)| *deps < (1 << i)) {
        return Ok((0..n).collect());
    }
    let mut best = vec![(f64::INFINITY, 0); 1 << n];
    best[0] = (0., 0);
    for mask in 0..best.len() - 1 {
        if !best[mask].0.is_finite() {
            continue;
        }
        let cut = delta
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) == 0)
            .map(|(_, v)| -v)
            .sum::<f64>();
        for i in 0..n {
            let bit = 1 << i;
            if mask & bit != 0 || needs[i] & !mask != 0 {
                continue;
            }
            let score = best[mask].0
                + if weighted {
                    (cut + delta[i] / 2.) * widths[i]
                } else {
                    i as f64 * (n - mask.count_ones() as usize) as f64
                };
            if score < best[mask | bit].0 {
                best[mask | bit] = (score, i);
            }
        }
    }
    let mut mask = best.len() - 1;
    if !best[mask].0.is_finite() {
        return Err("工序合并产生循环".into());
    }
    let mut order = vec![];
    while mask != 0 {
        let i = best[mask].1;
        order.push(i);
        mask ^= 1 << i;
    }
    order.reverse();
    Ok(order)
}

pub(super) fn group(
    mut blocks: Vec<Block>,
    links: &Links,
    parts: &Parts<'_>,
    style: Strategy,
) -> Result<Vec<Block>> {
    let speed = parts.speed / f64::from(parts.options.belt_stack_size.max(1));
    pair_drops(&mut blocks, links, speed);
    let mut blocks = arrange(blocks, links, parts.speed, style == Strategy::MinCut)?;
    if style == Strategy::Local {
        // Place consumers of private direct-drop products against the
        // group of sorters, before unrelated wet processes.
        let mut end = 0;
        for i in 0..blocks.len() {
            if blocks[i].branch.is_direct_drop {
                end = i + 1;
            }
        }
        let mut i = end;
        while i < blocks.len() {
            let b = &blocks[i].branch;
            if b.item_inputs.iter().any(|(k, _)| {
                links.index(k, 0).exports.is_none()
                    && blocks[..end].iter().any(|p| {
                        p.branch.is_direct_drop && p.branch.item_outputs.iter().any(|o| o.0 == *k)
                    })
            }) && blocks[end..i].iter().all(|p| {
                // A tap before another consumer gets half the lane
                // until that consumer backs up. Do not move a dominant
                // user ahead of the smaller tap and the overflow.
                affinity(&p.branch, b, parts.speed) == 0.
                    && !b.item_inputs.iter().any(|(k, draw)| {
                        let edge = links.index(k, 0);
                        edge.exports.is_some_and(|spill| *draw > spill + EPS)
                            && p.branch
                                .item_inputs
                                .iter()
                                .any(|(key, r)| key == k && draw > r)
                    })
            }) {
                blocks[end..=i].rotate_right(1);
                end += 1;
            }
            i += 1;
        }
    }
    Ok(blocks)
}

pub(super) fn pack(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    blocks: &[Block],
    start: i32,
    top: i32,
    pad: i32,
    style: Strategy,
) -> Result<(i32, i32)> {
    let spec = parts.options.effective_belt_spec();
    let mut frontier = start;
    let mut height = 0;
    let mut wall = start;
    for block in blocks {
        let b = &block.branch;
        let adjacent = b.item_inputs.iter().find_map(|(k, _)| {
            let e = links.index(k, block.inlet);
            e.join.and(e.from)
        });
        let root = adjacent.is_some()
            || b.item_outputs
                .iter()
                .any(|p| links.index(&p.0, 0).join.is_some())
            || block.local.is_some()
            || b.is_direct_drop && links.index(&b.item_inputs[0].0, block.inlet).imports > 0.;
        let wet = !b.fluid_inputs.is_empty() || !b.fluid_outputs.is_empty();
        let clearance = if !b.fluid_outputs.is_empty() {
            pad
        } else if wet {
            (pad / 2).max(1)
        } else {
            0
        };
        let mut slots = vec![];
        let bh = b.footprint.1 * b.machine_count as i32;
        let left = if b.item_inputs.is_empty() {
            0
        } else {
            (b.item_inputs.len().min(3) + 1) as i32
        };
        let sw = left
            + b.footprint.0
            + if b.is_direct_drop {
                5
            } else if b.item_outputs.is_empty() {
                0
            } else {
                3
            };
        if !root {
            let mut minx = wall.max(frontier - 28);
            let mut miny = 2;
            for (k, _) in &b.item_inputs {
                let e = links.index(k, block.inlet);
                minx = minx.max(e.from.unwrap_or_default() + 1);
                miny = miny.max(e.y + 2);
            }
            for (k, _) in &b.item_outputs {
                let e = links.index(k, 0);
                if let Some(from) = e.from {
                    minx = minx.max(from - left - b.footprint.0 + 1)
                }
                miny = miny.max(e.y + 3);
            }
            // Leave space in the strip for local pipelines. Dry cells
            // can also occupy gaps in the sorted output field itself.
            if wet || !b.is_direct_drop && !(style == Strategy::Local && b.machine_count == 1) {
                miny = miny.max(top);
            }
            let cap = height.max(top + bh);
            if !b.fluid_outputs.is_empty() && b.machine_count > 1 || wet && b.item_inputs.len() > 1
            {
                minx = frontier;
            }
            for x in minx..=frontier {
                let mut y = miny;
                for col in (x - clearance)..(x + left + b.footprint.0 + clearance) {
                    for row in (miny..height).rev() {
                        if !a.grid.belt_tile_is_free(col, row) {
                            y = y.max(row + 1 + clearance);
                            break;
                        }
                    }
                }
                if y + bh <= cap + 1 && (x < frontier || y < top) {
                    let score = (x + sw + clearance).max(frontier) * cap
                        + (y + bh).max(cap) * frontier
                        + y
                        + x;
                    slots.push((score, x, y));
                }
            }
            slots.sort_unstable();
        }
        // Test the skyline slots on the physical grid. A legal machine
        // placement must leave every unfinished edge a path to the
        // frontier, including spill lanes without planned throughput.
        let mut placed = None;
        for (_, x, y) in slots.into_iter().take(12) {
            let mut draft = links.clone();
            let mark = a.grid.placement_mark();
            let count = a.machines.len();
            let branches = a.plan.branches.len();
            let r = place(a, &mut draft, parts, block, x, y, false, 0);
            let usable = r.as_ref().is_ok_and(|(e, _)| {
                draft.edges.values().all(|edge| {
                    edge.from.is_none_or(|x| {
                        run(&mut a.grid, &spec, (x, edge.y), frontier.max(*e) + 1, East).is_ok()
                    })
                })
            });
            a.grid.undo_placement(mark);
            a.machines.truncate(count);
            a.plan.branches.truncate(branches);
            a.report.branch_layouts.truncate(branches);
            if let Ok((end, _)) = r {
                if usable && end <= frontier + sw {
                    placed = Some((x, y));
                    break;
                }
            }
        }
        let (x, y) = placed.unwrap_or((adjacent.unwrap_or(frontier), top));
        let (end, bottom) = place(
            a,
            links,
            parts,
            block,
            x,
            y,
            root && b.machine_count <= 4,
            0,
        )
        .map_err(|e| format!("{}: {e}", b.recipe))?;
        height = height.max(bottom + 1);
        frontier = frontier.max(end + clearance + if !wet { 1 } else { 0 });
        if root || wet && b.machine_count > 1 {
            wall = frontier;
        }
    }
    Ok((frontier, height))
}

#[cfg(test)]
mod tests {
    use super::{Block, BranchSpec, Links, contract, pair_drops, topological_order};

    #[test]
    fn disjoint_pairs_can_share_drops_up_to_the_belt_limit() {
        // Include the top bit, and a plan split beyond the mask. The
        // latter must retain the independent blocks without pairing.
        for n in [4, 5, 6, 128, 129] {
            let mut links = Links::default();
            links.allocate("dust", 0, 0.);
            links.get("dust", 0).exports = Some(n as f64);
            let blocks: Vec<_> = (0..n)
                .map(|index| {
                    let input = format!("ore-{index}");
                    links.allocate(&input, 0, 0.);
                    Block {
                        local: None,
                        perimeter: false,
                        rows: vec![],
                        inlet: 0,
                        channels: Default::default(),
                        branch: BranchSpec {
                            index,
                            recipe: format!("sift-{index}"),
                            machine: "sifter".into(),
                            recipe_quality: "normal".into(),
                            machine_quality: "normal".into(),
                            exact_machines: 1.,
                            machine_count: 1,
                            footprint: (2, 3),
                            is_direct_drop: true,
                            can_mirror: false,
                            is_spoil_buffer: false,
                            furnace_modes: vec![],
                            machine_modules: vec![],
                            beacon: None,
                            item_inputs: vec![(input, 1.)],
                            item_outputs: vec![("dust".into(), 1.)],
                            catalyst_items: vec![],
                            fluid_inputs: vec![],
                            fluid_outputs: vec![],
                        },
                    }
                })
                .collect();
            for speed in [4., 15.] {
                let mut grouped = blocks.clone();
                pair_drops(&mut grouped, &links, speed);
                let pairs = if speed == 4. || n > 128 { 0 } else { n / 2 };
                assert_eq!(grouped.len(), n - pairs);
                assert_eq!(grouped.iter().filter(|g| g.rows.len() == 2).count(), pairs);
                assert_eq!(
                    grouped
                        .iter()
                        .map(|g| g.branch.machine_count)
                        .sum::<usize>(),
                    n
                );
            }
        }
    }

    #[test]
    fn merging_independent_pairs_checks_the_quotient_not_just_the_original_graph() {
        let mut deps = [2, 0, 8, 0, 0, 0];
        assert!(contract(&mut deps, 0, 3));
        assert!(!contract(&mut deps, 1, 2));
        assert!(contract(&mut deps, 4, 5));
    }

    #[test]
    fn keep_the_busiest_of_two_equal_width_consumers_close() {
        let order = |delta: &[f64], weighted| {
            topological_order(&[0, 1, 1], delta, &[1.; 3], weighted).unwrap()
        };
        assert_eq!(order(&[11., -1., -10.], false), [0, 1, 2]);
        assert_eq!(order(&[11., -1., -10.], true), [0, 2, 1]);
        assert_eq!(order(&[11., -10., -1.], true), [0, 1, 2]);
    }

    #[test]
    fn a_merged_group_must_wait_for_both_sources() {
        for weighted in [false, true] {
            let order =
                topological_order(&[0b110, 0, 0], &[-5., 3., 2.], &[1.; 3], weighted).unwrap();
            assert_eq!(order[2], 0);
            assert!(topological_order(&[2, 1], &[0.; 2], &[1.; 2], weighted).is_err());
        }
    }
}
