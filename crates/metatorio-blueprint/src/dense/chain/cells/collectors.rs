//! Layout for production chains with multi-product discharge. A material
//! cut fixes capacity, not coordinates. The wide side of the field is
//! formed by local sorters. Ordinary machines are packed by affinity
//! (including shared pipes) and all connections are made afterwards.
use super::sorting::Discharge;
use super::*;
use crate::layout::sorting::Sorter;
use std::cell::Cell as Bound;
use std::rc::Rc;

const SEAM: i32 = 8;

impl Cell {
    pub(super) fn high_fanout(&self) -> bool {
        self.a.plan.branches[0].is_direct_drop && self.pins.len() >= 11
    }

    fn primary(&self, mode: Partition) -> bool {
        match mode {
            Partition::Pins => self.high_fanout(),
            Partition::Products => {
                let b = &self.a.plan.branches[0];
                b.is_direct_drop && b.item_outputs.len() >= 4
            }
        }
    }
}
const FLUID_WEIGHT: i32 = 184;

/// Two independent solid networks can share the same pipework. Splitting
/// one solved plan is linear, but taking the ceiling on belts is not.
/// Reject a split that would transfer any extra balancing to the player.
pub(super) fn can_repeat(plan: &FactoryPlan, speed: f64) -> bool {
    let flows = plan.external_items.iter().chain(&plan.target_outputs);
    plan.overflow_items.is_empty()
        && plan.overflow_fluids.is_empty()
        && plan.terrain_demand_items.is_empty()
        && plan.terrain_demand_fluids.is_empty()
        && plan.converted_terrain_mechanics.is_empty()
        && plan.inferred_fuels.is_empty()
        && plan
            .target_outputs
            .iter()
            .any(|(k, r)| !k.starts_with("fluid:") && *r > speed + EPS)
        && flows
            .filter(|(k, _)| !k.starts_with("fluid:"))
            .all(|(_, r)| {
                let min = crate::boundary::minimum(*r, speed);
                min != 0 && min == 2 * crate::boundary::minimum(*r * 0.5, speed)
            })
}

pub(super) fn half_plan(plan: &FactoryPlan) -> FactoryPlan {
    let mut part = plan.clone();
    for (_, rate) in part
        .external_items
        .iter_mut()
        .chain(&mut part.external_fluids)
        .chain(&mut part.target_outputs)
    {
        *rate *= 0.5;
    }
    for b in &mut part.branches {
        *b = crate::extract::scaled_branch(b, 0.5, b.machine_count.div_ceil(2));
    }
    part
}

/// Rotate the first copy *as a whole*. An isolated reflection may move
/// an off-centre chute to the wrong tile. Keep production source IDs for
/// the coverage proof but give every physical belt its own net number.
pub(super) fn repeat(g: &mut Graph, poses: &mut Vec<Pose>, size: &mut Point) {
    let (w, h) = *size;
    let offset = w + SEAM;
    let mut second = g.clone();
    for c in &mut second.cells {
        for p in &mut c.pins {
            p.net += g.nets.len();
        }
    }
    for n in &mut second.nets {
        n.pair = n.pair.map(|i| i + g.nets.len());
    }
    for (i, c) in g.cells.iter().enumerate() {
        let p = poses[i];
        poses[i] = Pose {
            x: w - p.x - c.size.0,
            y: h - p.y - c.size.1,
            flip: !p.flip,
            mirror: !p.mirror,
        };
        poses.push(Pose {
            x: p.x + offset,
            ..p
        });
    }
    g.cells.extend(second.cells);
    g.nets.extend(second.nets);
    g.reindex(&BTreeSet::new());
    *size = (w + offset, h);
}

/// The LP already balances every planned unit. Only random excursions
/// take this additional path, past the final consumer of an internal cut.
/// Low-capacity arms can need a separate tail for each independent source.
fn standby(g: &mut Graph, data: &Extracted, per_source: bool) {
    for b in &data.plan.branches {
        if !b.is_direct_drop || b.item_outputs.len() < 2 {
            continue;
        }
        for (key, _) in &b.item_outputs {
            let Some(&model) = data.standby.get(key) else {
                continue;
            };
            if !per_source && g.nets.iter().any(|n| n.item == *key && n.has_tail()) {
                continue;
            }
            if let Some(n) =
                g.nets.iter_mut().rev().find(|n| {
                    n.item == *key && !n.has_tail() && n.imports == 0. && n.pair.is_none()
                })
            {
                n.standby = Some(model);
            }
        }
    }
}

/// A local group of narrow sorters can share the production shelves.
/// Once a single operation exposes many products, compare this with a
/// dedicated pair of shelves for the sorters. Counting pins alone misses
/// smaller parallel sorters and counts grouped low-fanout returns twice.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Partition {
    Pins,
    Products,
}

#[derive(Clone, Copy)]
struct Field {
    partition: Partition,
    collectors: arrange::Shape,
    production: arrange::Shape,
    columns: usize,
    seam: i32,
    packing: bundle::Packing,
    side_rows: bool,
    routing: Routing,
    rounds: usize,
    rise: u32,
    retries: usize,
}

impl Field {
    fn place(self, g: &Graph) -> (Vec<Pose>, Point) {
        let Self {
            collectors: outer,
            production: inner,
            ..
        } = self;
        let (banks, factory): (Vec<_>, Vec<_>) = (0..g.cells.len()).partition(|&i| {
            let c = &g.cells[i];
            c.primary(self.partition)
        });
        let scope = self.routing.junctions.feedback;
        let gravity = FLUID_WEIGHT + i32::from(self.routing.pipes_first);
        if banks.len() < outer.rows || factory.len() < inner.rows {
            return arrange::place(g, outer, gravity, scope);
        }
        let mut poses = vec![Pose::default(); g.cells.len()];
        let mut top = outer.border;
        let mut width = 0;
        // Stagger the paired faces so opposite sorters share an aisle.
        for row in 0..outer.rows {
            let ids = &banks[row * banks.len() / outer.rows..(row + 1) * banks.len() / outer.rows];
            let height = ids.iter().map(|&i| g.cells[i].size.1).max().unwrap();
            let mut x = 0;
            let flip = row % 2 == 0;
            for &i in ids {
                let c = &g.cells[i];
                poses[i] = Pose {
                    x,
                    y: top + if flip { height - c.size.1 } else { 0 },
                    flip,
                    mirror: flip,
                };
                x += c.size.0 + outer.gap;
            }
            width = width.max(x - outer.gap);
            top += height + if flip { outer.aisle } else { outer.gap };
        }
        let height = top - outer.gap + outer.border;
        let mut factory = factory;
        let mut ends = [Vec::new(), Vec::new()];
        let mut extra = [0; 2];
        if self.side_rows {
            // A single pair of collectors is often far shorter than
            // production. Use its two exposed backs for local dry users
            // and keep connected fluid machinery on the same side.
            let mut affinity = vec![[0; 2]; g.cells.len()];
            for net in &g.nets {
                for &i in &net.sources {
                    if g.cells[i].primary(self.partition) {
                        let side = usize::from(poses[i].y * 2 >= height);
                        for &consumer in &net.sinks {
                            affinity[consumer][side] += 1;
                        }
                    }
                }
            }
            let depth = inner.aisle + outer.aisle;
            let dry: Vec<_> = factory
                .iter()
                .copied()
                .filter(|&i| !g.cells[i].wet && g.cells[i].size.1 <= depth)
                .collect();
            // Move the tallest cells first to reduce the heights of the
            // remaining shelves. A direct feed is worth up to one depth
            // of lateral displacement when choosing the nearer side.
            // When a private return fits on either fringe, put both
            // sides on the same one. Otherwise keep them together in
            // the interior rather than exiling one end of the arc.
            let dry_set: BTreeSet<_> = dry.iter().copied().collect();
            let mut assigned = BTreeSet::new();
            let mut packs = vec![];
            for group in feedback::families(g, scope) {
                if group
                    .iter()
                    .all(|i| dry_set.contains(i) && !assigned.contains(i))
                {
                    assigned.extend(group.iter().copied());
                    packs.push(group);
                }
            }
            packs.extend(
                dry.into_iter()
                    .filter(|i| !assigned.contains(i))
                    .map(|i| vec![i]),
            );
            packs.sort_by_key(|group| {
                (
                    -group.iter().map(|&i| g.cells[i].size.1).max().unwrap(),
                    group[0],
                )
            });
            let mut used = [0; 2];
            for group in packs {
                if ends[0].len() + ends[1].len() + inner.rows + group.len() > factory.len() {
                    continue;
                }
                let w = group
                    .iter()
                    .map(|&i| g.cells[i].size.0 + g.cells[i].margin + inner.gap)
                    .sum::<i32>()
                    - inner.gap;
                if let Some(side) = (0..2).filter(|&k| used[k] + w <= width).min_by_key(|&k| {
                    used[k] - depth * group.iter().map(|&i| affinity[i][k]).sum::<i32>()
                }) {
                    used[side] += w + inner.gap;
                    for i in group {
                        ends[side].push(i);
                        extra[side] = extra[side].max(g.cells[i].size.1 + inner.aisle);
                    }
                }
            }
            factory.retain(|i| !ends.iter().any(|row| row.contains(i)));
        }
        let mut sub = Graph {
            cells: factory.iter().map(|&i| g.cells[i].clone()).collect(),
            nets: g.nets.clone(),
        };
        sub.reindex(&BTreeSet::new());
        let (some, (w, h)) = arrange::place(&sub, inner, gravity, scope);
        let extent = height + extra[0] + extra[1];
        for (&i, mut p) in factory.iter().zip(some) {
            p.y += (extent - h).max(0) / 2;
            poses[i] = p;
        }
        let offset = w + self.seam;
        for i in banks {
            poses[i].x += offset;
            poses[i].y += (h - extent).max(0) / 2 + extra[0];
        }
        for (side, row) in ends.iter().enumerate() {
            let mut x = offset;
            for &i in row {
                let c = &g.cells[i];
                let flip = side == 0;
                poses[i] = Pose {
                    x: x + c.margin,
                    y: if flip {
                        outer.border + extra[0] - inner.aisle - c.size.1
                    } else {
                        extent.max(h) - outer.border - extra[1] + inner.aisle
                    },
                    flip,
                    mirror: flip,
                };
                x += c.size.0 + c.margin + inner.gap;
            }
        }
        (poses, (offset + width + outer.border, extent.max(h)))
    }
}

fn shape(rows: usize, gap: i32, aisle: i32, border: i32) -> arrange::Shape {
    arrange::Shape {
        rows,
        gap,
        aisle,
        border,
        power: None,
    }
}

/// After one local collector per row, the number of primary sources
/// sets the width, and the rest of the plant sets the target height.
/// In a closed field the sinks form additional rows. Fold the source
/// bank alongside them so return paths do not span a long empty strip.
fn folded(mut f: Field, fan: usize, ordinary: usize, wet: bool, paired: bool) -> Field {
    let rows = 4;
    let columns = fan.div_ceil(rows);
    let inner = ordinary.div_ceil(15).max(6);
    // Dry banks have no pipe crossings. With more collectors per row
    // or deeper production, leave additional room at the facing turns.
    let (aisle, gap, passage, border, seam) = if !wet {
        (14, 4, 13, 7, 0)
    } else if inner > 6 {
        (21, 5, 18, 11, 1)
    } else if columns > inner {
        (19, 5, 16, 10, 0)
    } else if paired {
        (18, 4, 15, 9, 1)
    } else {
        (16, 5, 16, 8, 0)
    };
    f.collectors = shape(rows, 4, aisle, border);
    f.production = shape(inner, gap, passage, border);
    f.seam = seam;
    f.columns = columns;
    f.routing.pipes_first = true;
    f.routing.junctions.clearance = 2;
    f.routing.junctions.straight = true;
    f.retries = 1;
    f.rounds = 96;
    f.rise = if wet && inner == 6 && !paired { 4 } else { 3 };
    f
}

/// Start from the number of independent high-fanout cuts. A pair of
/// facing rows shares one working aisle. Repeated fields reserve a
/// larger centre for pipework and keep their inlets on the outside.
fn fields(g: &Graph, closed: bool, repeat: bool, fast: bool, partition: Partition) -> Vec<Field> {
    let fan = g.cells.iter().filter(|c| c.primary(partition)).count();
    let ordinary = g.cells.len() - fan;
    let bulk = ordinary == 0;
    let narrow = !closed && !bulk && fan <= 16;
    let rows = if bulk || closed {
        2
    } else {
        2 * fan.div_ceil(30).max(1)
    };
    let floor_rows = 2 * ordinary.div_ceil(18).max(2);
    let columns = fan.div_ceil(rows).max(2);
    let paired = repeat && fast;
    let wet = g.cells.iter().any(|c| c.wet);
    let mut f = Field {
        partition,
        collectors: shape(rows, 4, 19, 10),
        production: shape(floor_rows, 3, 14, 10),
        columns,
        seam: 2,
        packing: if narrow {
            bundle::Packing::Narrow
        } else {
            bundle::Packing::Full
        },
        side_rows: false,
        routing: Routing {
            pipes_first: repeat,
            junctions: connect::Routing {
                collectors: true,
                circulate: closed,
                feedback: feedback::Scope::Common,
                clearance: if closed || bulk { 2 } else { 0 },
                straight: closed,
                ..Default::default()
            },
        },
        rounds: 45,
        rise: 3,
        retries: 0,
    };
    if bulk {
        f.collectors = shape(2, 2, 12, 5);
        f.columns = 8;
    } else if closed {
        f.retries = 2;
        if paired {
            f.collectors = shape(2, 4, 16, 8);
            f.production = shape(6, 5, 16, 8);
            f.seam = 0;
        } else if repeat {
            f.collectors = shape(2, 4, 24, 12);
            f.production = shape(5, 5, 17, 12);
            f.columns = columns + 2;
        } else if fast {
            f.collectors = shape(2, 4, 24, 11);
            f.production = shape(6, 5, 16, 11);
            f.columns = columns + 2;
        } else {
            f.collectors = shape(2, 4, 25, 12);
            f.production = shape(6, 6, 20, 12);
            f.columns = columns.min(9);
            if wet {
                f.routing.junctions.straight = false;
                f.routing.junctions.clearance = 1;
            }
        }
        f.rounds = if repeat {
            84
        } else if fast {
            52
        } else {
            70
        };
    } else if narrow {
        f.collectors = shape(rows, 3, 15, 7);
        f.production = shape(floor_rows, 3, 9, 7);
        f.rounds = 66;
    } else if rows == 2 {
        if fast {
            f.collectors = shape(rows, 4, 16, 7);
            f.production = shape(floor_rows, 3, 10, 7);
        } else {
            f.collectors.aisle = 22;
        }
        f.rounds = 55;
    }
    // Provide more space locally if a full-height obstacle blocks an
    // escape. Retry the dual field with a different balance of columns
    // before falling back to the complete unsplit supply graph.
    let mut wide = f;
    if paired {
        wide.columns = columns + 2;
        wide.seam = 2;
        wide.collectors = shape(2, 4, 24, 11);
        wide.production = shape(6, 5, 16, 11);
    } else {
        wide.collectors.gap += 1;
        wide.collectors.border += 3;
        wide.collectors.aisle += 5;
        wide.production.gap += 2;
        wide.production.aisle += 5;
        wide.production.border = wide.collectors.border;
        wide.rounds += 12;
        wide.retries = 1;
    }
    let mut fields = Vec::new();
    let width = g
        .cells
        .iter()
        .map(|c| c.pins.len().saturating_sub(1))
        .max()
        .unwrap_or_default()
        .max(3);
    if closed && !bulk && wet && !repeat && columns <= width {
        // A short collector bank can stay in one pair of rows if
        // neighbouring taps keep their approaches. Try routing pipes
        // first, then give belt junctions the extra room in a wider aisle.
        let mut pair = f;
        pair.columns = columns;
        pair.collectors = shape(2, 4, 16, 8);
        pair.production = shape(6, 5, 16, 8);
        pair.seam = 0;
        pair.routing.pipes_first = true;
        pair.routing.junctions.approach = connect::Approach::Separate;
        pair.routing.junctions.straight = true;
        pair.routing.junctions.clearance = 2;
        pair.retries = 0;
        pair.rounds = 72;
        pair.rise = 4;
        let mut fringe = Field {
            production: shape(6, 4, 14, 8),
            side_rows: true,
            retries: 1,
            rounds: 51,
            rise: 3,
            ..pair
        };
        fields.push(fringe);
        fringe.routing.junctions.approach = connect::Approach::Inline;
        fields.push(fringe);
        fields.push(pair);
        pair.collectors = shape(2, 4, 21, 10);
        pair.production.border = 10;
        pair.seam = 2;
        pair.routing.pipes_first = false;
        pair.routing.junctions.straight = false;
        pair.routing.junctions.clearance = 1;
        pair.rounds = 68;
        pair.rise = 3;
        fields.push(pair);
    }
    if closed && !bulk && fan >= 16 {
        let fold = folded(f, fan, ordinary, wet, paired);
        fields.push(fold);
        if !wet && !repeat {
            // A dry field needs no manifold. Narrower aisles and a
            // shallower production shelf can sit next to the sorters.
            let mut plain = fold;
            plain.collectors = shape(4, 3, 13, 6);
            plain.production = shape(5, 3, 12, 6);
            plain.routing.junctions.approach = connect::Approach::Separate;
            plain.rounds = 62;
            fields.push(plain);
        }
        if wet && !repeat && columns > width {
            // As the production side grows, favour one more row over
            // a very long set of transfers across the collectors.
            let mut dense = fold;
            dense.routing.junctions.approach = connect::Approach::Separate;
            dense.retries = 0;
            dense.rounds = 80;
            fields.push(dense);
            dense.production = shape(fold.production.rows.max(7) + 1, 6, 19, 12);
            dense.collectors = shape(4, 4, 22, 12);
            dense.columns += 1;
            dense.seam = 2;
            dense.rise = 3;
            fields.push(dense);
        }
    } else if !closed && !bulk && rows >= 4 {
        // A short last row can put all of its transfer junctions on
        // the same side. Equalise the collector loads before widening.
        fields.push(Field {
            collectors: shape(rows, 4, 16, 8),
            production: shape(floor_rows, 3, 12, 8),
            seam: 1,
            packing: bundle::Packing::Balanced,
            rounds: 76,
            ..f
        });
    }
    fields.extend([f, wide]);
    // A long bank can strand a fluid port behind a run of sorters.
    // Fold it into two pairs of rows and connect pipes before placing
    // the individual junctions. Bias the larger cut toward more columns
    // to keep routes from crossing the full width of the production area.
    if !closed && !bulk && !narrow && wet {
        let mut fold = f;
        fold.routing.pipes_first = true;
        fold.routing.junctions.clearance = 2;
        fold.routing.junctions.straight = true;
        fold.retries = 1;
        let rows = rows.max(4);
        let floor_rows = floor_rows.max(6);
        if fan <= 30 {
            fold.columns = width - 1;
            fold.collectors = shape(rows, 4, 19, 10);
            fold.production = shape(floor_rows, 3, 14, 10);
            fold.rounds = 55;
            fields.push(fold);
        } else {
            fold.columns = width;
            fold.collectors = shape(rows, 4, 22, 12);
            fold.production = shape(floor_rows, 3, 18, 12);
            fold.rounds = 80;
            fold.rise = 5;
            fields.push(fold);
            // A smaller group can let a pipe pass between neighbours.
            fold.columns = width - 2;
            fold.collectors = shape(rows, 4, 23, 11);
            fold.production = shape(floor_rows, 3, 16, 11);
            fold.rise = 3;
            fields.push(fold);
        }
    }
    fields
}

struct Trial {
    graph: Rc<Graph>,
    repeated: bool,
    poses: Vec<Pose>,
    size: Point,
    field: Field,
}

fn prepare(
    data: &Extracted,
    parts: &Parts<'_>,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
    repeated: bool,
    closed: bool,
) -> Result<()> {
    let half;
    let base = if repeated {
        half = half_plan(&data.plan);
        &half
    } else {
        &data.plan
    };
    let steps = if closed {
        validate_banks(base)?;
        base.branches.clone()
    } else {
        ordered_rows(base, parts)?
    };
    let fast = steps
        .iter()
        .filter(|b| b.is_direct_drop && b.item_outputs.len() >= 4)
        .filter_map(|b| Sorter::new(b, parts.ports, parts.options))
        .any(|s| {
            parts.ports.stacked_arm_rate(
                s.arm,
                parts.options.tech_bonuses,
                Some(s.hand),
                parts.options.belt_stack_size,
                parts.speed,
            ) * 6.
                >= parts.speed
        });
    if closed {
        // Collapsing the local feedback edges changes which banks and
        // corridors can be shared. Compare their actual footprints with
        // the original supply graph before investing in routing.
        for share in [true, false] {
            let Some((projection, pairs)) = sushi::project(base, parts, share) else {
                break;
            };
            let grouped = pairs.values().any(|p| p.len() > 1);
            let result = banks::circulations(base, &projection, parts)
                .and_then(|banks| Graph::projected(data, parts, banks, Discharge::Compact, &pairs))
                .and_then(|raw| {
                    prepare_fields(data, parts, visit, base, raw, repeated, closed, fast, false)
                });
            if let Err(e) = result {
                visit(Err(e));
            }
            if !grouped {
                break;
            }
        }
    }
    let banks = if closed {
        banks::circulations(base, &steps, parts)?
    } else {
        banks::split(base, &steps, parts, true)?
    };
    // A single automatic furnace is an alternative realization of the
    // very same plan. It may need a longer input belt or block the only
    // escape for a pipe. Keep the independent realization in the search.
    let compact = if fast || closed || steps.len() == 1 {
        Discharge::Compact
    } else {
        Discharge::Full
    };
    if closed {
        let mut mixed = banks.clone();
        if furnace::share(&mut mixed.0, parts, base) > 0
            && let Ok(raw) = Graph::build(data, parts, mixed, compact)
            && let Err(e) =
                prepare_fields(data, parts, visit, base, raw, repeated, closed, fast, true)
        {
            visit(Err(e));
        }
    }
    let short = (compact == Discharge::Full
        && steps.iter().any(|b| {
            b.is_direct_drop
                && b.item_outputs.len() >= 4
                && Sorter::new(b, parts.ports, parts.options).is_some_and(|s| s.buffer.is_some())
        }))
    .then(|| banks.clone());
    let raw = Graph::build(data, parts, banks, compact)?;
    if parts.options.belt_stack_size <= 1 {
        return open_banks(&raw, base, parts, visit);
    }
    prepare_fields(data, parts, visit, base, raw, repeated, closed, fast, false)?;
    if let Some(short) = short {
        let raw = Graph::build(data, parts, short, Discharge::Short)?;
        open_banks(&raw, base, parts, visit)?;
    }
    Ok(())
}

/// Try an independent feed on the opposite edge of the filters. A
/// single-layer belt uses the actual drop positions. A stacked belt
/// must still be loaded by a qualifying hand or inventory.
fn open_banks(
    raw: &Graph,
    base: &FactoryPlan,
    parts: &Parts<'_>,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
) -> Result<()> {
    // When there are enough ordinary cells to interleave with every
    // sorter, keep the existing mixed arrangement in contention.
    let fan = raw
        .cells
        .iter()
        .filter(|c| c.primary(Partition::Products))
        .count();
    let changed = raw
        .cells
        .iter()
        .any(|c| c.high_fanout() != c.primary(Partition::Products));
    let modes: &[Partition] = if changed && fan * 2 <= raw.cells.len() {
        &[Partition::Pins, Partition::Products]
    } else {
        &[Partition::Products]
    };
    for &partition in modes {
        let Some(field) = fields(raw, false, false, false, partition)
            .into_iter()
            .next()
        else {
            continue;
        };
        open_field(raw, base, parts, visit, field)?;
    }
    Ok(())
}

fn open_field(
    raw: &Graph,
    base: &FactoryPlan,
    parts: &Parts<'_>,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
    field: Field,
) -> Result<()> {
    use bundle::Access;
    let mut pooled = false;
    for access in [
        Access::Front,
        Access::Rear,
        Access::Separate,
        Access::Facing,
    ] {
        if access == Access::Separate && !pooled {
            continue;
        }
        if access == Access::Facing
            && !raw.cells.windows(2).any(|w| {
                w[0].sources == w[1].sources
                    && w[0].a.plan.branches[0].beacon.is_none()
                    && w[0].primary(field.partition)
            })
        {
            continue;
        }
        let mut f = field;
        let extra = 2 * parts.options.pole_size().0;
        if access == Access::Front {
            f.collectors.aisle += extra;
        }
        let graph = match bundle::group(raw, base, parts, f.columns, f.packing, access) {
            Ok(g) => Rc::new(g),
            Err(e) => {
                if access != Access::Facing {
                    visit(Err(e));
                }
                continue;
            }
        };
        if f.collectors.rows > graph.cells.len() {
            continue;
        }
        pooled |= bundle::pooled(&graph);
        let rear = graph
            .cells
            .iter()
            .any(|c| c.pins.iter().any(|p| !p.out && p.face == South));
        let wet = graph.cells.iter().any(|c| c.wet);
        offer_open(&graph, f, rear && !wet, visit);
        if wet && rear && access == Access::Rear {
            // A new inlet can change which pipe corridors are needed.
            // Keep the independent layout above and verify the common
            // feed both with and without shared transmitter columns.
            let mut shared = graph.as_ref().clone();
            if sharing::inlets(&mut shared, parts) {
                offer_open(&Rc::new(shared.clone()), f, true, visit);
            }
            if sharing::supported(&mut shared, parts.options) {
                offer_open(&Rc::new(shared), f, true, visit);
            }
        }
        // Reuse the same sockets with a pole-width approach on both
        // sides. Empty strips can disappear after routing.
        if access == Access::Rear && f.packing == bundle::Packing::Narrow && rear {
            f.collectors.aisle += extra;
            offer_open(&graph, f, false, visit);
        }
    }
    Ok(())
}

fn offer_open(
    graph: &Rc<Graph>,
    f: Field,
    fit: bool,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
) {
    let place = |field: Field| {
        let (poses, size) = field.place(graph);
        Trial {
            graph: Rc::clone(graph),
            field,
            poses,
            size,
            repeated: false,
        }
    };
    let primary = place(f);
    let area = primary.area();
    visit(Ok(primary));
    if !fit {
        return;
    }
    // Select the production shelf count against the complete rectangle.
    // One more shelf can be free beside a tall bank, or stretch the
    // entire factory to fit a few very deep cells.
    let n = graph
        .cells
        .iter()
        .filter(|c| !c.primary(f.partition))
        .count();
    // Without both collector shelves, Field::place uses one common
    // arrangement. A different production count would route that same
    // arrangement again and evict a distinct compaction candidate.
    if graph.cells.len() - n < f.collectors.rows {
        return;
    }
    // Facing shelves share one aisle. A single shelf only makes sense
    // for a solitary production cell.
    let mut fitted = (n.clamp(1, 2)..=n.min(f.production.rows + 2))
        .filter(|&rows| rows != f.production.rows)
        .map(|rows| {
            let mut q = f;
            q.production.rows = rows;
            place(q)
        })
        .filter(|t| t.area() < area || n < f.production.rows)
        .collect::<Vec<_>>();
    fitted.sort_by_key(Trial::area);
    for t in fitted.into_iter().take(2) {
        visit(Ok(t));
    }
}

fn prepare_fields(
    data: &Extracted,
    parts: &Parts<'_>,
    visit: &mut impl FnMut(Result<Trial>) -> bool,
    base: &FactoryPlan,
    mut raw: Graph,
    repeated: bool,
    closed: bool,
    fast: bool,
    shared: bool,
) -> Result<()> {
    if repeated && raw.cells.len() > super::super::super::MAX_BANKS / 2 {
        return Err("成对布置超过机器组搜索预算".into());
    }
    if closed {
        let separate = !fast && !repeated && raw.cells.iter().any(|c| c.wet);
        standby(&mut raw, data, separate);
    }
    let mut groups: Vec<(usize, bundle::Packing, Rc<Graph>)> = vec![];
    for mut f in fields(&raw, closed, repeated, fast, Partition::Pins) {
        // Different aisle widths and approaches often share the exact
        // same grouping. Keep one copy until the last board is routed.
        let graph = if let Some((_, _, g)) = groups
            .iter()
            .find(|(columns, packing, _)| (*columns, *packing) == (f.columns, f.packing))
        {
            Rc::clone(g)
        } else {
            let g = match bundle::group(
                &raw,
                base,
                parts,
                f.columns,
                f.packing,
                bundle::Access::Front,
            ) {
                Ok(g) => Rc::new(g),
                Err(e) => {
                    visit(Err(e));
                    continue;
                }
            };
            groups.push((f.columns, f.packing, Rc::clone(&g)));
            g
        };
        if f.collectors.rows > graph.cells.len() {
            continue;
        }
        use feedback::Scope;
        let modes: &[Scope] = if !closed || feedback::families(&graph, Scope::Shared).is_empty() {
            &[Scope::Common]
        } else if shared {
            &[Scope::Shared, Scope::Private]
        } else {
            &[Scope::Private, Scope::Common]
        };
        for &scope in modes {
            f.routing.junctions.feedback = scope;
            if f.production.rows.is_multiple_of(2)
                && !f.side_rows
                && closed
                && f.collectors.rows >= 4
                && graph.cells.iter().any(|c| c.wet)
            {
                let pole = parts.options.pole_size().0.clamp(1, 4);
                let span = 2 * parts.options.supply_distance().floor() as i32 - pole - 1;
                let mut nested = f;
                nested.production.power = Some((pole, span));
                nested.production.gap = pole;
                nested.production.border = (pole * 2 + 2).min(f.production.border);
                nested.collectors.border = nested.production.border;
                let (poses, size) = nested.place(&graph);
                if visit(Ok(Trial {
                    graph: Rc::clone(&graph),
                    poses,
                    size,
                    field: nested,
                    repeated,
                })) {
                    return Ok(());
                }
            }
            let (poses, size) = f.place(&graph);
            if visit(Ok(Trial {
                graph: Rc::clone(&graph),
                poses,
                size,
                field: f,
                repeated,
            })) {
                return Ok(());
            }
        }
    }
    Ok(())
}

impl Trial {
    fn area(&self) -> i64 {
        let (w, h) = self.size;
        let width = if self.repeated { 2 * w + SEAM } else { w };
        i64::from(width) * i64::from(h)
    }

    // A board estimate doesn't include the cost of carrying a private
    // product and its returns across the factory. When the estimated
    // areas are within 2%, try closing the cycle locally first. Only
    // the order of trials changes, never the measured footprint.
    fn priority(&self) -> i64 {
        let local = self
            .graph
            .cells
            .iter()
            .any(|cell| !cell.a.report.mixed_loops.is_empty());
        self.area() * if local { 100 } else { 102 }
    }

    fn route(
        mut self,
        data: &Extracted,
        parts: &Parts<'_>,
        minimum: usize,
        consider: &mut impl FnMut(Result<Candidate>),
    ) {
        if self.repeated {
            repeat(
                Rc::make_mut(&mut self.graph),
                &mut self.poses,
                &mut self.size,
            );
        }
        let effort = route::Effort {
            rounds: self.field.rounds,
            rise: self.field.rise,
            distance_bias: 6,
        };
        let mut scars = vec![];
        for _ in 0..=self.field.retries {
            let result = proposal(
                &self.graph,
                data,
                parts,
                minimum,
                self.poses.clone(),
                self.size,
                effort,
                self.field.routing,
                &mut scars,
            );
            let retry = result.is_err() && !scars.is_empty();
            consider(result);
            if !retry {
                break;
            }
        }
    }
}

pub(super) fn search(
    data: &Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &Bound<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let closed = !data.plan.item_cycles().is_empty();
    let before = bound.get();
    let mut trials = vec![];
    for repeated in [true, false] {
        if repeated && !(closed && can_repeat(&data.plan, parts.speed)) {
            continue;
        }
        let mut visit = |result: Result<Trial>| {
            match result {
                Ok(t) if closed => trials.push(t),
                Ok(t) => t.route(data, parts, minimum, consider),
                Err(e) => consider(Err(e)),
            }
            bound.get() < before
        };
        if let Err(e) = prepare(data, parts, &mut visit, repeated, closed) {
            consider(Err(e));
        }
    }
    // Repetition duplicates sinks and utilities. Compare the actual
    // boards of both supply graphs before committing to either. Open
    // lines already ran in order and stopped at their first success.
    trials.sort_by_key(Trial::priority);
    for t in trials {
        t.route(data, parts, minimum, consider);
        if bound.get() < before {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_consumers_can_use_both_backs_without_splitting_the_wet_rows() {
        let (mut g, _) = super::super::tests::sample(3);
        let mut collector = g.cells[0].clone();
        collector.a.plan.branches[0].is_direct_drop = true;
        collector.a.plan.branches[0].item_outputs =
            (1..=11).map(|i| (format!("product-{i}"), 1.)).collect();
        collector.pins.resize(12, collector.pins[1]);
        let dry = g.cells[1].clone();
        let mut wet = dry.clone();
        wet.wet = true;
        g.cells = vec![
            collector.clone(),
            collector,
            dry.clone(),
            dry,
            wet.clone(),
            wet,
        ];
        g.reindex(&BTreeSet::new());
        let field = Field {
            production: shape(2, 4, 14, 8),
            ..fields(&g, true, false, false, Partition::Pins)
                .into_iter()
                .find(|f| f.side_rows)
                .unwrap()
        };
        let (poses, (w, h)) = field.place(&g);
        assert!(poses[2].y < poses[0].y && poses[3].y > poses[1].y);
        assert!(poses[4].x < poses[0].x && poses[5].x < poses[0].x);
        for (i, a) in poses.iter().enumerate() {
            let (aw, ah) = g.cells[i].size;
            assert!(a.x >= 0 && a.y >= 0 && a.x + aw <= w && a.y + ah <= h);
            for (b, c) in poses.iter().zip(&g.cells).take(i) {
                assert!(
                    a.x + aw <= b.x
                        || b.x + c.size.0 <= a.x
                        || a.y + ah <= b.y
                        || b.y + c.size.1 <= a.y
                );
            }
        }
    }
}
