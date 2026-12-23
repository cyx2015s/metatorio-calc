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
    // A belt-sized cut can still require more hands than a machine
    // edge admits. Check the common edge before contracting the graph.
    // There are two intermediate machines per cut and two cuts per cell.
    pub(super) fn shared_cuts(&self, minimum: usize, parts: &Parts<'_>) -> Option<usize> {
        let (_, h) = self.middle.footprint;
        let limit = (self.finish.machine_count / 2).min(16);
        for cuts in (minimum.next_multiple_of(2)..=limit).step_by(2) {
            let per = (2 * cuts) as f64;
            let need = |(key, rate): &(String, f64)| {
                overlap::hands(parts, key, rate / per).map(|(_, n)| n)
            };
            let a = need(&self.middle.item_inputs[self.feeds[0]])?;
            let b = need(&self.middle.item_inputs[self.feeds[1]])?;
            // One tile lets the centre supplier connect to its pipe.
            if a <= self.root[0].footprint.1
                && b <= self.root[1].footprint.1
                && a < h - b
                && need(&self.middle.item_outputs[0])? <= h
            {
                return Some(cuts);
            }
        }
        None
    }

    pub(super) fn staggered(
        &self,
        segments: &[Slice],
        parts: &Parts<'_>,
        data: &Extracted,
        nets: &[Net],
    ) -> Option<Vec<Cell>> {
        if segments.is_empty()
            || !segments.len().is_multiple_of(4)
            || segments.len() > self.finish.machine_count
        {
            return None;
        }
        // More cuts leave less work per receiver. Only use a second
        // machine when doing so is closer to the solved fleet size.
        // Beacon coverage certifies the actual draw of either variant.
        let single = segments.len() / 2 * 3 > self.finish.machine_count;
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
                    [false, true]
                        .into_iter()
                        .take(1 + usize::from(single))
                        .flat_map(|flush| [Inlet::Near, Inlet::Far].map(|inlet| (inlet, flush)))
                        .filter_map(move |(inlet, flush)| {
                            net.unit(
                                [a, b, c, d],
                                Bank::Shared {
                                    inlet,
                                    single,
                                    flush,
                                },
                                parts,
                                data,
                                nets,
                            )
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
    flush: bool,
) -> Option<Pins> {
    let draw::Face { out, top, end } = face;
    // Both feed tunnels must end on the approach to their own
    // receiver. The two discharge tunnels must not overlap.
    let reaches = |a, b| (2..=s.max_underground_gap + 1).contains(&(b - a));
    let discharge_fits = if end == top {
        reaches(top, bottom - top)
    } else {
        reaches(top, end) && reaches(top + 1, bottom - top - 1)
    };
    if row < 3
        || (row == 3 && !flush)
        || top < 2
        || hands < 1
        || 2 * end >= bottom
        || !discharge_fits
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

    // A single receiver on each half can use opposite ends of
    // one tunnel. Their two auxiliary ingredients run on the surface
    // between the drops without a second splitter.
    if top == end {
        if flush {
            return pocket(g, s, out, top, bottom - top, feed);
        }
        let (ingredients, out) = draw::tunnel(
            g,
            s,
            draw::Face {
                out,
                top,
                end: bottom - top,
            },
        )?;
        return Some(Pins {
            feed,
            ingredients,
            out,
        });
    }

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

// With one downstream machine per half its two auxiliary ingredients
// can tunnel underneath the first machine. Split between the halves.
// Keep the discharge on the two hoods of a separate, opposing tunnel.
fn pocket(
    g: &mut GridBuilder,
    s: &BeltSpec,
    out: i32,
    top: i32,
    foot: i32,
    feed: i32,
) -> Option<Pins> {
    if top < 3 || foot - top < 7 || foot - top > s.max_underground_gap + 1 {
        return None;
    }
    let mix = out - 3;
    let fork = (top + foot) / 2 - 1;
    draw::pair(g, s, mix).ok()?;
    run(g, s, (mix, 2), top - 2, South).ok()?;
    g.place_underground_spec(s, mix, top - 1, South, "input")
        .ok()?;
    g.place_underground_spec(s, mix, fork, South, "output")
        .ok()?;
    belt(g, s, mix, fork + 1, East).ok()?;
    g.place_rect(&s.splitter_name, mix + 1, fork, 1, 2, Some(East), |_| {})
        .ok()?;
    for y in [fork, fork + 1] {
        belt(g, s, out - 1, y, East).ok()?;
    }
    run(g, s, (out, 0), top - 1, North).ok()?;
    g.place_underground_spec(s, out, top, North, "output")
        .ok()?;
    g.place_underground_spec(s, out, foot, North, "input")
        .ok()?;
    run(g, s, (out, top + 2), fork, North).ok()?;
    belt(g, s, out, top + 1, West).ok()?;
    run(g, s, (out, fork + 1), foot - 2, South).ok()?;
    belt(g, s, out, foot - 1, West).ok()?;
    Some(Pins {
        feed,
        ingredients: vec![mix - 1, mix + 1],
        out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_feeders_share_the_same_edge_budget() {
        use super::super::super::super::tests::sample;
        use super::super::super::tests::{options, ports};

        let ports = ports();
        let options = options();
        let parts = Parts {
            ports: &ports,
            options: &options,
            speed: 30.,
        };
        let (_, data) = sample(3);
        let mut middle = data.plan.branches[0].clone();
        let mut finish = data.plan.branches[1].clone();
        let mut source = middle.clone();
        source.footprint = (5, 4);
        middle.footprint = (3, 3);
        let rate = ports.direct_arm_rate(
            &options.inserter_name,
            options.tech_bonuses,
            ports.hand_limit_for_item("flake", None),
        ) * towers::ARM_DUTY;
        assert!(rate > 0.);
        middle.item_inputs = vec![("flake".into(), rate * 9.), ("dust".into(), rate * 4.)];
        middle.item_outputs = vec![("sheet".into(), rate * 10.)];
        finish.machine_count = 12;
        let net = Network {
            root: [&source, &source],
            feeds: [0, 1],
            third: 2,
            middle: &middle,
            finish: &finish,
        };
        // Four cuts would require two hands plus one hand and the
        // fluid gap. Six cuts fit on a three-tile face.
        assert_eq!(net.shared_cuts(3, &parts), Some(6));
        assert_eq!(net.shared_cuts(7, &parts), None);
        middle.footprint.1 = 4;
        let net = Network {
            root: [&source, &source],
            feeds: [0, 1],
            third: 2,
            middle: &middle,
            finish: &finish,
        };
        assert_eq!(net.shared_cuts(3, &parts), Some(4));
    }

    #[test]
    fn mix_under_the_first_machine_and_fan_out_between_opposite_drops() {
        let mut spec = BeltSpec::from_tier(crate::BeltTier::Turbo);
        for (bottom, top) in [(14, 3), (18, 4)] {
            let out = 14;
            let foot = bottom - top;
            let mut g = GridBuilder::new();
            spec.max_underground_gap = (foot - top - 1).max(bottom - 2 * top + 2);
            let build = |g: &mut GridBuilder, s: &BeltSpec| {
                service(
                    g,
                    s,
                    draw::Face { out, top, end: top },
                    bottom,
                    (2, 1, top),
                    Inlet::Near,
                    true,
                )
            };
            let mut short = spec.clone();
            short.max_underground_gap -= 1;
            assert!(build(&mut g, &short).is_none());
            assert!(g.entities.is_empty());
            let pins = build(&mut g, &spec).unwrap();
            assert_eq!(pins.ingredients, [out - 4, out - 2]);
            assert_eq!(pins.feed, 2);
            assert_eq!(
                g.entity_at(out, top).unwrap().io_type.as_deref(),
                Some("output")
            );
            assert_eq!(
                g.entity_at(out, foot).unwrap().io_type.as_deref(),
                Some("input")
            );
            for (y, dir) in [
                (top + 1, West),
                (top + 2, North),
                (foot - 2, South),
                (foot - 1, West),
            ] {
                assert_eq!(g.entity_at(out, y).unwrap().direction, Some(dir as u8));
            }
            // The unused inlet on the edge splitter reserves one
            // approach tile in the aisle above this cell.
            let mut board = GridBuilder::new();
            board.stamp(&g, 0, 1).unwrap();
            assert!(!board.belt_tile_is_free(3, top - 3));
            route::run(
                &mut board,
                &spec,
                (18, bottom + 2),
                &[],
                Default::default(),
                route::Effort::default(),
                &mut vec![],
            )
            .unwrap();
        }
    }

    #[test]
    fn two_single_receivers_share_the_surface_between_output_mouths() {
        let mut spec = BeltSpec::from_tier(crate::BeltTier::Turbo);
        for (bottom, row, top) in [(16, 4, 4), (18, 5, 3)] {
            let out = 10;
            let mut g = GridBuilder::new();
            spec.max_underground_gap = 12;
            let pins = service(
                &mut g,
                &spec,
                draw::Face { out, top, end: top },
                bottom,
                (2, 1, row),
                Inlet::Far,
                false,
            )
            .unwrap();
            assert_eq!(pins.feed, 3);
            assert_eq!(pins.ingredients, [out + 1, out + 3]);
            assert_eq!(
                g.entities
                    .iter()
                    .filter(|e| e.name == spec.splitter_name)
                    .count(),
                1
            );
            for y in top + 1..bottom - top {
                let e = g.entity_at(out, y).unwrap();
                assert_eq!(e.name, spec.belt_name);
                assert_eq!(e.direction, Some(South as u8));
            }
            for (y, kind) in [(top, "output"), (bottom - top, "input")] {
                let e = g.entity_at(out, y).unwrap();
                assert_eq!(e.direction, Some(North as u8));
                assert_eq!(e.io_type.as_deref(), Some(kind));
            }
            route::run(
                &mut g,
                &spec,
                (18, bottom + 1),
                &[],
                Default::default(),
                route::Effort::default(),
                &mut vec![],
            )
            .unwrap();
        }
    }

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
                    false,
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
