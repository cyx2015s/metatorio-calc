//! Slide unequal banks past one another without imposing a single
//! straight service line. The router, power search and the full physical
//! checks still decide whether these tentative positions are usable.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Spacing {
    pub clearance: i32,
    pub tight: bool,
    pub distribute: bool,
    pockets: Option<usize>,
}

impl Spacing {
    pub(super) fn try_internal_pole(self, c: &Cell) -> bool {
        // The exposed mouths can be adjacent to a gap between arms.
        // Use this as a spacing hint only. Never assume it supplies power.
        !c.wet
            && self.pockets.is_some_and(|span| {
                c.a.grid
                    .entities
                    .iter()
                    .filter(|e| e.io_type.as_deref() == Some("input"))
                    .count()
                    >= (c.size.1 as usize / span).max(1)
            })
    }
}

#[derive(PartialEq, Eq)]
pub(in super::super) enum Trials {
    All,
    Strip,
    Internal,
    Opposed,
}

pub(in super::super) struct Packing {
    pub phase: u32,
    pub dense: bool,
    pub shared: bool,
    pub trials: Trials,
}

pub(in super::super) fn interleave(
    g: &Graph,
    data: &Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &std::cell::Cell<i64>,
    Packing {
        phase,
        dense,
        shared,
        trials: which,
    }: Packing,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let limits = &parts.options.search;
    let n = g.cells.len();
    let pins = g.cells.iter().map(|c| c.pins.len()).sum::<usize>();
    if n < 2 || pins < 3 || limits.placement_trials == 0 {
        return;
    }
    let pole = parts.options.pole_size().0.clamp(1, 4);
    let span = 2 * parts.options.supply_distance().floor() as i32 - pole - 1;
    let seed = limits.seed.wrapping_add(phase);
    let large = pins >= MANY_PINS;
    let steps = (limits.placement_trials.min(1000) * 50).min(12_000_000 / pins);
    let wet = g.cells.iter().filter(|c| c.wet).count();
    let fluid_weight = if 5 * wet >= 2 * n { 25 } else { 12 };
    let mut column = (!large).then(|| PipeColumn::split(g)).flatten();
    // A shorter fluid strip can leave room for one more turn in the
    // body. Try a shared service tile before paying for both margins.
    // The ordinary layout remains available if this routing fails.
    let tight = dense && large;
    if dense && !large {
        let Some(strip) = &mut column else {
            return;
        };
        strip.room = (strip.room - 1).max(4);
    }
    let reach = parts.options.supply_distance().floor().max(1.) as usize;
    let spacing = Spacing {
        clearance: if tight { 1 } else { pole },
        tight,
        distribute: dense,
        pockets: column.as_ref().map(|_| reach),
    };
    let objective = Objective {
        contour: Some(spacing),
        ..Objective::new(g, fluid_weight)
    };
    let shape = |rows, gap, aisle, border| arrange::Shape {
        rows,
        gap,
        aisle,
        border: if tight { pole.max(2) } else { border },
        power: (gap < pole).then_some((pole, span)),
    };
    let mut trials = Vec::new();
    let mut pockets = Vec::new();
    let compact_strip = column.is_some() && dense && pole > 1 && limits.placement_trials >= 8;
    if let Some(strip) = column {
        // The fluid strip fixes a minimum height. Several ways of
        // packing the remaining banks have similar costs but completely
        // different pipe access. Rank these cheap placements together
        // before spending the same small budget on complete routes.
        let samples = if dense {
            (limits.placement_trials / 32).clamp(1, 12)
        } else {
            1
        };
        let sample = |spacing: Spacing, aisle, alternate, batch: &mut Vec<Trial>| {
            let body = Objective {
                contour: Some(spacing),
                ..Objective::new(&strip.body, fluid_weight)
            };
            for rows in pairs(&strip.body) {
                let s = shape(rows, 0, aisle, pole + 1);
                for offset in 0..samples {
                    let stream = seed.wrapping_add(offset as u32);
                    if let Some(p) = packing::refine(&body, s, stream, pole, steps * 17 / 20) {
                        for west in [true, false] {
                            let mut field = strip.join(&objective, &p, west);
                            if alternate {
                                // Give the widest fluid group the outside
                                // face and turn narrower groups inwards.
                                // They have no belt pins, so the objective
                                // based on pipe centres is unchanged.
                                for &i in &strip.column {
                                    field.poses[i].mirror =
                                        west == (g.cells[i].size.0 == strip.width);
                                }
                            }
                            batch.push(Trial::new(field, true, false));
                        }
                    }
                }
            }
        };
        sample(spacing, 7, false, &mut trials);
        if compact_strip && which == Trials::All {
            sample(
                Spacing {
                    clearance: 1,
                    ..spacing
                },
                6,
                true,
                &mut pockets,
            );
        }
    } else if n < 8 || pins < 24 {
        trials = short_list(&objective, pole, seed, steps);
    } else {
        let short = pole - 1;
        let border = pole + 1;
        let shapes = [
            (short, 7, border, 1),
            (0, 8, border, pole),
            (short, 8, border, pole),
        ];
        let sample = |objective: &Objective<'_>, trials: &mut Vec<Trial>| {
            for rows in pairs(g) {
                // A one-tile pole makes two of the dense shapes identical.
                // Avoid spending another placement and routing trial on them.
                let mut previous = None;
                for (gap, aisle, edge, back) in shapes {
                    let s = shape(rows, gap, aisle, edge);
                    let back = if tight { 1 } else { back };
                    if previous.replace((gap, aisle, edge, back)) == Some((gap, aisle, edge, back))
                    {
                        continue;
                    }
                    for offset in 0..2 {
                        if let Some(p) =
                            packing::refine(objective, s, seed.wrapping_add(offset), back, steps)
                        {
                            trials.push(Trial::new(p, true, false));
                        }
                    }
                }
            }
        };
        if !matches!(which, Trials::Internal | Trials::Opposed) {
            sample(&objective, &mut trials);
        }
        // Reserve some attempts for an internal power network. Its
        // tighter footprints may win on paper but fail the pole search.
        let inner = Spacing {
            pockets: Some(reach),
            ..spacing
        };
        if tight
            && limits.placement_trials >= 8
            && g.cells.iter().any(|c| inner.try_internal_pole(c))
        {
            let compact = Objective {
                contour: Some(inner),
                ..objective
            };
            sample(&compact, &mut pockets);
        }
    }
    let rank = |t: &Trial| {
        let (w, h) = t.field.size;
        let outside = limits.max_width.is_some_and(|v| w > v as i32)
            || limits.max_height.is_some_and(|v| h > v as i32);
        (outside, t.field.score)
    };
    let mut near = vec![];
    for (mut batch, turn_at_source, limit) in [
        (trials, false, if tight && !shared { 5 } else { 4 }),
        (pockets, true, if shared || compact_strip { 4 } else { 3 }),
    ] {
        batch.sort_by_key(rank);
        let cap = if which == Trials::Strip { 2 } else { limit };
        let mut remaining = limits.placement_trials.min(cap);
        for Trial { field, mut effort } in batch {
            if remaining == 0 {
                break;
            }
            if g.occupied_area(&field.poses, None) > bound.get() {
                continue;
            }
            remaining -= 1;
            let crowded = shared || (compact_strip && turn_at_source);
            if crowded {
                // Closely spaced entrances need a higher penalty
                // for repeatedly contesting the same tile.
                effort.history = 20;
            }
            effort.locate_dead_ends = shared;
            let routing = Routing {
                junctions: connect::Routing {
                    perimeter: true,
                    straight: true,
                    all_ports: crowded,
                    clearance: i32::from(dense),
                    approach: if dense {
                        connect::Approach::Adjacent
                    } else {
                        connect::Approach::Open
                    },
                    ..Default::default()
                },
                // Aggregated deliveries have fewer outbound
                // approaches. Preserve the adjacent tile for a
                // pole even with the ordinary row separation.
                share_counters: shared || which == Trials::Strip,
                turn_at_source: turn_at_source || shared,
                area_limit: Some(bound.get()),
                ..Default::default()
            };
            let mut scars = vec![];
            let attempt = proposal(
                g,
                data,
                parts,
                minimum,
                field.poses.clone(),
                field.size,
                effort,
                routing,
                &mut scars,
            );
            // Each opposed bank can move both pickups and several terminal
            // pairs at once. Keep the same two-attempt budget but allow a
            // broader set of contention points on those boards.
            let retry = match which {
                Trials::Internal => 3,
                Trials::Opposed => 8,
                _ => 2,
            };
            if shared && attempt.is_err() && (1..=retry).contains(&scars.len()) {
                near.push((field, effort, routing, scars));
            }
            consider(attempt);
        }
    }
    // Only revisit a couple of promising near misses, after all the
    // original placements have had their chance. A new route must fit
    // the most recent bound and pass the same physical checks.
    if which != Trials::Opposed {
        near.sort_by_key(|(field, ..)| {
            let (w, h) = field.size;
            (i64::from(w) * i64::from(h), field.score)
        });
    }
    for (field, effort, mut routing, mut scars) in near.into_iter().take(2) {
        if g.occupied_area(&field.poses, None) <= bound.get() {
            routing.area_limit = Some(bound.get());
            consider(proposal(
                g,
                data,
                parts,
                minimum,
                field.poses,
                field.size,
                effort,
                routing,
                &mut scars,
            ));
        }
    }
}
