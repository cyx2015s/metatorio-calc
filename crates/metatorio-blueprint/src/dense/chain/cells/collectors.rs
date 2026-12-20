//! Layout for production chains with multi-product discharge. A material
//! cut fixes capacity, not coordinates. The wide side of the field is
//! formed by local sorters. Ordinary machines are packed by affinity
//! (including shared pipes) and all connections are made afterwards.
use super::*;
use crate::layout::sorting::Sorter;
use std::cell::Cell as Bound;

impl Cell {
    pub(super) fn high_fanout(&self) -> bool {
        self.pins.len() >= 11 && self.a.plan.branches[0].is_direct_drop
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
    let seam = 8;
    let offset = w + seam;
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

#[derive(Clone, Copy)]
struct Field {
    collectors: arrange::Shape,
    production: arrange::Shape,
    columns: usize,
    seam: i32,
    packing: bundle::Packing,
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
            c.high_fanout()
        });
        let gravity = FLUID_WEIGHT + i32::from(self.routing.pipes_first);
        if banks.len() < outer.rows || factory.len() < inner.rows {
            return arrange::place(g, outer, gravity);
        }
        let mut sub = Graph {
            cells: factory.iter().map(|&i| g.cells[i].clone()).collect(),
            nets: g.nets.clone(),
        };
        sub.reindex(&BTreeSet::new());
        let (some, (w, h)) = arrange::place(&sub, inner, gravity);
        let mut poses = vec![Pose::default(); g.cells.len()];
        for (&i, p) in factory.iter().zip(some) {
            poses[i] = p;
        }
        let mut top = outer.border;
        let mut right = 0;
        // Stagger the paired faces so opposite sorters share an aisle.
        for row in 0..outer.rows {
            let ids = &banks[row * banks.len() / outer.rows..(row + 1) * banks.len() / outer.rows];
            let height = ids.iter().map(|&i| g.cells[i].size.1).max().unwrap();
            let mut x = w + self.seam;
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
            right = right.max(x - outer.gap);
            top += height + if flip { outer.aisle } else { outer.gap };
        }
        let high = top - outer.gap + outer.border;
        for i in factory {
            poses[i].y += (high - h).max(0) / 2;
        }
        for i in banks {
            poses[i].y += (h - high).max(0) / 2;
        }
        (poses, (right + outer.border, high.max(h)))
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
fn fields(g: &Graph, closed: bool, repeat: bool, fast: bool) -> Vec<Field> {
    let fan = g.cells.iter().filter(|c| c.high_fanout()).count();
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
        collectors: shape(rows, 4, 19, 10),
        production: shape(floor_rows, 3, 14, 10),
        columns,
        seam: 2,
        packing: if narrow {
            bundle::Packing::Narrow
        } else {
            bundle::Packing::Full
        },
        routing: Routing {
            pipes_first: repeat,
            junctions: connect::Routing {
                collectors: true,
                circulate: closed,
                clearance: if closed || bulk { 2 } else { 0 },
                straight: closed,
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
    if closed && !bulk && fan >= 16 {
        fields.push(folded(f, fan, ordinary, wet, paired));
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
        let width = g
            .cells
            .iter()
            .map(|c| c.pins.len().saturating_sub(1))
            .max()
            .unwrap_or_default()
            .max(3);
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

fn search_part(
    data: &Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &Bound<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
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
    let banks = if closed {
        banks::circulations(base, &steps, parts)?
    } else {
        banks::split(base, &steps, parts, true)?
    };
    let mut raw = Graph::build(data, parts, banks, fast || closed || steps.len() == 1)?;
    if repeated && raw.cells.len() > super::super::super::MAX_BANKS / 2 {
        return Err("成对布置超过机器组搜索预算".into());
    }
    if closed {
        let separate = !fast && !repeated && raw.cells.iter().any(|c| c.wet);
        standby(&mut raw, data, separate);
    }
    let before = bound.get();
    for f in fields(&raw, closed, repeated, fast) {
        let mut g = match bundle::group(&raw, base, parts, f.columns, f.packing) {
            Ok(g) => g,
            Err(e) => {
                consider(Err(e));
                continue;
            }
        };
        if f.collectors.rows > g.cells.len() {
            continue;
        }
        let (mut poses, mut size) = f.place(&g);
        if repeated {
            repeat(&mut g, &mut poses, &mut size);
        }
        let effort = route::Effort {
            rounds: f.rounds,
            rise: f.rise,
            distance_bias: 6,
        };
        let mut scars = vec![];
        for _ in 0..=f.retries {
            let result = proposal(
                &g,
                data,
                parts,
                minimum,
                poses.clone(),
                size,
                effort,
                f.routing,
                &mut scars,
            );
            let retry = result.is_err() && !scars.is_empty();
            consider(result);
            if !retry {
                break;
            }
        }
        if bound.get() < before {
            break;
        }
    }
    Ok(())
}

pub(super) fn search(
    data: &Extracted,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &Bound<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let closed = !data.plan.item_cycles().is_empty();
    if closed && can_repeat(&data.plan, parts.speed) {
        let before = bound.get();
        if let Err(e) = search_part(data, parts, minimum, bound, consider, true, true) {
            consider(Err(e));
        }
        if bound.get() < before {
            return;
        }
    }
    if let Err(e) = search_part(data, parts, minimum, bound, consider, false, closed) {
        consider(Err(e));
    }
}
