//! Solve bounded integer separations for physical positions and for
//! cumulative counts. An arc u -> (v, gap) means x[v] >= x[u] + gap.
use std::collections::VecDeque;

pub(super) fn least(arcs: &[Vec<(usize, i32)>]) -> Option<Vec<i32>> {
    let count = arcs.len();
    // Queue-based Bellman-Ford from the common bound x >= 0. Every
    // improvement is necessary in any feasible layout, so the fixed point
    // minimizes all coordinates simultaneously. An improving path of
    // 'count' arcs repeats a vertex and witnesses a positive cycle.
    let mut x = vec![0i32; count];
    let mut depth = vec![0; count];
    let mut pending: VecDeque<_> = (0..count).collect();
    let mut queued = vec![true; count];
    while let Some(u) = pending.pop_front() {
        queued[u] = false;
        for &(v, delta) in &arcs[u] {
            let bound = x[u].checked_add(delta)?;
            if bound <= x[v] {
                continue;
            }
            depth[v] = depth[u] + 1;
            if depth[v] >= count {
                return None;
            }
            x[v] = bound;
            if !queued[v] {
                queued[v] = true;
                pending.push_back(v);
            }
        }
    }
    Some(x)
}
