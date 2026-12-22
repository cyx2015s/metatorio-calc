//! Place compatible production faces on opposite sides of one line
//! of beacons. A receiver may gain coverage, but cannot lose a tower
//! from the solution that made its original cell feasible.
use super::*;

struct Face {
    x: i32,
    width: i32,
    tower: String,
    rows: BTreeSet<i32>,
    height: i32,
}

fn face(c: &Cell) -> Option<Face> {
    if c.sources.len() != 1 || c.pins.iter().any(|p| p.face != North) {
        return None;
    }
    let b = &c.a.plan.branches[0];
    let bc = b.beacon.as_ref()?;
    let geo = bc.geometry?;
    let (tw, th) = geo.beacon_size;
    let x = c.origin.0 + c.size.0 - tw;
    let mut rows = BTreeSet::new();
    for e in c.a.grid.entities.iter().filter(|e| e.name == bc.beacon) {
        let (u, v, _, _) = crate::verify::top_left(e, geo.beacon_size);
        if u != x {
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
        rows,
        height: th,
    })
}

fn join(l: &Cell, r: &Cell, a: &Face, b: &Face) -> Option<Cell> {
    let mut cell = l.clone();
    let row = &r.a.report.branch_layouts[0];
    let mut grid = r.a.grid.clone();
    let axis = 2 * r.origin.0 + r.size.0 - 1;
    let dx = a.x - r.origin.0;
    let dy = l.origin.1 - r.origin.1;
    let ids = grid.retain_unwired(|e| e.name != b.tower);
    grid.reflect_columns(axis);
    let shift = cell.a.grid.stamp(&grid, dx, dy).ok()?;
    for &(old, w, h) in &r.a.machines {
        let id = ids[old as usize];
        if id != 0 {
            cell.a.machines.push((shift + id, w, h));
        }
    }
    let (lo, hi) = row.machine_rows?;
    record(
        &mut cell.a,
        &r.a.plan.branches[0],
        axis - row.x_end + dx,
        lo + dy,
        hi + dy,
    );
    for mut audit in r.a.report.beacon_adjustments.clone() {
        for p in &mut audit.receivers {
            p.branch += 1;
        }
        cell.a.report.beacon_adjustments.push(audit);
    }
    cell.sources.extend_from_slice(&r.sources);
    cell.size.0 += r.size.0 - a.width;
    cell.size.1 = cell.size.1.max(r.size.1);
    cell.wet |= r.wet;
    cell.pins.extend(r.pins.iter().map(|p| Pin {
        branch: 1,
        offset: cell.size.0 - 1 - p.offset,
        ..*p
    }));
    Some(cell)
}

pub(super) fn share(g: &mut Graph, span: i32) -> bool {
    pair(g, span, |_| true)
}

pub(super) fn supported(g: &mut Graph, options: &LayoutOptions) -> bool {
    pair(g, i32::MAX, |c| {
        super::super::super::power::accessible(&c.a, options)
    })
}

fn pair(g: &mut Graph, span: i32, accepts: impl Fn(&Cell) -> bool) -> bool {
    let mut faces = g
        .cells
        .iter()
        .map(|c| if c.size.1 <= span { face(c) } else { None })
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
        if let (Some(a), Some(b)) = (&faces[i], &faces[j])
            && let Some(cell) = join(&g.cells[i], &g.cells[j], a, b)
            && accepts(&cell)
        {
            g.cells[i] = cell;
            consumed.insert(j);
            faces[i] = None;
            faces[j] = None;
        }
    }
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
