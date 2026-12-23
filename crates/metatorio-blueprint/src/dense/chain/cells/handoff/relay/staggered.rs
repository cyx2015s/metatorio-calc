//! Two pairs of intermediate machines face an alternating column of
//! suppliers. The middle supplier serves both pairs. Opposing halves
//! share the same delivery lanes only for equal draws on identical cuts.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Inlet {
    Near,
    Far,
}

fn matches(a: &Slice, b: &Slice, lane: f64) -> bool {
    if (a.amount - b.amount).abs() > EPS || a.pins.len() != b.pins.len() {
        return false;
    }
    let mut seen = BTreeSet::new();
    a.pins.iter().all(|p| {
        seen.insert(p.net)
            && b.pins.iter().any(|q| {
                q.net == p.net
                    && q.out == p.out
                    && (p.rate - q.rate).abs() <= EPS
                    && p.rate + q.rate <= lane + EPS
            })
    })
}

impl Network<'_> {
    pub(super) fn staggered(
        &self,
        segments: &[Slice],
        parts: &Parts<'_>,
        data: &Extracted,
        nets: &[Net],
    ) -> Option<Vec<Cell>> {
        if segments.is_empty()
            || !segments.len().is_multiple_of(4)
            || segments.len() / 2 * 3 > self.finish.machine_count
        {
            return None;
        }
        // Pair like sockets first. The partners need not have been
        // next to each other in the LP or the belt partition.
        let mut todo = segments.iter().collect::<Vec<_>>();
        let mut pairs = Vec::new();
        while let Some(last) = todo.pop() {
            let i = todo
                .iter()
                .rposition(|other| matches(last, other, parts.speed * 0.5))?;
            pairs.push([last, todo.remove(i)]);
        }
        let reverse = Network {
            root: [self.root[1], self.root[0]],
            feeds: [self.feeds[1], self.feeds[0]],
            ..*self
        };
        let mut cells = Vec::new();
        while let Some([a, c]) = pairs.pop() {
            let [b, d] = pairs.remove(0);
            // A light supply can often feed four neighbours. Let
            // actual arm count, fluid access and beacon coverage decide.
            let best = [self, &reverse]
                .into_iter()
                .flat_map(|net| {
                    [Inlet::Near, Inlet::Far]
                        .into_iter()
                        .filter_map(move |inlet| {
                            net.unit([a, b, c, d], Bank::Shared(inlet), parts, data, nets)
                        })
                })
                .min_by_key(area)?;
            cells.push(best);
        }
        Some(cells)
    }
}

pub(super) struct Pins {
    pub feed: i32,
    pub ingredients: Vec<i32>,
    pub out: i32,
}

/// The upper half draws the belts for the entire pair. Each ingredient
/// splits inside the cell. One turn feeds the nearer hands and a tunnel
/// supplies the far hands, without a second set of external junctions.
pub(super) fn service(
    g: &mut GridBuilder,
    s: &BeltSpec,
    face: draw::Face,
    bottom: i32,
    (pickup, hands, row): (i32, i32, i32),
    inlet: Inlet,
) -> Option<Pins> {
    let draw::Face { out, top, end } = face;
    // Both feed tunnels must end on the approach to their own
    // receiver. The two discharge tunnels must not overlap.
    let reaches = |a, b| (2..=s.max_underground_gap + 1).contains(&(b - a));
    if row < 4
        || top < 2
        || hands < 1
        || 2 * end >= bottom
        || !reaches(top, end)
        || !reaches(top + 1, bottom - top - 1)
        || !reaches(row - 2, bottom - row + 1)
    {
        return None;
    }
    let near = pickup + hands - 1;
    let far = near + 1;
    let (feed, unused) = match inlet {
        Inlet::Near => (near, far),
        Inlet::Far => (far, near),
    };
    // Primary feed. Both receiving runs point the same way.
    run(g, s, (feed, 0), row - 4, South).ok()?;
    g.place_rect(&s.splitter_name, near, row - 3, 2, 1, Some(South), |_| {})
        .ok()?;
    g.reserve_unused_outlet(unused, row - 4);
    run(g, s, (pickup, row - 2), near, West).ok()?;
    g.place_underground_spec(s, far, row - 2, South, "input")
        .ok()?;
    g.place_underground_spec(s, far, bottom - row + 1, South, "output")
        .ok()?;
    run(g, s, (pickup, bottom - row + 2), far, West).ok()?;

    // A receiver can drop onto either end of a discharge tunnel.
    // In the surface gap between them run the auxiliary input belt.
    run(g, s, (out, 0), top - 1, North).ok()?;
    for (start, stop, dir) in [(top, end, South), (bottom - end, bottom - top, North)] {
        g.place_underground_spec(s, out, start, North, "output")
            .ok()?;
        g.place_underground_spec(s, out, stop, North, "input")
            .ok()?;
        run(g, s, (out, start + 1), stop - 1, dir).ok()?;
    }
    run(g, s, (out, end + 1), bottom - end - 1, North).ok()?;

    // Mix the last two ingredients on opposite lanes once. The
    // balanced splitter keeps both lanes available in each half.
    let turn = out + 1;
    let next = out + 2;
    draw::pair(g, s, next).ok()?;
    run(g, s, (next, 2), top - 1, South).ok()?;
    g.place_rect(&s.splitter_name, turn, top, 2, 1, Some(South), |_| {})
        .ok()?;
    belt(g, s, turn, top + 1, West).ok()?;
    g.place_underground_spec(s, next, top + 1, South, "input")
        .ok()?;
    g.place_underground_spec(s, next, bottom - top - 1, South, "output")
        .ok()?;
    belt(g, s, next, bottom - top, West).ok()?;
    belt(g, s, turn, bottom - top, North).ok()?;
    belt(g, s, turn, bottom - top - 1, West).ok()?;
    Some(Pins {
        feed,
        ingredients: vec![turn, next + 1],
        out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_must_match_every_channel_including_the_product() {
        let pin = |net, out, rate| Pin {
            net,
            offset: 1,
            face: North,
            branch: 0,
            out,
            rate,
        };
        let a = Slice {
            amount: 0.25,
            pins: vec![pin(2, false, 5.), pin(1, true, 3.)],
        };
        let mut b = a.clone();
        b.pins.reverse();
        assert!(matches(&a, &b, 10.));
        assert!(!matches(&a, &b, 9.9));
        b.pins[0].net = 4;
        assert!(!matches(&a, &b, 10.));
        b.pins[0] = pin(1, true, 2.);
        assert!(!matches(&a, &b, 10.));
        b.pins[0] = pin(1, false, 3.);
        assert!(!matches(&a, &b, 10.));
        b.pins[0] = b.pins[1];
        assert!(!matches(&b, &b, 10.));
    }

    #[test]
    fn shared_feeds_fit_both_halves_only_if_the_mouths_can_reach() {
        // The geometry uses only the dump's reach and the hand spans.
        // A wider non-standard bank needs a longer underground.
        let mut spec = BeltSpec::from_tier(crate::BeltTier::Turbo);
        for (bottom, row, top, end, hands, span) in [(16, 4, 2, 7, 2, 11), (20, 5, 3, 8, 3, 13)] {
            let out = 12;
            let make = |g: &mut GridBuilder, s: &BeltSpec, inlet| {
                service(
                    g,
                    s,
                    draw::Face { out, top, end },
                    bottom,
                    (2, hands, row),
                    inlet,
                )
            };
            let mut g = GridBuilder::new();
            spec.max_underground_gap = span - 2;
            assert!(make(&mut g, &spec, Inlet::Near).is_none());
            assert!(g.entities.is_empty());
            spec.max_underground_gap = span - 1;
            for inlet in [Inlet::Near, Inlet::Far] {
                let mut g = GridBuilder::new();
                let pins = make(&mut g, &spec, inlet).unwrap();
                assert_eq!(pins.ingredients, [out + 1, out + 3]);
                assert_eq!(pins.out, out);
                for x in [pins.feed, pins.ingredients[0], pins.ingredients[1], out] {
                    assert!(g.entity_at(x, 0).is_some());
                }
                for y in [row - 2, bottom - row + 2] {
                    for x in 2..2 + hands {
                        let e = g.entity_at(x, y).unwrap();
                        assert_eq!(e.direction, Some(West as u8));
                    }
                }
                for (y, kind) in [
                    (top, "output"),
                    (end, "input"),
                    (bottom - end, "output"),
                    (bottom - top, "input"),
                ] {
                    let e = g.entity_at(out, y).unwrap();
                    assert_eq!(e.direction, Some(North as u8));
                    assert_eq!(e.io_type.as_deref(), Some(kind));
                }
                // The router also checks the facing, span and overlap
                // of every pre-existing tunnel in the cell.
                route::run(
                    &mut g,
                    &spec,
                    (20, bottom + 1),
                    &[],
                    Default::default(),
                    route::Effort {
                        rounds: 1,
                        ..Default::default()
                    },
                    &mut vec![],
                )
                .unwrap();
            }
        }
    }
}
