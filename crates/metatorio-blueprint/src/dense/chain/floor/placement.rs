//! A pair of permutations describes a tiling. Relative order in the
//! second permutation chooses which axis separates each pair. Longest
//! paths in the first order give the smallest legal coordinates. Search
//! over orders, not absolute positions or a preselected number of rows.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Random(u64);
impl Random {
    pub(super) fn new() -> Self {
        Self(0x61b53cae9f07d2d3)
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
    };
    let mut cost = seq.decode(problem, &mut shape);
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
        let mut covered: Vec<_> = f.rects.iter().map(span).collect();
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
                    for r in &mut g.rects {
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
