//! Reflect compatible production cells across a common edge. Two
//! receiver banks can use the same beacons. Parallel solid-to-fluid
//! converters can instead draw from one existing supply belt.
use super::*;

struct Face {
    x: i32,
    width: i32,
    tower: String,
    quality: Option<String>,
    modules: Vec<crate::schema::InsertPlan>,
    rows: BTreeSet<i32>,
    height: i32,
}

fn face(c: &Cell, outer: bool) -> Option<Face> {
    if c.sources.len() != 1
        || !c.a.report.metered_inputs.is_empty()
        || !c.wires.is_empty()
        || c.pins.iter().any(|p| p.face != North)
    {
        return None;
    }
    let b = &c.a.plan.branches[0];
    if b.is_direct_drop {
        return None;
    }
    let bc = b.beacon.as_ref()?;
    let template = c.a.grid.entities.iter().find(|e| e.name == bc.beacon)?;
    let geo = bc.geometry?;
    let (tw, th) = geo.beacon_size;
    let x = c.origin.0 + c.size.0 - tw;
    let mut rows = BTreeSet::new();
    for e in c.a.grid.entities.iter().filter(|e| e.name == bc.beacon) {
        let (u, v, _, _) = crate::verify::top_left(e, geo.beacon_size);
        if outer && u != x && geo.dual_sided && u == c.origin.0 {
            continue;
        }
        if u != x
            || e.quality != template.quality
            || e.items != template.items
            || e.control_behavior.is_some()
        {
            return None;
        }
        rows.insert(v - c.origin.1);
    }
    if rows.is_empty() {
        return None;
    }
    Some(Face {
        x,
        width: tw,
        tower: bc.beacon.clone(),
        quality: template.quality.clone(),
        modules: template.items.clone(),
        rows,
        height: th,
    })
}

// The outer edge can hold a column of transmitters, or just the
// inlet belt. In both cases only the redundant physical devices are
// removed. Keep the two loadouts, machine ids and receiver audits.
enum Common<'a> {
    Beacons(&'a Face),
    Feed,
}

fn opposite(l: &Cell, r: &Cell, common: Common<'_>) -> Option<Cell> {
    if !l.wires.is_empty() || !r.wires.is_empty() || l.sources.len() != 1 || r.sources.len() != 1 {
        return None;
    }
    let mut cell = l.clone();
    let [row] = r.a.report.branch_layouts.as_slice() else {
        return None;
    };
    let mut grid = r.a.grid.clone();
    let dy = l.origin.1 - r.origin.1;
    let (axis, ids) = match common {
        Common::Beacons(face) => {
            let axis = face.x + r.origin.0 + r.size.0 - 1;
            cell.size.0 += r.size.0 - face.width;
            cell.pins.extend(r.pins.iter().map(|p| Pin {
                branch: 1,
                offset: cell.size.0 - 1 - p.offset,
                ..*p
            }));
            let right = r.origin.0 + r.size.0 - face.width;
            (
                axis,
                grid.retain_unwired(|e| {
                    e.name != face.tower
                        || crate::verify::top_left(e, (face.width, face.height)).0 != right
                }),
            )
        }
        Common::Feed => {
            let axis = l.origin.0 + r.origin.0;
            cell.origin.0 -= r.size.0 - 1;
            cell.size.0 += r.size.0 - 1;
            cell.pins[0].offset = r.size.0 - 1;
            cell.pins[0].rate += r.pins[0].rate;
            (
                axis,
                grid.retain_unwired(|e| e.position.x.floor() as i32 != r.origin.0),
            )
        }
    };
    grid.reflect_columns(axis);
    let shift = cell.a.grid.stamp(&grid, 0, dy).ok()?;
    for &(old, w, h) in &r.a.machines {
        let id = ids[old as usize];
        if id != 0 {
            cell.a.machines.push((shift + id, w, h));
        } else if matches!(common, Common::Feed) {
            return None;
        }
    }
    let (lo, hi) = row.machine_rows?;
    record(
        &mut cell.a,
        &r.a.plan.branches[0],
        axis - row.x_end,
        lo + dy,
        hi + dy,
    );
    let removed = r.a.grid.entities.len().checked_sub(grid.entities.len())?;
    let retained = match common {
        Common::Beacons(_) => row.beacon_count.checked_sub(removed)?,
        Common::Feed => row.beacon_count,
    };
    cell.a.report.branch_layouts[1].beacon_count = retained;
    cell.a.report.total_beacons += retained;
    for mut audit in r.a.report.beacon_adjustments.clone() {
        for p in &mut audit.receivers {
            p.branch += 1;
        }
        cell.a.report.beacon_adjustments.push(audit);
    }
    cell.sources.extend_from_slice(&r.sources);
    cell.size.1 = cell.size.1.max(r.size.1);
    cell.wet |= r.wet;
    Some(cell)
}

pub(super) fn share(g: &mut Graph, span: i32) -> bool {
    pair(g, span, false, |_| true)
}

pub(super) fn supported(g: &mut Graph, options: &LayoutOptions) -> bool {
    pair(g, i32::MAX, false, |c| {
        super::super::super::power::accessible(&c.a, options)
    })
}

/// On a sandwich, the two inner columns can coincide while the
/// outer transmitters must stay with their original receivers.
pub(super) fn sandwich(g: &Graph, options: &LayoutOptions) -> Option<Graph> {
    if !g.cells.iter().any(|c| {
        c.sources.len() == 1
            && c.a
                .plan
                .branches
                .first()
                .and_then(|b| b.beacon.as_ref())
                .and_then(|b| b.geometry)
                .is_some_and(|geo| geo.dual_sided)
    }) {
        return None;
    }
    let mut joined = g.clone();
    pair(&mut joined, i32::MAX, true, |c| {
        super::super::super::power::accessible(&c.a, options)
    })
    .then_some(joined)
}

fn pair(g: &mut Graph, span: i32, outer: bool, accepts: impl Fn(&Cell) -> bool) -> bool {
    let mut faces = g
        .cells
        .iter()
        .map(|c| {
            if c.size.1 <= span {
                face(c, outer)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    let mut options = vec![];
    for (i, l) in g.cells.iter().enumerate() {
        let Some(a) = &faces[i] else { continue };
        for (j, r) in g.cells.iter().enumerate() {
            if i == j {
                continue;
            }
            let Some(b) = &faces[j] else { continue };
            if a.width != b.width
                || a.height != b.height
                || a.tower != b.tower
                || a.quality != b.quality
                || a.modules != b.modules
                || !b.rows.is_subset(&a.rows)
            {
                continue;
            }
            let area = l.size.0 * l.size.1 + r.size.0 * r.size.1
                - (l.size.0 + r.size.0 - a.width) * l.size.1.max(r.size.1);
            if area <= 0 {
                continue;
            }
            let overlap = l
                .pins
                .iter()
                .filter(|p| r.pins.iter().any(|u| u.net == p.net))
                .count() as i32;
            let benefit = (
                area + overlap * 32 + i32::from(l.sources == r.sources) * 12,
                -i.abs_diff(j).cast_signed(),
            );
            options.push((std::cmp::Reverse(benefit), i, j));
        }
    }
    options.sort_unstable();
    let mut consumed = BTreeSet::new();
    for (_, i, j) in options {
        if let (Some(a), Some(_)) = (&faces[i], &faces[j])
            && let Some(cell) = opposite(&g.cells[i], &g.cells[j], Common::Beacons(a))
            && accepts(&cell)
        {
            g.cells[i] = cell;
            consumed.insert(j);
            faces[i] = None;
            faces[j] = None;
        }
    }
    collapse(g, consumed)
}

fn collapse(g: &mut Graph, consumed: BTreeSet<usize>) -> bool {
    if consumed.is_empty() {
        return false;
    }
    g.cells = std::mem::take(&mut g.cells)
        .into_iter()
        .enumerate()
        .filter_map(|(i, c)| (!consumed.contains(&i)).then_some(c))
        .collect();
    g.reindex(&BTreeSet::new());
    true
}
/// The whole exposed column must be a plain, uninstrumented belt up
/// to the last pickup. A gap, a hood or an unrelated tile prevents
/// treating it as a replaceable edge.
fn feed(c: &Cell, spec: &BeltSpec) -> Option<i32> {
    let [b] = c.a.plan.branches.as_slice() else {
        return None;
    };
    if b.is_direct_drop
        || !c.a.report.metered_inputs.is_empty()
        || b.item_inputs.len() != 1
        || !b.item_outputs.is_empty()
        || b.fluid_outputs.is_empty()
        || !b.catalyst_items.is_empty()
    {
        return None;
    }
    let mut len = 0;
    for i in 0..c.size.1 {
        if let Some(e) = c.a.grid.entity_at(c.origin.0, c.origin.1 + i) {
            if len != i
                || e.name != spec.belt_name
                || e.direction != Some(South.as_u8())
                || e.control_behavior.is_some()
            {
                return None;
            }
            len += 1;
        }
    }
    (len > 0).then_some(len)
}

fn joined_feed(g: &Graph, i: usize, parts: &Parts<'_>, spec: &BeltSpec) -> Option<Cell> {
    let (a, b) = (&g.cells[i], &g.cells[i + 1]);
    let ([p], [q]) = (a.pins.as_slice(), b.pins.as_slice()) else {
        return None;
    };
    if a.sources != b.sources
        || p.net != q.net
        || p.rate + q.rate > 0.5 * parts.speed + EPS
        || [p, q]
            .iter()
            .any(|pin| pin.out || pin.face != North || pin.offset != 0)
    {
        return None;
    }
    let net = &g.nets[p.net];
    // A shared pin has no individual quota. Only combine the final
    // productive sinks, behind the small metered branches. The pair
    // attribute joins boundary lanes and never identifies this cut.
    if net.first_pick.is_some()
        || net.standby.is_some()
        || parts.ports.spoil_ticks(&net.item).is_some()
        || net.sinks.iter().any(|&j| {
            j != i
                && j != i + 1
                && g.cells[j]
                    .pins
                    .iter()
                    .any(|t| !t.out && t.net == p.net && t.rate + EPS >= p.rate.min(q.rate))
        })
    {
        return None;
    }
    if feed(a, spec)? >= feed(b, spec)? {
        opposite(a, b, Common::Feed)
    } else {
        opposite(b, a, Common::Feed)
    }
}

/// Adjacent parts of one solved operation have the same equipment
/// and fluid duties. Face their pickup arms across the longer inlet.
pub(super) fn inlets(g: &mut Graph, parts: &Parts<'_>) -> bool {
    let spec = parts.options.effective_belt_spec();
    let mut consumed = BTreeSet::new();
    for i in 0..g.cells.len().saturating_sub(1) {
        if !consumed.contains(&i)
            && let Some(cell) = joined_feed(g, i, parts, &spec)
        {
            g.cells[i] = cell;
            consumed.insert(i + 1);
        }
    }
    collapse(g, consumed)
}
