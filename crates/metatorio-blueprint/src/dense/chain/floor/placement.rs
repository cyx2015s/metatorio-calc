//! A pair of permutations describes a tiling. Relative order in the
//! second permutation chooses which axis separates each pair. Longest
//! paths in the first order give the smallest legal coordinates. Search
//! over orders, not absolute positions or a preselected number of rows.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Random(u64);
impl Random {
    pub(super) fn new(seed: u32) -> Self {
        Self(0x61b53cae9f07d2d3 ^ u64::from(seed))
    }
    pub(super) fn index(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
    pub(super) fn shuffle<T>(&mut self, seq: &mut [T]) {
        for i in (1..seq.len()).rev() {
            seq.swap(i, self.index(i + 1));
        }
    }
}

struct Sequence {
    order: Vec<usize>,
    rank: Vec<usize>,
    gaps: Vec<i32>,
    margin: [i32; 4],
    elbow: bool,
}
impl Sequence {
    fn decode(&self, problem: &Problem<'_>, layout: &mut Floor) -> i32 {
        let [left, mut top, mut right, bottom] = self.margin;
        if problem.stream.is_some() {
            top = top.max(2);
            if self.elbow {
                right = right.max(2);
            }
        }
        let mut w = 0;
        let mut h = 0;
        let rects = &mut layout.rects;
        for (i, &v) in self.order.iter().enumerate() {
            let (a, b) = problem.units[v].footprint;
            let mut x = left;
            let mut y = top;
            for &u in &self.order[..i] {
                let r = rects[u];
                let gap = self.gaps[v * self.order.len() + u];
                if self.rank[u] < self.rank[v] {
                    x = x.max(r.p.0 + r.w + gap);
                } else {
                    y = y.max(r.p.1 + r.h + gap);
                }
            }
            rects[v] = Rect {
                p: Point(x, y),
                w: a,
                h: b,
            };
            w = w.max(x + a + right);
            h = h.max(y + b + bottom);
        }
        if let Some(stream) = &problem.stream {
            let width = stream.width();
            let bank = if self.elbow {
                width - 2 * ((h - 1) / 2) + 2
            } else {
                width
            };
            w = w.max(bank.max(4));
        }
        layout.w = w;
        layout.h = h;
        let mut cost = w * h * 3 + (w + h) * 6;
        for net in &problem.nets {
            let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
            if net.supply > EPS {
                x0 = 0;
            }
            let mut exit = w + h;
            for pin in net.pins() {
                let Point(x, y) = rects[pin.machine].center();
                exit = exit.min((w - 1 - x).min(y.min(h - 1 - y)));
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
            cost += (x1 - x0 + y1 - y0) * 6;
            if net.export > EPS {
                cost += exit * 7;
            }
            if net.handoffs()
                && !net
                    .sources
                    .iter()
                    .any(|p| problem.units[p.machine].is_direct_drop)
            {
                for source in &net.sources {
                    for sink in &net.sinks {
                        let a = rects[source.machine];
                        let b = rects[sink.machine];
                        let x = (b.p.0 - a.p.0 - a.w).max(a.p.0 - b.p.0 - b.w);
                        let y = (b.p.1 - a.p.1 - a.h).max(a.p.1 - b.p.1 - b.h);
                        if x.min(y) < 0 && (1..=3).contains(&x.max(y)) {
                            cost -= if x.max(y) == 1 { 38 } else { 17 };
                        }
                    }
                }
            }
        }
        cost
    }
}

pub(super) fn sample(problem: &Problem<'_>, rng: &mut Random, trial: usize, expand: bool) -> Floor {
    let n = problem.units.len();
    let mut order: Vec<_> = (0..n).collect();
    let mut rank = order.clone();
    rng.shuffle(&mut order);
    rng.shuffle(&mut rank);
    let space = if expand {
        4 + rng.index(4) as i32
    } else {
        match trial % 6 {
            0 => 2,
            1 => 1,
            2 | 3 => 3,
            4 => 4,
            _ => 5,
        }
    };
    let mut gaps = vec![space; n * n];
    for v in 0..n {
        for u in 0..v {
            let gap = if problem.units[u].index == problem.units[v].index
                && rng.index(3) != 0
                && trial % 6 < 3
            {
                0
            } else if space < 4 && rng.index(3) == 0 {
                rng.index(4) as i32
            } else {
                space
            };
            gaps[u * n + v] = gap;
            gaps[v * n + u] = gap;
        }
    }
    for net in problem.nets.iter().filter(|net| net.handoffs()) {
        for a in &net.sources {
            for b in &net.sinks {
                let gap = if net.sources.len() + net.sinks.len() > 3 && space >= 3 {
                    space
                } else if rng.index(4) > 0 {
                    1
                } else {
                    3
                };
                gaps[a.machine * n + b.machine] = gap;
                gaps[b.machine * n + a.machine] = gap;
            }
        }
    }
    let mut margin = [2; 4];
    if expand {
        margin = [3 + rng.index(4) as i32; 4];
    } else if trial % 6 == 5 {
        margin = [3; 4];
    } else if trial % 3 > 0 {
        for m in &mut margin {
            *m = rng.index(3) as i32;
        }
        margin[0] = margin[0].max(1);
    }
    if problem.stream.is_some() {
        for v in 0..n {
            if !problem.units[v].is_direct_drop {
                continue;
            }
            for u in 0..v {
                if problem.units[u].is_direct_drop {
                    let gap = if rng.index(5) == 0 {
                        1
                    } else if expand {
                        space
                    } else {
                        space.clamp(2, 4)
                    };
                    gaps[v * n + u] = gap;
                    gaps[u * n + v] = gap;
                }
            }
        }
    }
    let mut seq = Sequence {
        order,
        rank,
        gaps,
        margin,
        elbow: trial % 5 < 3,
    };
    let mut shape = Floor {
        w: 0,
        h: 0,
        rects: vec![Rect::default(); n],
        towers: vec![],
    };
    let mut cost = seq.decode(problem, &mut shape);
    if n == 1 {
        return shape;
    }
    let mut best = shape.clone();
    let mut low = cost;
    let steps = n * 16;
    for t in 0..steps {
        let a = rng.index(n);
        let b = (a + 1 + rng.index(n - 1)) % n;
        let kind = rng.index(3);
        let swap = |seq: &mut Sequence| {
            if kind != 0 {
                seq.rank.swap(seq.order[a], seq.order[b]);
            }
            if kind != 1 {
                seq.order.swap(a, b);
            }
        };
        swap(&mut seq);
        let next = seq.decode(problem, &mut shape);
        if next < low {
            best.clone_from(&shape);
            low = next;
        }
        // Threshold acceptance cools to a greedy exchange pass. Integer
        // arithmetic keeps the same proposals on every worker/platform.
        if next <= cost + ((steps - t) * rng.index(90) / steps) as i32 {
            cost = next;
        } else {
            swap(&mut seq);
        }
    }
    best
}

/// Squeeze a gap between two groups of machines, or trim a boundary.
/// The cut may cross any number of logistical connections. They will
/// all be re-routed, so no previous tunnel, pole or feed row pins it.
pub(super) fn cuts(f: &Floor) -> Vec<Floor> {
    let mut candidates = Vec::new();
    for vertical in [true, false] {
        let end = if vertical { f.h } else { f.w };
        let span = |r: &Rect| {
            if vertical {
                (r.p.1, r.p.1 + r.h)
            } else {
                (r.p.0, r.p.0 + r.w)
            }
        };
        let mut covered: Vec<_> = f
            .rects
            .iter()
            .chain(f.towers.iter().map(|(_, r)| r))
            .map(span)
            .collect();
        covered.sort_unstable();
        let mut start = 0;
        for (u, v) in covered.into_iter().chain([(end, end)]) {
            if u > start {
                let gap = u - start;
                for delta in 1..=gap {
                    let mut g = f.clone();
                    if vertical {
                        g.h -= delta;
                    } else {
                        g.w -= delta;
                    }
                    for r in g
                        .rects
                        .iter_mut()
                        .chain(g.towers.iter_mut().map(|(_, r)| r))
                    {
                        if span(r).0 >= u {
                            if vertical {
                                r.p.1 -= delta;
                            } else {
                                r.p.0 -= delta;
                            }
                        }
                    }
                    candidates.push(g);
                }
            }
            start = start.max(v);
        }
    }
    candidates.sort_by_key(|g| (g.area(), g.w + g.h));
    candidates
}

/// Nets already reflect the physical belt cuts. Two copies of the same
/// recipe can therefore belong to different groups.
pub(super) fn contact_masks(problem: &Problem<'_>) -> Vec<ContactMask> {
    let n = problem.units.len();
    let mut masks = vec![ContactMask::default(); n];
    for (i, net) in problem.nets.iter().enumerate() {
        for p in net.pins() {
            masks[p.machine].insert(i);
        }
    }
    masks
}

/// Preserve the regular contact faces inside a repeated operation but
/// move short runs as independent rectangles. A machine straddling a
/// cut may also bridge its two neighbours physically, even though they
/// use different belts. The detailed router still chooses every contact.
pub(super) fn grouped(
    problem: &Problem<'_>,
    rng: &mut Random,
    trial: usize,
    expand: bool,
    bridge: bool,
) -> Floor {
    let n = problem.units.len();
    let masks = contact_masks(problem);
    let mut links = ContactMask::default();
    if bridge {
        for (i, net) in problem.nets.iter().enumerate() {
            if net.sources.iter().any(|p| p.shared) && !net.sinks.is_empty() {
                links.insert(i);
            }
        }
    }
    let body = problem
        .units
        .iter()
        .map(|b| b.footprint.0 * b.footprint.1)
        .sum::<i32>();
    let length = (f64::from(body).sqrt() * [1.25, 1.7, 2.4, 3.2][rng.index(4)]) as usize;
    let mut runs = vec![];
    let mut first = 0;
    while first < n {
        let unit = &problem.units[first];
        let size = unit.footprint;
        let mut end = first + 1;
        while end < n
            && problem.units[end].index == unit.index
            && (masks[first] == masks[end]
                || !masks[end - 1]
                    .intersect(masks[end])
                    .intersect(links)
                    .is_empty())
        {
            end += 1;
        }
        let vertical = match trial % 5 {
            0 | 1 => true,
            2 => false,
            _ => rng.index(2) == 1,
        };
        let step = if vertical { size.1 } else { size.0 };
        let count = end - first;
        // A fifth contact or two belts behind a fluid port need
        // another exposed face at the end of a pair.
        let contacts = unit.item_inputs.len() + unit.item_outputs.len();
        let max = if contacts > 4 || !unit.fluid_inputs.is_empty() && contacts >= 3 {
            2
        } else {
            (length / step as usize).clamp(2, 32)
        };
        let max = if bridge
            && !masks[first].intersect(links).is_empty()
            && masks[first] != masks[end - 1]
        {
            max.min([2, 3, 4, 8][trial / 4 % 4])
        } else {
            max
        };
        let groups = count.div_ceil(max);
        for i in 0..groups {
            let a = first + i * count / groups;
            let b = first + (i + 1) * count / groups;
            let len = (b - a) as i32;
            let w = if vertical { size.0 } else { len * size.0 };
            let h = if vertical { len * size.1 } else { size.1 };
            runs.push((a, b, vertical, w, h));
        }
        first = end;
    }
    match trial % 4 {
        0 => runs.sort_by_key(|&(_, _, _, w, h)| std::cmp::Reverse(w * h)),
        1 => {}
        _ => rng.shuffle(&mut runs),
    }
    let margin = if expand { 6 } else { 3 + rng.index(3) as i32 };
    let gap = if expand {
        8 + rng.index(3) as i32
    } else {
        5 + rng.index(4) as i32
    };
    let total = runs
        .iter()
        .map(|&(_, _, _, w, h)| (w + gap) * (h + gap))
        .sum::<i32>();
    let widest = runs.iter().map(|r| r.3 + gap).max().unwrap();
    let target =
        widest.max((f64::from(total).sqrt() * [0.66, 0.8, 1., 1.25, 1.6][rng.index(5)]) as i32);
    // Give output-heavy factories a long edge. Each service column
    // can then reach the boundary without crossing all the other banks.
    let target = if problem.nets.len() > 128 && trial % 3 != 2 {
        let ports = problem
            .nets
            .iter()
            .filter(|net| net.supply > EPS || net.export > EPS)
            .count() as i32;
        target.max(ports * [1, 2, 1, 3][trial % 4])
    } else {
        target
    };
    let mut skyline = vec![0; target as usize];
    let mut rects = vec![Rect::default(); n];
    let mut used: Vec<(Point, ContactMask)> = vec![];
    let mut width = 0;
    let mut height: i32 = 0;
    for (a, b, vertical, w, h) in runs {
        let mut best = None;
        let mask = masks[a..b]
            .iter()
            .copied()
            .fold(ContactMask::default(), ContactMask::union);
        let span = w + gap;
        for x in 0..=target - span {
            if x > 0
                && x + span < target
                && skyline[x as usize] == skyline[x as usize - 1]
                && skyline[(x + span) as usize] == skyline[(x + span - 1) as usize]
            {
                continue;
            }
            let y = *skyline[x as usize..(x + span) as usize]
                .iter()
                .max()
                .unwrap();
            let p = Point(x + w / 2, y + h / 2);
            let distance: i32 = used
                .iter()
                .map(|&(prev, other)| p.dist(prev) * other.intersect(mask).count() as i32)
                .sum();
            let score = (height.max(y + h) * target + distance + 2 * y, y, x);
            if best.is_none_or(|v| score < v) {
                best = Some(score);
            }
        }
        let (_, y, x) = best.unwrap();
        skyline[x as usize..(x + span) as usize].fill(y + h + gap);
        width = width.max(x + w);
        height = height.max(y + h);
        used.push((Point(x + w / 2, y + h / 2), mask));
        for (j, r) in rects[a..b].iter_mut().enumerate() {
            let (w, h) = problem.units[a].footprint;
            let (dx, dy) = if vertical { (0, h) } else { (w, 0) };
            *r = Rect {
                p: Point(x + margin + dx * j as i32, y + margin + dy * j as i32),
                w,
                h,
            };
        }
    }
    Floor {
        w: width + 2 * margin,
        h: height + 2 * margin,
        rects,
        towers: vec![],
    }
}
