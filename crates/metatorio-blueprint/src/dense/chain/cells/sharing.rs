//! Reflect compatible production cells across a common edge. Two
//! receiver banks can share beacons. Other banks can share one edge
//! belt for supply or collection if their physical cuts coincide.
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
        && (!outer
            || !c.sources.windows(2).all(|s| s[0] == s[1])
            || !c
                .a
                .report
                .branch_layouts
                .windows(2)
                .all(|p| p[0].x_start == p[1].x_start && p[0].x_end == p[1].x_end))
        || !c.a.report.metered_inputs.is_empty()
        || !c.wires.is_empty()
        || c.pins
            .iter()
            .any(|p| p.face != North && !(outer && p.out && p.face == South))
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
// shared belt. In both cases only the redundant physical devices are
// removed. Keep the two loadouts, machine ids and receiver audits.
enum Common<'a> {
    Beacons(&'a Face),
    Line(Edge),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edge {
    Intake,
    Discharge,
}

impl Edge {
    fn offset(self, c: &Cell) -> i32 {
        match self {
            Self::Intake => 0,
            Self::Discharge => c.size.0 - 1,
        }
    }
    fn output(self) -> bool {
        self == Self::Discharge
    }
    fn direction(self) -> Direction {
        match self {
            Self::Intake => South,
            Self::Discharge => North,
        }
    }
}

fn opposite(l: &Cell, r: &Cell, common: Common<'_>) -> Option<Cell> {
    if !l.wires.is_empty()
        || !r.wires.is_empty()
        || matches!(common, Common::Line(_)) && (l.sources.len() != 1 || r.sources.len() != 1)
    {
        return None;
    }
    let mut cell = l.clone();
    let offset = l.sources.len();
    let mut grid = r.a.grid.clone();
    let dy = l.origin.1 - r.origin.1;
    let (axis, ids) = match common {
        Common::Beacons(face) => {
            let axis = face.x + r.origin.0 + r.size.0 - 1;
            cell.size.0 += r.size.0 - face.width;
            cell.pins.extend(r.pins.iter().map(|p| Pin {
                branch: offset + p.branch,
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
        Common::Line(edge) => {
            let right = r.origin.0 + edge.offset(r);
            let axis = l.origin.0 + edge.offset(l) + right;
            // On the intake the new row lies to the left. On the
            // discharge it lies to the right. Keep one shared pin and
            // reflect every independent pin, even for unequal widths.
            let out = edge.output();
            let other = r.pins.iter().find(|p| p.out == out)?;
            let kept = cell.pins.iter_mut().find(|p| p.out == out)?;
            if kept.net != other.net {
                return None;
            }
            kept.rate += other.rate;
            let extra = r.size.0 - 1;
            if !out {
                cell.origin.0 -= extra;
                for p in &mut cell.pins {
                    p.offset += extra;
                }
            }
            cell.size.0 += extra;
            let zero = axis - r.origin.0 - cell.origin.0;
            cell.pins
                .extend(r.pins.iter().filter(|p| p.out != out).map(|p| Pin {
                    branch: 1,
                    offset: zero - p.offset,
                    ..*p
                }));
            (
                axis,
                grid.retain_unwired(|e| e.position.x.floor() as i32 != right),
            )
        }
    };
    grid.reflect_columns(axis);
    let shift = cell.a.grid.stamp(&grid, 0, dy).ok()?;
    for &(old, w, h) in &r.a.machines {
        let id = ids[old as usize];
        if id != 0 {
            cell.a.machines.push((shift + id, w, h));
        } else if matches!(common, Common::Line(_)) {
            return None;
        }
    }
    let mut removed = r.a.grid.entities.len().checked_sub(grid.entities.len())?;
    for (j, row) in r.a.report.branch_layouts.iter().enumerate() {
        let (lo, hi) = row.machine_rows?;
        record(
            &mut cell.a,
            &r.a.plan.branches[j],
            axis - row.x_end,
            lo + dy,
            hi + dy,
        );
        let retained = match common {
            Common::Beacons(_) => {
                let loss = removed.min(row.beacon_count);
                removed -= loss;
                row.beacon_count - loss
            }
            Common::Line(_) => row.beacon_count,
        };
        cell.a.report.branch_layouts[offset + j].beacon_count = retained;
        cell.a.report.total_beacons += retained;
    }
    if matches!(common, Common::Beacons(_)) && removed > 0 {
        return None;
    }
    for mut audit in r.a.report.beacon_adjustments.clone() {
        for p in &mut audit.receivers {
            p.branch += offset;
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
        !c.sources.is_empty()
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
                // A rear discharge must still reach the back of
                // the joined cell after the reflection.
                || l.size.1!=r.size.1 && l.pins.iter().chain(&r.pins).any(|p|p.face==South)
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
/// to the last inserter. A gap, a hood or an unrelated tile prevents
/// treating it as a replaceable edge.
fn line(c: &Cell, spec: &BeltSpec, edge: Edge) -> Option<i32> {
    let [b] = c.a.plan.branches.as_slice() else {
        return None;
    };
    if b.is_direct_drop
        || !c.a.report.metered_inputs.is_empty()
        || match edge {
            Edge::Intake => b.item_inputs.len() != 1,
            Edge::Discharge => b.is_spoil_buffer || b.item_outputs.len() != 1,
        }
        || !b.catalyst_items.is_empty()
    {
        return None;
    }
    let x = c.origin.0 + edge.offset(c);
    let mut len = 0;
    for i in 0..c.size.1 {
        if let Some(e) = c.a.grid.entity_at(x, c.origin.1 + i) {
            if len != i
                || e.name != spec.belt_name
                || e.direction != Some(edge.direction().as_u8())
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
    if [a, b].iter().any(|c| {
        c.a.plan
            .branches
            .first()
            .is_none_or(|b| !b.item_outputs.is_empty() || b.fluid_outputs.is_empty())
    }) || a.sources != b.sources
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
    if line(a, spec, Edge::Intake)? >= line(b, spec, Edge::Intake)? {
        opposite(a, b, Common::Line(Edge::Intake))
    } else {
        opposite(b, a, Common::Line(Edge::Intake))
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

// Expose exactly one replaceable pin on the chosen edge. Other
// contacts must be independent and stay with their own row.
fn contact(c: &Cell, edge: Edge) -> Option<&Pin> {
    if c.wet
        || c.sources.len() != 1
        || !c.wires.is_empty()
        || c.a.report.total_beacons != 0
        || c.pins.len() < 2
        || c.pins
            .iter()
            .any(|p| p.face != North || (p.out == edge.output()) != (p.offset == edge.offset(c)))
    {
        return None;
    }
    let mut pins = c.pins.iter().filter(|p| p.out == edge.output());
    let pin = pins.next()?;
    pins.next().is_none().then_some(pin)
}

/// Pair by physical cut, never just by item. A shared inlet may serve
/// distinct recipes. A shared discharge may collect several branches
/// of the same product without a second external merge.
fn facing(g: &Graph, parts: &Parts<'_>, edge: Edge) -> Option<Graph> {
    let spec = parts.options.effective_belt_spec();
    let mut groups: BTreeMap<usize, Vec<(i32, usize, f64)>> = BTreeMap::new();
    for (i, c) in g.cells.iter().enumerate() {
        let Some(p) = contact(c, edge) else {
            continue;
        };
        let net = &g.nets[p.net];
        let eligible = match edge {
            Edge::Intake => {
                net.imports > EPS
                    && net.sources.is_empty()
                    && !net.has_tail()
                    && net.first_pick.is_none()
            }
            Edge::Discharge => net.imports <= EPS && !net.relief_only() && net.pair.is_none(),
        };
        if !eligible || parts.ports.spoil_ticks(&net.item).is_some() {
            continue;
        }
        if let Some(height) = line(c, &spec, edge) {
            groups.entry(p.net).or_default().push((height, i, p.rate));
        }
    }
    let mut pairs = vec![];
    for (net, mut rows) in groups {
        // A paired inlet owns one lane. For a collector retain the
        // single-lane bound already used to allocate the internal cut.
        let capacity = if edge.output() || g.nets[net].pair.is_some() {
            parts.speed * 0.5
        } else {
            parts.speed
        };
        // Keep the longer edge. Similar lengths avoid replacing one
        // belt column with a much larger unused rectangle.
        rows.sort_by_key(|&(height, i, _)| (height, i));
        while let Some((h, i, rate)) = rows.pop() {
            let Some(j) = rows
                .iter()
                .rposition(|&(other, _, load)| 2 * other >= h && rate + load <= capacity + EPS)
            else {
                continue;
            };
            let (_, k, _) = rows.remove(j);
            if let Some(joined) = opposite(&g.cells[i], &g.cells[k], Common::Line(edge)) {
                pairs.push((i, k, joined));
            }
        }
    }
    if pairs.is_empty() {
        return None;
    }
    let mut graph = g.clone();
    let mut consumed = BTreeSet::new();
    for (i, j, cell) in pairs {
        graph.cells[i] = cell;
        consumed.insert(j);
    }
    collapse(&mut graph, consumed);
    Some(graph)
}

pub(super) fn facing_inputs(g: &Graph, parts: &Parts<'_>) -> Option<Graph> {
    facing(g, parts, Edge::Intake)
}

pub(super) fn facing_outputs(g: &Graph, parts: &Parts<'_>) -> Option<Graph> {
    facing(g, parts, Edge::Discharge)
}
