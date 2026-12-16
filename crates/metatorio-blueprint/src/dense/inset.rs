//! Project the actual outline of the two belt networks onto each independent
//! production block. A block is rigid only across its direct transfers. A
//! shared belt constrains each pickup/drop separately, not the two row ends.
use super::{manifold::Side, pack::Design};
use crate::{BeltSpec, layout::GridBuilder, schema::Direction};
use std::collections::HashMap;

// Coordinates of the two mouths and the tiles freed between them.
pub(super) type Tunnels = HashMap<(i32, i32), Option<&'static str>>;

pub(super) struct Fit {
    pub width: i32,
    pub rows: Vec<i32>,
    pub arms: Vec<i32>,
    pub tips: Vec<i32>,
    pub tunnels: Tunnels,
}

impl Fit {
    pub fn separate(d: &Design<'_>, left: i32, right: i32) -> Self {
        Self {
            width: left + d.width + right,
            rows: vec![left; d.rows.len()],
            arms: vec![left; d.arms.len()],
            tips: d.belts.iter().map(|(p, _)| left + p.tip).collect(),
            tunnels: Tunnels::new(),
        }
    }
}

struct Bypass {
    row: usize,
    x: i32,
    north: bool,
}

struct Profile {
    // Depth of the deepest occupied cell measured inwards from this edge.
    depth: Vec<i32>,
    // On a tap, ordinary horizontal belt tiles may serve an arm directly.
    contact: Vec<i32>,
    bypasses: Vec<Bypass>,
}

impl Profile {
    fn trace(d: &Design<'_>, side: &Side<'_>, output: bool, spec: &BeltSpec) -> Option<Self> {
        let mut depth = vec![0; d.height as usize];
        let mut contact = depth.clone();
        let mut bypasses = vec![];
        if side.width > 0 {
            let mut grid = GridBuilder::new();
            side.place(&mut grid, spec, if output { 0 } else { side.width })
                .ok()?;
            let mut starts = vec![None; depth.len()];
            for (i, r) in d.rows.iter().enumerate() {
                starts[r.y as usize] = Some(i);
            }
            let mut freed = std::collections::HashSet::new();
            // Only tunnel through a straight, single-direction run. Keep
            // both mouths outside the machine and the entry's rear feed
            // intact. Never bridge a turn, splitter or existing underground.
            let mut tiles: Vec<_> = grid.belt_obstacles().collect();
            tiles.sort_unstable_by_key(|((x, y), _)| (*x, *y));
            for &((x, y), e) in &tiles {
                let Some(i) = starts[y as usize] else {
                    continue;
                };
                let h = d.rows[i].node.footprint.1;
                if h + 1 > spec.max_underground_span() {
                    continue;
                }
                let dir = e?.direction?;
                let north = dir == Direction::North.as_u8();
                if !north && dir != Direction::South.as_u8() {
                    continue;
                }
                let up = if north { y + h + 1 } else { y - 2 };
                if !(y - 1..=y + h).chain([up]).all(|v| {
                    grid.entity_at(x, v)
                        .is_some_and(|e| e.name == spec.belt_name && e.direction == Some(dir))
                }) {
                    continue;
                }
                // There must be a separate mouth on each side even for
                // two consecutive machines joined by direct transfer.
                if freed.contains(&(x, y - 2)) || freed.contains(&(x, y + h + 1)) {
                    continue;
                }
                for v in y..y + h {
                    freed.insert((x, v));
                }
                bypasses.push(Bypass { row: i, x, north });
            }
            for ((x, y), e) in tiles {
                let y = y as usize;
                let n = if output { side.width - x } else { x + 1 };
                if freed.contains(&(x, y as i32)) {
                    continue;
                }
                depth[y] = depth[y].max(n);
                if !e.is_some_and(|e| {
                    e.name == spec.belt_name && e.direction == Some(Direction::East.as_u8())
                }) {
                    contact[y] = contact[y].max(n);
                }
            }
        }
        Some(Self {
            depth,
            contact,
            bypasses,
        })
    }

    fn apply(&self, fit: &mut Fit, d: &Design<'_>, edge: i32) {
        for bypass in &self.bypasses {
            let r = &d.rows[bypass.row];
            let x = edge + bypass.x;
            let dx = fit.rows[bypass.row];
            let (w, h) = r.node.footprint;
            if !r.x.iter().any(|a| (dx + a..dx + a + w).contains(&x)) {
                continue;
            }
            let (a, b) = (r.y - 1, r.y + h);
            let (entry, exit) = if bypass.north { (b, a) } else { (a, b) };
            fit.tunnels.insert((x, entry), Some("input"));
            fit.tunnels.insert((x, exit), Some("output"));
            for y in r.y..r.y + h {
                fit.tunnels.insert((x, y), None);
            }
        }
    }
}

/// Every range contributes a lower bound on the space needed to the
/// left and right of its local origin. Their sum is the exact width for
/// this block under these profiles. Different blocks may choose different
/// origins, even when they take items from the same physical belt.
pub(super) fn compact(
    d: &Design<'_>,
    inputs: &Side<'_>,
    outputs: &Side<'_>,
    spec: &BeltSpec,
) -> Option<Fit> {
    if inputs.width + outputs.width == 0 {
        return None;
    }
    let left = Profile::trace(d, inputs, false, spec)?;
    let right = Profile::trace(d, outputs, true, spec)?;
    let mut owner = vec![usize::MAX; d.height as usize];
    let mut bounds = vec![(0, 0); d.blocks.len()];
    let mut row_ids = vec![0; d.rows.len()];
    for (id, block) in d.blocks.iter().enumerate() {
        let (lo, hi) = &mut bounds[id];
        for i in block.clone() {
            row_ids[i] = id;
            let row = &d.rows[i];
            let (w, h) = row.node.footprint;
            for y in row.y..row.y + h {
                let k = y as usize;
                owner[k] = id;
                *lo = (*lo).max(left.depth[k] - row.x[0]);
                *hi = (*hi).max(right.depth[k] + row.x.last()? + w);
            }
        }
    }
    let mut arm_ids = Vec::with_capacity(d.arms.len());
    for arm in &d.arms {
        let y = arm.y as usize;
        let next = arm.tap.is_some_and(|i| d.belts[i].1 < arm.y);
        // A horizontal handoff is inside the height of the rigid block.
        let id = if arm.tap.is_none() && owner[y] != usize::MAX {
            owner[y]
        } else {
            owner[if next { y + 1 } else { y.checked_sub(1)? }]
        };
        arm_ids.push(id);
        let (lo, hi) = bounds.get_mut(id)?;
        *lo = (*lo).max(left.depth[y] - arm.x);
        *hi = (*hi).max(right.depth[y] + arm.x + 1);
        if let Some(i) = arm.tap {
            let (p, ty) = d.belts[i];
            let k = ty as usize;
            if p.output {
                *lo = (*lo).max(left.depth[k] - arm.x);
                *hi = (*hi).max(right.contact[k] + arm.x + 1);
            } else {
                *lo = (*lo).max(left.contact[k] - arm.x);
                // Do not let a terminating eastbound feed side-load the
                // collector on the opposite side of the production row.
                let margin = right.depth[k] + i32::from(right.depth[k] > 0);
                *hi = (*hi).max(margin + arm.x + 1);
            }
        }
    }
    let width = bounds
        .iter()
        .map(|(l, r)| l + r)
        .max()?
        .max(inputs.width + outputs.width);
    if width >= inputs.width + d.width + outputs.width {
        return None;
    }
    let shift = |i: usize| {
        let (l, r) = bounds[i];
        inputs.width.clamp(l, width - r)
    };
    let mut fit = Fit {
        width,
        rows: row_ids.into_iter().map(shift).collect(),
        arms: arm_ids.into_iter().map(shift).collect(),
        tips: d
            .belts
            .iter()
            .map(|(p, _)| if p.output { width } else { -1 })
            .collect(),
        tunnels: Tunnels::new(),
    };
    for (hand, dx) in d.arms.iter().zip(&fit.arms) {
        if let Some(i) = hand.tap {
            let x = hand.x + dx;
            let tip = &mut fit.tips[i];
            *tip = if d.belts[i].0.output {
                (*tip).min(x)
            } else {
                (*tip).max(x)
            };
        }
    }
    left.apply(&mut fit, d, 0);
    right.apply(&mut fit, d, width - outputs.width);
    Some(fit)
}
