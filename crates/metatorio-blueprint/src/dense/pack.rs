//! Stack production rows. A boundary is solved jointly for its two neighbours:
//! either may use both short and long arms, including on a common belt.
//! Nothing is reserved for poles or for a hypothetical main bus.
use super::demand::{Demand, Node};
use crate::{FluidPortRegistry, LayoutOptions, schema::Direction};

mod interleave;

const EPS: f64 = 1e-8;

#[derive(Clone, Copy)]
pub(super) struct Port<'a> {
    pub item: &'a str,
    pub rate: f64,
    pub output: bool,
    // Output rate deposited by the row above this belt.
    pub upper: f64,
    // Farthest pickup from the inlet or farthest drop from the outlet.
    pub tip: i32,
}

#[derive(Clone)]
pub(super) struct Row<'a> {
    pub node: &'a Node,
    pub share: f64,
    pub x: Vec<i32>,
    pub y: i32,
}

pub(super) struct Arm<'a> {
    // A direct transfer has no belt. Other arms follow their production
    // row when a neighbouring row sharing the belt moves horizontally.
    pub tap: Option<usize>,
    pub name: &'a str,
    pub hand_limit: Option<u32>,
    pub pickup: Direction,
    pub x: i32,
    pub y: i32,
}

#[derive(Default)]
pub(super) struct Design<'a> {
    pub rows: Vec<Row<'a>>,
    pub blocks: Vec<std::ops::Range<usize>>,
    pub belts: Vec<(Port<'a>, i32)>,
    pub internal: Vec<(i32, i32, i32)>,
    pub arms: Vec<Arm<'a>>,
    pub width: i32,
    pub height: i32,
}

pub(super) struct Parts<'a> {
    pub options: &'a LayoutOptions,
    pub ports: &'a FluidPortRegistry,
    pub speed: f64,
}

impl<'a> Parts<'a> {
    pub(super) fn hand_limit(&self, name: &str, output: bool, n: i32, rate: f64) -> Option<u32> {
        // A stack inserter waits for a full hand. On slow outputs unload
        // one belt stack at a time if that still meets the arm budget.
        let stack = self.options.belt_stack_size;
        (output
            && stack > 1
            && self
                .ports
                .arm_rate_with_limit(name, self.options.tech_bonuses, Some(stack))
                * f64::from(n)
                + EPS
                >= rate)
            .then_some(stack)
    }

    /// Charge both materials against the time available on one hand.
    /// A small stack limit on one item need not penalise the other.
    pub(super) fn can_share(&self, name: &str, loads: [(&str, f64); 2], duty: f64) -> bool {
        self.ports.inserter_reach(name) == Some(1) && self.shared_duty_fits(name, loads, duty)
    }

    pub(super) fn shared_duty_fits(&self, name: &str, loads: [(&str, f64); 2], duty: f64) -> bool {
        let mut time = 0.;
        for (item, rate) in loads {
            let capacity = self.ports.stacked_arm_rate(
                name,
                self.options.tech_bonuses,
                self.ports.hand_limit_for_item(item, None),
                self.options.belt_stack_size,
                self.speed,
            );
            if capacity <= 0. {
                return false;
            }
            time += rate / capacity;
        }
        time <= duty + EPS
    }

    pub(super) fn direct_hands(&self, reach: i32, item: &str, rate: f64) -> Option<(&'a str, i32)> {
        let o = self.options;
        let name = if reach == 2 {
            &o.long_inserter_name
        } else {
            &o.inserter_name
        };
        if self.ports.inserter_reach(name) != Some(reach) {
            return None;
        }
        let limit = self.ports.hand_limit_for_item(item, None);
        let cap = self.ports.direct_arm_rate(name, o.tech_bonuses, limit);
        (cap > 0.).then(|| {
            (
                name.as_str(),
                ((rate - EPS) / (0.94 * cap)).ceil().max(1.) as i32,
            )
        })
    }

    pub(super) fn hands(
        &self,
        reach: i32,
        unload: bool,
        item: &str,
        rate: f64,
    ) -> Option<(&'a str, i32)> {
        let o = self.options;
        let name = if reach == 2 {
            &o.long_inserter_name
        } else if unload {
            o.output_inserter_name.as_ref().unwrap_or(&o.inserter_name)
        } else {
            &o.inserter_name
        };
        if self.ports.inserter_reach(name) != Some(reach)
            || (unload && self.ports.arm_stack_limit(name) < o.belt_stack_size)
        {
            return None;
        }
        let limit = self.ports.hand_limit_for_item(item, None);
        let cap = self.ports.arm_rate_with_limit(name, o.tech_bonuses, limit);
        (cap > 0.).then(|| (name.as_str(), ((rate - EPS) / cap).ceil().max(1.) as i32))
    }
}

/// Machines using the same set of hands along one face. Disjoint
/// groups may draw different amounts of each material from a shared tap.
struct Contacts {
    footprint: (i32, i32),
    x: Vec<i32>,
    per_machine: [f64; 2],
}

struct Face<'a> {
    groups: Vec<Contacts>,
    ports: Vec<Port<'a>>,
}
impl<'a> Face<'a> {
    fn uniform(row: Row<'a>, source: &[Port<'a>]) -> Self {
        let mut per_machine = [0.; 2];
        let ports = source
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let rate = p.rate * row.share;
                per_machine[i] = rate / row.x.len() as f64;
                Port { rate, ..*p }
            })
            .collect();
        Self {
            groups: vec![Contacts {
                footprint: row.node.footprint,
                x: row.x,
                per_machine,
            }],
            ports,
        }
    }
}

struct Seam<'a> {
    belts: Vec<Port<'a>>,
    arms: Vec<Arm<'a>>,
    height: i32,
}

// A hand one tile outside the machine can pick up either from the first
// belt or across it. A long hand must then reach inside the machine.
fn load<'a>(
    face: &Face<'a>,
    above: bool,
    order: bool,
    parts: &Parts<'a>,
    offset: i32,
    y: i32,
    hands: &mut Vec<Arm<'a>>,
    belts: &mut [Port<'a>],
) -> Option<()> {
    for group in &face.groups {
        let (w, h) = group.footprint;
        let mut used = 0;
        let mut saturated = None;
        for i in 0..face.ports.len() {
            let index = if order { face.ports.len() - 1 - i } else { i };
            let port = face.ports[index];
            let rate = group.per_machine[index];
            if rate <= 0. {
                continue;
            }
            let reach = i as i32 + 1;
            if reach > h {
                return None;
            }
            let (name, n) = parts.hands(reach, port.output, port.item, rate)?;
            let hand_limit = parts.hand_limit(name, port.output, n, rate);
            if n > w - used {
                return None;
            }
            let pickup = if above == port.output {
                Direction::North
            } else {
                Direction::South
            };
            let j = if above { i } else { belts.len() - 1 - i };
            let tap = &mut belts[j];
            if port.output && rate * group.x.len() as f64 * 2. + EPS >= parts.speed {
                saturated = Some((name, hand_limit, pickup, j));
            }
            for &x in &group.x {
                for k in used..used + n {
                    let x = x + (k + offset) % w;
                    tap.tip = if tap.output {
                        tap.tip.min(x)
                    } else {
                        tap.tip.max(x)
                    };
                    hands.push(Arm {
                        tap: Some(j),
                        name,
                        hand_limit,
                        pickup,
                        x,
                        y,
                    });
                }
            }
            used += n;
        }
        // At a saturated belt side, the last machine must fill the gaps
        // between upstream batches. Use a spare drop site if one exists.
        if used < w
            && let Some((name, hand_limit, pickup, j)) = saturated
        {
            let x = *group.x.iter().max()? + (used + offset) % w;
            belts[j].tip = belts[j].tip.min(x);
            hands.push(Arm {
                tap: Some(j),
                name,
                hand_limit,
                pickup,
                x,
                y,
            });
        }
    }
    Some(())
}

fn seam<'a>(
    above: Option<&Face<'a>>,
    below: Option<&Face<'a>>,
    parts: &Parts<'a>,
    offset: i32,
) -> Option<Seam<'a>> {
    let a = above.map_or(&[][..], |f| f.ports.as_slice());
    let b = below.map_or(&[][..], |f| f.ports.as_slice());
    let mut best: Option<Seam> = None;
    for rev_a in [false, true].into_iter().take(a.len().max(1)) {
        for rev_b in [false, true].into_iter().take(b.len().max(1)) {
            for shared in (0..=a.len().min(b.len())).rev() {
                let mut belts = a.to_vec();
                for port in &mut belts {
                    port.upper = port.rate;
                }
                if rev_a {
                    belts.reverse();
                }
                let mut other = b.to_vec();
                if !rev_b {
                    other.reverse();
                }
                let start = a.len() - shared;
                if (0..shared).any(|i| {
                    let (p, q) = (belts[start + i], other[i]);
                    p.item != q.item || p.output != q.output || p.rate + q.rate > parts.speed + EPS
                }) {
                    continue;
                }
                for i in 0..shared {
                    belts[start + i].rate += other[i].rate;
                }
                belts.extend_from_slice(&other[shared..]);
                let height =
                    belts.len() as i32 + i32::from(!a.is_empty()) + i32::from(!b.is_empty());
                let mut arms = vec![];
                if let Some(face) = above
                    && load(face, true, rev_a, parts, offset, 0, &mut arms, &mut belts).is_none()
                {
                    continue;
                }
                if let Some(face) = below
                    && load(
                        face,
                        false,
                        rev_b,
                        parts,
                        offset,
                        height - 1,
                        &mut arms,
                        &mut belts,
                    )
                    .is_none()
                {
                    continue;
                }
                if best
                    .as_ref()
                    .is_none_or(|s| (height, arms.len()) < (s.height, s.arms.len()))
                {
                    best = Some(Seam {
                        belts,
                        arms,
                        height,
                    });
                }
                break;
            }
        }
    }
    best
}

impl<'a> Design<'a> {
    fn join(
        &mut self,
        a: Option<&Face<'a>>,
        b: Option<&Face<'a>>,
        parts: &Parts<'a>,
        offset: i32,
    ) -> Option<()> {
        let s = seam(a, b, parts, offset)?;
        let first = self.height + i32::from(a.is_some_and(|f| !f.ports.is_empty()));
        let start = self.belts.len();
        self.belts.extend(
            s.belts
                .into_iter()
                .enumerate()
                .map(|(i, p)| (p, first + i as i32)),
        );
        for mut hand in s.arms {
            hand.tap = hand.tap.map(|i| start + i);
            hand.y += self.height;
            self.arms.push(hand);
        }
        self.height += s.height;
        Some(())
    }
}

// The monotone assignment intersects cumulative production and consumption
// intervals. A 3:2 ratio needs four transfers, not six all-to-all links.
// Record how many physical arm sites each pair needs *before* placement.
pub(super) fn allocation(
    item: &str,
    m: usize,
    n: usize,
    rate: f64,
    parts: &Parts<'_>,
) -> Option<Vec<(usize, usize, i32)>> {
    let mut edges = vec![];
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        let end = ((i + 1) * n).min((j + 1) * m);
        let units = end - (i * n).max(j * m);
        let (_, count) = parts.hands(1, false, item, rate * units as f64 / (m * n) as f64)?;
        edges.push((i, j, count));
        if end == (i + 1) * n {
            i += 1
        }
        if end == (j + 1) * m {
            j += 1
        }
    }
    Some(edges)
}

fn contacts(rows: &[Row<'_>], parts: &Parts<'_>) -> Option<Vec<(usize, usize, usize, i32)>> {
    let mut edges = vec![];
    for (stage, pair) in rows.windows(2).enumerate() {
        let (from, to) = (&pair[0], &pair[1]);
        let rate = from.node.outputs[0].1 * from.share;
        for (i, j, count) in allocation(
            &from.node.outputs[0].0,
            from.x.len(),
            to.x.len(),
            rate,
            parts,
        )? {
            edges.push((stage, i, j, count));
        }
    }
    Some(edges)
}

struct Chain<'a> {
    units: usize,
    nodes: &'a [Node],
    first: Vec<Port<'a>>,
    last: Vec<Port<'a>>,
}

fn chains<'a>(d: &'a Demand, nodes: &'a [Node]) -> Vec<Chain<'a>> {
    let head = &nodes[0];
    let tail = nodes.last().unwrap();
    if !d.outputs.iter().any(|(item, _)| *item == tail.outputs[0].0) {
        return vec![];
    }
    let mut first = vec![];
    let mut last = vec![];
    for (i, node) in nodes.iter().enumerate() {
        let mut linked = i == 0;
        for (item, rate) in &node.inputs {
            if i > 0 && nodes[i - 1].outputs[0].0 == *item {
                if (nodes[i - 1].outputs[0].1 - rate).abs() > EPS * rate {
                    return vec![];
                }
                linked = true;
                continue;
            }
            if !d.inputs.iter().any(|(k, _)| k == item) {
                return vec![];
            }
            let port = Port {
                item,
                rate: *rate,
                output: false,
                tip: 0,
                upper: 0.,
            };
            if i == 0 {
                first.push(port)
            } else if i + 1 == nodes.len() {
                last.push(port)
            } else {
                return vec![];
            }
        }
        if !linked {
            return vec![];
        }
    }
    last.push(Port {
        item: &tail.outputs[0].0,
        rate: tail.outputs[0].1,
        output: true,
        tip: i32::MAX,
        upper: 0.,
    });
    if nodes.len() > 1 {
        return if first.len() <= 2 && last.len() <= 2 {
            // Try each distinct stage as the unit of replication. The
            // resulting rounding changes which row ends fit on one belt.
            nodes
                .iter()
                .map(|n| n.machine_count)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .map(|units| Chain {
                    units,
                    nodes,
                    first: first.clone(),
                    last: last.clone(),
                })
                .collect()
        } else {
            vec![]
        };
    }
    // On a single stage any terminal can move to the opposite side.
    // Fix the output on the last face to remove reflection symmetry.
    if head.inputs.len() > 3 {
        return vec![];
    }
    let mut result = vec![];
    for bits in 0..1usize << first.len() {
        let (a, mut b): (Vec<_>, Vec<_>) = first
            .iter()
            .copied()
            .enumerate()
            .partition(|(i, _)| bits & (1 << i) != 0);
        if a.len() > 2 || b.len() > 1 {
            continue;
        }
        b.push((0, last[0]));
        result.push(Chain {
            units: head.machine_count,
            nodes,
            first: a.into_iter().map(|(_, p)| p).collect(),
            last: b.into_iter().map(|(_, p)| p).collect(),
        });
    }
    result
}

#[derive(Clone, Copy)]
struct Pattern {
    copies: usize,
    flip_first: bool,
    alternate: bool,
    offset: i32,
}

fn append<'a>(
    design: &mut Design<'a>,
    mut prev: Option<Face<'a>>,
    chain: &Chain<'a>,
    parts: &Parts<'a>,
    pattern: Pattern,
) -> Option<Face<'a>> {
    let Pattern {
        copies,
        flip_first,
        alternate,
        offset,
    } = pattern;
    let total = chain.units;
    for k in 0..copies {
        let reverse = flip_first ^ (alternate && k % 2 == 1);
        let size = total / copies + usize::from(k < total % copies);
        let share = size as f64 / total as f64;
        let mut rows = vec![];
        for node in chain.nodes {
            let count = ((node.exact_machines * share - 1e-9).ceil() as usize).max(1);

            rows.push(Row {
                node,
                share,
                x: vec![0; count],
                y: 0,
            });
        }
        let edges = contacts(&rows, parts)?;
        let span = super::contact::place(&mut rows, &edges)?;
        design.width = design.width.max(span);
        if offset == 2 {
            // Right-align the same feasible contact pattern. Mirroring the
            // whole stage preserves all pair overlaps and opens other pole sites.
            for row in &mut rows {
                for x in &mut row.x {
                    *x = span - row.node.footprint.0 - *x;
                }
            }
        }
        let mut first = Face::uniform(rows[0].clone(), &chain.first);
        let mut last = Face::uniform(rows.last()?.clone(), &chain.last);
        if reverse {
            std::mem::swap(&mut first, &mut last);
        }
        design.join(prev.as_ref(), Some(&first), parts, offset)?;
        for j in 0..rows.len() {
            let i = if reverse { rows.len() - 1 - j } else { j };
            let row = &mut rows[i];
            if j > 0 {
                design.height += 1
            }
            row.y = design.height;
            design.height += row.node.footprint.1;
        }
        for (stage, i, j, count) in edges {
            let (a, b) = (&rows[stage], &rows[stage + 1]);
            let left = a.x[i].max(b.x[j]);
            let right = (a.x[i] + a.node.footprint.0).min(b.x[j] + b.node.footprint.0);
            for k in 0..count {
                design.arms.push(Arm {
                    tap: None,
                    name: &parts.options.inserter_name,
                    hand_limit: None,
                    x: left + (k + offset) % (right - left),
                    y: a.y.max(b.y) - 1,
                    pickup: if reverse {
                        Direction::South
                    } else {
                        Direction::North
                    },
                });
            }
        }
        if offset == 2 {
            for row in &mut rows {
                row.x.reverse();
            }
        }
        design
            .blocks
            .push(design.rows.len()..design.rows.len() + rows.len());
        design.rows.extend(rows);
        prev = Some(last);
    }

    prev
}

impl Chain<'_> {
    fn minimum_copies(&self, parts: &Parts<'_>) -> Option<usize> {
        let count = self.units;
        // A face with a single output can touch one side. The seam
        // combines opposite faces, with independent capacities per side.
        let load = self
            .first
            .iter()
            .chain(&self.last)
            .map(|p| p.rate * if p.output { 2. } else { 1. } / parts.speed)
            .fold(0., f64::max);
        let width = ((count as f64 / load + 1e-9).floor() as usize).min(count);
        (width > 0).then(|| count.div_ceil(width))
    }
}

fn arrange<'a>(chain: &Chain<'a>, parts: &Parts<'a>, pattern: Pattern) -> Option<Design<'a>> {
    let mut design = Design::default();
    let last = append(&mut design, None, chain, parts, pattern)?;
    design.join(Some(&last), None, parts, pattern.offset)?;
    Some(design)
}

// Independent products may share an input and a power grid. At each trial
// width choose the shortest stack of rows. The only state that influences
// the next join is the last face, so keep one best prefix per final face.
// Rerender the winning sequence to place arms at different spare sites.
fn independent<'a>(
    d: &'a Demand,
    parts: &Parts<'a>,
    two_faces: bool,
    visit: &mut impl FnMut(Design<'a>),
) {
    if d.nodes.iter().any(|n| {
        n.inputs
            .iter()
            .any(|(key, _)| d.nodes.iter().any(|p| p.outputs[0].0 == *key))
    }) {
        return;
    }
    let groups: Vec<_> = d
        .nodes
        .iter()
        .map(|n| {
            let mut choices = chains(d, std::slice::from_ref(n));
            if two_faces {
                choices.retain(|c| !c.first.is_empty());
            }
            choices
        })
        .collect();
    if groups.iter().any(Vec::is_empty) {
        return;
    }
    let mut widths = std::collections::BTreeSet::new();
    for group in &groups {
        let n = &group[0].nodes[0];
        let Some(min) = group[0].minimum_copies(parts) else {
            return;
        };
        for rows in min..=n.machine_count.min(min + 8) {
            widths.insert(n.machine_count.div_ceil(rows) * n.footprint.0 as usize);
        }
    }
    struct Prefix<'a> {
        score: (i32, usize),
        last: Option<Face<'a>>,
        path: Vec<(usize, Pattern)>,
    }
    for width in widths {
        let mut states = vec![Prefix {
            score: (0, 0),
            last: None,
            path: vec![],
        }];
        for group in &groups {
            let n = &group[0].nodes[0];
            let limit = width / n.footprint.0 as usize;
            if limit == 0 {
                states.clear();
                break;
            }
            let copies = n
                .machine_count
                .div_ceil(limit)
                .max(group[0].minimum_copies(parts).unwrap());
            let mut next = vec![];
            for (i, c) in group.iter().enumerate() {
                for flip_first in [false, true] {
                    let pattern = Pattern {
                        copies,
                        flip_first,
                        alternate: true,
                        offset: 0,
                    };
                    let mut block = Design::default();
                    let Some(last) = append(&mut block, None, c, parts, pattern) else {
                        continue;
                    };
                    let ports = if flip_first { &c.last } else { &c.first };
                    let row = block.rows[0].clone();
                    let first = Face::uniform(row, ports);
                    let Some(initial) = seam(None, Some(&first), parts, 0) else {
                        continue;
                    };
                    let best = states
                        .iter()
                        .filter_map(|state| {
                            let s = seam(state.last.as_ref(), Some(&first), parts, 0)?;
                            Some((
                                (
                                    state.score.0 + block.height - initial.height + s.height,
                                    state.score.1 + block.arms.len() - initial.arms.len()
                                        + s.arms.len(),
                                ),
                                &state.path,
                            ))
                        })
                        .min_by_key(|(score, _)| *score);
                    if let Some((score, path)) = best {
                        let mut path = path.clone();
                        path.push((i, pattern));
                        next.push(Prefix {
                            score,
                            last: Some(last),
                            path,
                        });
                    }
                }
            }
            states = next;
            if states.is_empty() {
                break;
            }
        }
        let best = states
            .iter()
            .filter_map(|state| {
                let end = seam(state.last.as_ref(), None, parts, 0)?;
                Some((
                    (state.score.0 + end.height, state.score.1 + end.arms.len()),
                    &state.path,
                ))
            })
            .min_by_key(|(score, _)| *score);
        if let Some((_, path)) = best {
            for offset in 0..3 {
                let mut design = Design::default();
                let last =
                    path.iter()
                        .zip(&groups)
                        .try_fold(None, |prev, (&(index, pattern), group)| {
                            append(
                                &mut design,
                                prev,
                                &group[index],
                                parts,
                                Pattern { offset, ..pattern },
                            )
                            .map(Some)
                        });
                if let Some(Some(face)) = last
                    && design.join(Some(&face), None, parts, offset).is_some()
                {
                    visit(design);
                }
            }
        }
    }
}

pub(super) fn search<'a>(d: &'a Demand, parts: &Parts<'a>, mut visit: impl FnMut(Design<'a>)) {
    super::serial::search(d, parts, &mut visit);
    if d.outputs.len() > 1 {
        independent(d, parts, false, &mut visit);
        // A fully occupied arm face can leave no site for a pole. Also
        // solve with loading and unloading distributed across both faces.
        independent(d, parts, true, &mut visit);
        return;
    }
    interleave::search(d, parts, &mut visit);
    for chain in chains(d, &d.nodes) {
        let total = chain.units;
        let Some(min) = chain.minimum_copies(parts) else {
            continue;
        };
        // Include exact factors outside the local neighbourhood: a large
        // replication may need many more rows to avoid rounding every stage.
        for copies in (min..=total)
            .filter(|&k| k <= min + 12 || d.nodes.iter().all(|n| n.machine_count.is_multiple_of(k)))
        {
            for (flip_first, alternate) in [(false, true), (true, true), (false, false)] {
                if copies == 1 && (flip_first || !alternate) {
                    continue;
                }
                for offset in 0..3 {
                    if let Some(design) = arrange(
                        &chain,
                        parts,
                        Pattern {
                            copies,
                            flip_first,
                            alternate,
                            offset,
                        },
                    ) {
                        visit(design);
                    }
                }
            }
        }
    }
}

/// The solver may only need a fraction of a machine, yet its belt or
/// inserters may need several independent loading faces. Split a single
/// operation into equal shares. Each row rounds its installed count up
/// while the sum of the original work and every material flow stays fixed.
pub(super) fn overflow<'a>(
    d: &'a Demand,
    parts: &Parts<'a>,
    bound: &std::cell::Cell<i64>,
    mut visit: impl FnMut(Design<'a>),
) {
    let [node] = d.nodes.as_slice() else { return };
    if node.inputs.len() > 3 || node.machine_count >= super::MAX_FLOOR_MACHINES {
        return;
    }
    let w = node.footprint.0.max(1) as usize;
    let mut first = node.machine_count + 1;
    for (output, items) in [(false, &node.inputs), (true, &node.outputs)] {
        let side = parts.speed * if output { 0.5 } else { 1. };
        for (key, rate) in items {
            first = first.max(crate::boundary::minimum(*rate, side));
            if let Some((_, hands)) = parts.hands(1, output, key, *rate) {
                first = first.max((hands as usize).div_ceil(w));
            }
        }
    }
    for mut chain in chains(d, &d.nodes) {
        for copies in first..=first.saturating_add(8).min(super::MAX_FLOOR_MACHINES) {
            if i64::from(node.footprint.0) * i64::from(node.footprint.1) * copies as i64
                >= bound.get()
            {
                break;
            }
            chain.units = copies;
            for (flip_first, alternate) in [(false, true), (true, true), (false, false)] {
                for offset in 0..3 {
                    if let Some(shape) = arrange(
                        &chain,
                        parts,
                        Pattern {
                            copies,
                            flip_first,
                            alternate,
                            offset,
                        },
                    ) {
                        visit(shape);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::demand::tests::DATA;

    #[test]
    fn one_item_per_stack_needs_more_arms_even_with_capacity_research() {
        let mut options = LayoutOptions::default();
        options.tech_bonuses.inserter_stack_size_bonus = 2;
        let parts = Parts {
            options: &options,
            ports: &DATA.1,
            speed: 45.,
        };
        let arms = |item| parts.hands(1, false, item, 5.).unwrap().1;
        assert_eq!(arms("iron-plate"), 1);
        assert!(arms("light-armor@rare") >= 2);
        assert_eq!(
            parts.ports.hand_limit_for_item("light-armor", Some(12)),
            Some(1)
        );
        assert_eq!(
            parts.ports.hand_limit_for_item("iron-plate", Some(2)),
            Some(2)
        );
        assert!(allocation("light-armor", 1, 1, 5., &parts).unwrap()[0].2 >= 2);
    }
}
