//! Identical direct rows have interchangeable sockets. Put two
//! consecutive slices on the same set of lanes, preserving every lane's
//! total. Only belts arriving at or leaving the pair impose a rate cap.
use super::*;

fn eligible(c: &Cell) -> bool {
    if c.sources.len() != 2
        || c.wet
        || c.pins.is_empty()
        || c.pins.iter().any(|p| p.face != North)
        || !c.wires.is_empty()
    {
        return false;
    }
    let [left, right] = &c.a.plan.branches[..] else {
        return false;
    };
    if left.item_outputs.len() != 1
        || right.item_outputs.len() != 1
        || c.pins.iter().any(|p| p.out && p.branch == 0)
    {
        return false;
    }
    let (k, q) = &left.item_outputs[0];
    right
        .item_inputs
        .iter()
        .any(|(item, r)| k == item && (q - r).abs() < EPS)
}
fn equivalent(l: &Cell, r: &Cell, nets: &[Net]) -> bool {
    l.sources == r.sources
        && l.size == r.size
        && l.pins.len() == r.pins.len()
        && l.pins.iter().zip(&r.pins).all(|(a, b)| {
            a.out == b.out
                && a.branch == b.branch
                && (a.rate - b.rate).abs() < EPS
                && nets[a.net].item == nets[b.net].item
        })
}
fn prototype(
    c: &Cell,
    count: usize,
    data: &Extracted,
    parts: &Parts<'_>,
    nets: &[Net],
) -> Option<Cell> {
    let mut pins = c.pins.clone();
    for p in &mut pins {
        p.rate *= count as f64;
        if p.rate > parts.speed * 0.5 + EPS {
            return None;
        }
    }
    let a = &c.a.plan.branches[0];
    let b = &c.a.plan.branches[1];
    // record() numbers rows inside each cell from zero. Use the
    // original LP indices both for the exposure curves and the
    // source records of the rebuilt cell.
    let mut left = scaled_branch(a, count as f64, a.machine_count * count);
    let mut right = scaled_branch(b, count as f64, b.machine_count * count);
    left.index = c.sources[0];
    right.index = c.sources[1];
    let (item, rate) = &left.item_outputs[0];
    let ls = |row: &BranchSpec| {
        let mut v =
            c.a.grid
                .entities
                .iter()
                .filter(|e| e.name == row.machine && e.recipe.as_deref() == Some(&row.recipe))
                .map(|e| crate::verify::top_left(e, row.footprint).1)
                .collect::<Vec<i32>>();
        v.sort();
        v
    };
    let old_a = ls(a);
    let old_b = ls(b);
    if old_a.len() != a.machine_count || old_b.len() != b.machine_count {
        return None;
    }
    let top = old_a[0].min(old_b[0]);
    let bottom = (old_a.last()? + a.footprint.1).max(old_b.last()? + b.footprint.1);
    let height = bottom - top;
    let mut target = area(c) * count as i32 + (c.pins.len() * 8) as i32;
    let mut best = None;
    let edges = overlap::contacts(parts, item, *rate, left.machine_count, right.machine_count)?;
    for gap in 0..=8 {
        let repeat = |v: &[i32]| {
            (0..count)
                .flat_map(|j| v.iter().map(move |&y| y - top + j as i32 * (height + gap)))
                .collect::<Vec<_>>()
        };
        let rows = overlap::Rows {
            left: repeat(&old_a),
            right: repeat(&old_b),
            height: height + (count as i32 - 1) * (height + gap),
        };
        if let Some(cell) = draw::build(parts, data, [&left, &right], &rows, &edges, &pins, nets)
            && area(&cell) < target
        {
            target = area(&cell);
            best = Some(cell);
        }
    }
    best
}
fn compress(
    ids: &[usize],
    g: &mut Graph,
    data: &Extracted,
    parts: &Parts<'_>,
    gone: &mut BTreeSet<usize>,
) -> Option<()> {
    let c = &g.cells[ids[0]];
    // Permute only equal loads to bring identical sockets next to
    // one another. Each net sees exactly the same sum it had before.
    let mut assignment = vec![];
    let mut runs = ids.len() / 2;
    for (k, _) in c.pins.iter().enumerate() {
        let mut channels = BTreeMap::<usize, usize>::new();
        for &i in ids {
            *channels.entry(g.cells[i].pins[k].net).or_default() += 1;
        }
        let mut sorted = Vec::new();
        for (&channel, &n) in &channels {
            sorted.extend(std::iter::repeat_n(channel, n / 2 * 2));
        }
        runs = runs.min(sorted.len() / 2);
        if runs == 0 {
            return None;
        }
        for (&channel, &n) in &channels {
            if n % 2 == 1 {
                sorted.push(channel);
            }
        }
        assignment.push(sorted);
    }
    let big = prototype(c, 2, data, parts, &g.nets)?;
    for (j, &i) in ids.iter().enumerate() {
        if j < 2 * runs {
            if j % 2 == 1 {
                gone.insert(i);
                continue;
            }
            g.cells[i] = big.clone();
        }
        for (p, v) in g.cells[i].pins.iter_mut().zip(&assignment) {
            p.net = v[j];
        }
    }
    Some(())
}
pub(super) fn pairs(g: &mut Graph, data: &Extracted, parts: &Parts<'_>) {
    let mut groups: Vec<Vec<usize>> = vec![];
    for (i, c) in g.cells.iter().enumerate() {
        if !eligible(c) {
            continue;
        }
        if let Some(v) = groups
            .iter_mut()
            .find(|v| equivalent(&g.cells[v[0]], c, &g.nets))
        {
            v.push(i);
        } else {
            groups.push(vec![i]);
        }
    }
    let mut gone = BTreeSet::new();
    for ids in groups.into_iter().filter(|v| v.len() > 1) {
        compress(&ids, g, data, parts, &mut gone);
    }
    if !gone.is_empty() {
        let mut index = 0;
        g.cells.retain(|_| {
            index += 1;
            !gone.contains(&(index - 1))
        });
        g.reindex(&BTreeSet::new());
    }
}
