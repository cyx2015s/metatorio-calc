//! Pull one edge inward across several different gaps. An aligned cut
//! through the whole factory may be blocked even when every individual
//! row has room for one fewer tile. Re-route from the machine positions.
use super::*;

struct Span {
    start: i32,
    end: i32,
    low: i32,
    high: i32,
}

fn project(r: &Rect, vertical: bool, reverse: bool, size: i32) -> Span {
    let (x, y, w, h) = if vertical {
        (r.p.1, r.p.0, r.h, r.w)
    } else {
        (r.p.0, r.p.1, r.w, r.h)
    };
    let start = if reverse { size - x - w } else { x };
    Span {
        start,
        end: start + w,
        low: y,
        high: y + h,
    }
}

struct Sweep {
    spans: Vec<Span>,
    order: Vec<usize>,
    vertical: bool,
    reverse: bool,
    size: i32,
}

impl Sweep {
    fn new(f: &Floor, vertical: bool, reverse: bool) -> Self {
        let size = if vertical { f.h } else { f.w };
        let spans: Vec<_> = f
            .rects
            .iter()
            .map(|r| project(r, vertical, reverse, size))
            .collect();
        let mut order: Vec<_> = (0..spans.len()).collect();
        order.sort_by_key(|&i| spans[i].start);
        Self {
            spans,
            order,
            vertical,
            reverse,
            size,
        }
    }

    // A machine can move by the amount its predecessor moved plus
    // the spare space between them. Preserve tighter contacts as-is.
    fn fit(&self, f: &Floor, cut: i32, outer: i32, inner: i32) -> Option<Floor> {
        let mut shifts = vec![0; self.spans.len()];
        for (idx, &i) in self.order.iter().enumerate() {
            let b = &self.spans[i];
            let mut shift = cut.min((b.start - outer).max(0));
            for &j in &self.order[..idx] {
                let a = &self.spans[j];
                if a.low < b.high && b.low < a.high {
                    let slack = (b.start - a.end - inner).max(0);
                    shift = shift.min(shifts[j] + slack);
                }
            }
            if b.end - shift > self.size - cut {
                return None;
            }
            shifts[i] = shift;
        }
        // Removing only the outside margin is already covered by cuts.
        if shifts.iter().all(|&d| d == cut) {
            return None;
        }
        let mut g = f.clone();
        if self.vertical {
            g.h -= cut;
        } else {
            g.w -= cut;
        }
        for (r, shift) in g.rects.iter_mut().zip(shifts) {
            let d = if self.reverse { cut - shift } else { shift };
            if self.vertical {
                r.p.1 -= d;
            } else {
                r.p.0 -= d;
            }
        }
        Some(g)
    }
}

fn choices(f: &Floor) -> Vec<Floor> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for vertical in [true, false] {
        for reverse in [false, true] {
            let side = Sweep::new(f, vertical, reverse);
            for cut in 1..=4.min(side.size - 1) {
                // Keep an arm/belt pair, a single hand-off, or let
                // adjacent machines touch. Nothing forces a new gap.
                for (outer, inner) in [(2, 3), (1, 1), (0, 1), (2, 1), (1, 0)] {
                    if let Some(g) = side.fit(f, cut, outer, inner)
                        && seen.insert(g.clone())
                    {
                        out.push(g);
                    }
                }
            }
        }
    }
    out.sort_by_key(|g| (g.area(), g.w + g.h));
    out
}

fn can_shift(f: &Floor, nets: &[Net<'_>]) -> bool {
    // Rerouting a local product with an external supplement can
    // change the buffer ahead of its priority merge. Keep the regular
    // cuts for those placements and for fixed coverage footprints.
    (2..=20).contains(&f.rects.len())
        && f.towers.is_empty()
        && !nets.iter().any(|n| n.supply > EPS && !n.sources.is_empty())
}

pub(super) fn improve(
    route: &Replay,
    problem: &Problem<'_>,
    minimum: usize,
    mut limit: i64,
) -> Option<Candidate> {
    if problem.stream.is_some() || !can_shift(&route.shape, &problem.nets) {
        return None;
    }
    let mut f = route.shape.clone();
    let mut best = None;
    let mut remaining = problem.parts.options.search.placement_trials.min(56);
    'sweep: loop {
        for g in choices(&f) {
            if g.area() >= limit {
                continue;
            }
            if remaining == 0 {
                return best;
            }
            remaining -= 1;
            let mut rng = route.seed;
            if let Ok(board) = items::connect(
                problem,
                &g,
                &route.pressure,
                &mut rng,
                route.pass,
                &mut items::Utilities::default(),
            ) && let Ok(c) = board.finish(minimum)
                && c.layout.area() < limit
            {
                limit = c.layout.area();
                best = Some(c);
                f = g;
                continue 'sweep;
            }
        }
        return best;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elbow() -> Floor {
        // The lower rectangle straddles the only spare column above it.
        Floor {
            w: 7,
            h: 6,
            towers: vec![],
            rects: vec![
                Rect {
                    p: Point(0, 0),
                    w: 3,
                    h: 2,
                },
                Rect {
                    p: Point(4, 0),
                    w: 3,
                    h: 2,
                },
                Rect {
                    p: Point(2, 3),
                    w: 3,
                    h: 3,
                },
            ],
        }
    }

    #[test]
    fn pure_imports_and_local_links_can_move_but_a_supplement_keeps_its_route() {
        let f = elbow();
        let mut net = Net {
            supply: 1.,
            ..Net::default()
        };
        assert!(can_shift(&f, std::slice::from_ref(&net)));
        net.sources.push(Pin {
            machine: 0,
            rate: 0.25,
            shared: false,
        });
        assert!(!can_shift(&f, std::slice::from_ref(&net)));
        net.supply = 0.;
        assert!(can_shift(&f, &[net]));
    }

    #[test]
    fn an_obstructed_cut_can_follow_the_space_between_unequal_rows() {
        let f = elbow();
        assert!(placement::cuts(&f).iter().all(|q| q.w == f.w));
        let side = Sweep::new(&f, false, false);
        // Keep room for a handoff. Only touching machines will fit.
        assert!(side.fit(&f, 1, 1, 1).is_none());
        let left = side.fit(&f, 1, 1, 0).unwrap();
        assert_eq!((left.w, left.h), (6, 6));
        assert_eq!(left.rects[1].p, Point(3, 0));
        assert_eq!(left.rects[2].p, Point(1, 3));
        let right = Sweep::new(&f, false, true).fit(&f, 1, 1, 0).unwrap();
        assert_eq!(right.rects[2].p, Point(2, 3));
        assert!(side.fit(&f, 2, 0, 0).is_none());
        assert!(choices(&f).contains(&left));
        assert!(choices(&f).contains(&right));
    }

    #[test]
    fn local_cuts_in_both_axes_preserve_sizes_and_exclusive_occupancy() {
        let mut f = elbow();
        for _ in 0..2 {
            let cuts = choices(&f);
            assert!(!cuts.is_empty());
            assert_eq!(
                cuts.len(),
                cuts.iter().collect::<std::collections::HashSet<_>>().len()
            );
            assert!(cuts.windows(2).all(|p| p[0].area() <= p[1].area()));
            for g in cuts {
                let mut used = BTreeSet::new();
                assert!(g.area() < f.area());
                for (r, b) in g.rects.iter().zip(&f.rects) {
                    assert_eq!((r.w, r.h), (b.w, b.h));
                    for y in r.p.1..r.p.1 + r.h {
                        for x in r.p.0..r.p.0 + r.w {
                            assert!((0..g.w).contains(&x) && (0..g.h).contains(&y));
                            assert!(used.insert((x, y)));
                        }
                    }
                }
            }
            std::mem::swap(&mut f.w, &mut f.h);
            for r in &mut f.rects {
                std::mem::swap(&mut r.w, &mut r.h);
                std::mem::swap(&mut r.p.0, &mut r.p.1);
            }
        }
    }
}
