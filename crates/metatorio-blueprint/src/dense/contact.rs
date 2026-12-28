//! Minimum-width registration of fixed-order rows with direct transfers.
use super::pack::Row;

/// Require a nonempty transfer window between intervals of possibly
/// different widths. Each right edge must extend k tiles past the
/// other interval's left edge.
pub(super) fn overlap(
    arcs: &mut [Vec<(usize, i32)>],
    (u, wa): (usize, i32),
    (v, wb): (usize, i32),
    k: i32,
) -> Option<()> {
    if !(1..=wa.min(wb)).contains(&k) {
        return None;
    }
    arcs[u].push((v, k - wb));
    arcs[v].push((u, k - wa));
    Some(())
}

/// Each contact (r, i, j, k) needs at least k common columns between
/// machine i of row r and machine j of row r+1. Positions are left edges.
pub(super) fn place(rows: &mut [Row<'_>], edges: &[(usize, usize, usize, i32)]) -> Option<i32> {
    let mut start = Vec::with_capacity(rows.len());
    let mut count = 0;
    let mut width = 0;
    for row in rows.iter() {
        let w = row.node.footprint.0;
        if w <= 0 || row.x.is_empty() {
            return None;
        }
        start.push(count);
        count += row.x.len();
        width = width.max(w.checked_mul(i32::try_from(row.x.len()).ok()?)?);
    }
    if edges.is_empty() {
        for row in rows {
            for (i, x) in row.x.iter_mut().enumerate() {
                *x = i as i32 * row.node.footprint.0;
            }
        }
        return Some(width);
    }

    // Arcs mean x[v] >= x[u] + delta. Row neighbours are collision
    // constraints. A contact requires the right edge of EACH machine to
    // extend k tiles beyond the left edge of the other.
    let mut arcs = vec![Vec::new(); count];
    for (r, row) in rows.iter().enumerate() {
        for i in 1..row.x.len() {
            let v = start[r] + i;
            arcs[v - 1].push((v, row.node.footprint.0));
        }
    }
    for &(r, i, j, k) in edges {
        let a = rows.get(r)?;
        let b = rows.get(r + 1)?;
        let (wa, wb) = (a.node.footprint.0, b.node.footprint.0);
        if i >= a.x.len() || j >= b.x.len() {
            return None;
        }
        let (u, v) = (start[r] + i, start[r + 1] + j);
        overlap(&mut arcs, (u, wa), (v, wb), k)?;
    }

    let x = super::constraints::least(&arcs)?;
    for (r, row) in rows.iter().enumerate() {
        let last = start[r] + row.x.len() - 1;
        width = width.max(x[last].checked_add(row.node.footprint.0)?);
    }
    for (row, offset) in rows.iter_mut().zip(start) {
        let end = offset + row.x.len();
        row.x.copy_from_slice(&x[offset..end]);
    }
    Some(width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::demand::Node;

    fn node(width: i32) -> Node {
        Node {
            activity: None,
            recipe: String::new(),
            recipe_quality: String::new(),
            machine: String::new(),
            machine_quality: String::new(),
            is_furnace: false,
            is_direct_drop: false,
            catalyst_items: vec![],
            footprint: (width, 3),
            exact_machines: 1.,
            machine_count: 1,
            machine_modules: vec![],
            fluid_inputs: vec![],
            inputs: vec![],
            outputs: vec![],
        }
    }

    fn row(node: &Node, n: usize) -> Row<'_> {
        Row {
            node,
            share: 1.,
            x: vec![-1; n],
            y: 0,
        }
    }

    #[test]
    fn three_to_two_fits_the_widest_flush_row() {
        let machine = node(3);
        let mut rows = [row(&machine, 3), row(&machine, 2)];
        let edges = [(0, 0, 0, 1), (0, 1, 0, 1), (0, 1, 1, 1), (0, 2, 1, 1)];
        assert_eq!(place(&mut rows, &edges), Some(9));
        assert_eq!(rows[0].x, [0, 3, 6]);
        assert_eq!(rows[1].x, [1, 4]);
    }

    #[test]
    fn downstream_positions_propagate_back_through_several_rows() {
        let (a, b) = (node(3), node(4));
        let mut rows = [row(&a, 2), row(&b, 1), row(&a, 2)];
        let edges = [(0, 0, 0, 3), (1, 0, 1, 3)];
        assert_eq!(place(&mut rows, &edges), Some(8));
        assert_eq!(rows[0].x, [2, 5]);
        assert_eq!(rows[1].x, [2]);
        assert_eq!(rows[2].x, [0, 3]);
    }

    #[test]
    fn reject_crossed_transfers_and_excessive_overlap_without_changing_rows() {
        let machine = node(3);
        let mut rows = [row(&machine, 2), row(&machine, 2)];
        assert_eq!(place(&mut rows, &[(0, 0, 1, 1), (0, 1, 0, 1)]), None);
        assert_eq!(place(&mut rows, &[(0, 0, 0, 2), (0, 1, 0, 2)]), None);
        assert_eq!(place(&mut rows, &[(0, 0, 0, 4)]), None);
        assert!(rows.iter().all(|r| r.x == [-1, -1]));
    }
}
