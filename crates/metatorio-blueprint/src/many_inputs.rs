//! Five independent two-lane feeds around a dry machine row. Paired machines
//! share underground spans under the two outboard long inserter bases. A finite
//! fan of terminating belts serves machines without compatible long inserters.
use super::{BeltSpec, BranchSpec, Direction, GridBuilder, ItemPort, LayoutError};
use crate::FluidPortRegistry;
use Direction::{East, North, South, West};

/// An extended arm can straddle the inner belt only if its drop still lands in the machine.
pub(crate) fn woven_arm<'a>(
    b: &BranchSpec,
    registry: &'a FluidPortRegistry,
    opt: &'a super::LayoutOptions,
) -> Option<(&'a str, i32)> {
    if b.beacon.is_some()
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || b.is_direct_drop
        || b.footprint.1 < 3
        || b.item_inputs.len() > 10
        || opt.effective_belt_spec().max_underground_span() < 3
    {
        return None;
    }
    registry.row_arm(b.footprint.0, &opt.long_inserter_name)
}
#[derive(Clone, Copy)]
enum Pickup {
    Woven { side: Direction, offset: i32 },
    Side { side: Direction, row: i32 },
    Top,
}
struct Feed {
    rail: i32,
    head: i32,
    turn: i32,
    pickup: Pickup,
}
pub(super) struct Feeds {
    feeds: Vec<Feed>,
    woven: bool,
    first_output_row: i32,
}
impl Feeds {
    pub fn new(
        b: &BranchSpec,
        mx: i32,
        out: i32,
        blocked: &[(Direction, i32)],
        west_manifold: Option<i32>,
        east_manifold: Option<i32>,
        long_reach: Option<i32>,
    ) -> Result<Self, LayoutError> {
        let (mw, mh) = b.footprint;
        let woven = long_reach.is_some();
        let first_output_row = if b.item_outputs.is_empty() {
            None
        } else {
            Some(
                (0..mh)
                    .find(|&row| !blocked.contains(&(East, row)))
                    .ok_or_else(|| LayoutError::MissingOutputPort(b.recipe.clone()))?,
            )
        };
        let mut feeds = Vec::new();
        let pairs = b.item_inputs.len().div_ceil(2);
        let mut add = |rail, pickup| {
            feeds.push(Feed {
                rail,
                head: 0,
                turn: 0,
                pickup,
            })
        };
        if let Some(reach) = long_reach {
            for (side, offset) in [(West, 0), (West, 1), (West, 2), (East, 1), (East, 2)]
                .into_iter()
                .take(pairs)
            {
                let gap = if offset == 0 { 0 } else { reach - 2 + offset };
                let rail = if side == West {
                    mx - 2 - gap
                } else {
                    out + gap
                };
                add(rail, Pickup::Woven { side, offset });
            }
        } else {
            if b.machine_count != 1 {
                return Err(LayoutError::RequiresSingleMachine(b.recipe.clone()));
            }
            // Approach side ports from successively more distant columns. The inner
            // belt ends before the next turns across it. Keep the output arm's row.
            for side in [West, East] {
                if side == West && b.beacon.is_some() {
                    continue;
                }
                let mut k = 0;
                for row in 0..mh {
                    if (side == East && Some(row) == first_output_row)
                        || blocked.contains(&(side, row))
                    {
                        continue;
                    }
                    let rail = if side == West {
                        mx - 2 - k
                    } else {
                        out + 1 + k
                    };
                    add(rail, Pickup::Side { side, row });
                    k += 1;
                }
            }
            if !blocked.iter().any(|(d, _)| *d == North) {
                for col in 0..mw {
                    add(mx + col, Pickup::Top);
                }
            }
            if pairs > feeds.len() {
                return Err(LayoutError::UnsupportedInputCount {
                    recipe: b.recipe.clone(),
                    count: b.item_inputs.len(),
                    max_supported: 2 * feeds.len(),
                });
            }
            feeds.truncate(pairs);
        }
        // Fan the bus ends outwards while preserving lateral order. Jog the
        // innermost pair first, leaving the outer ones a clear path to their rail.
        for left in [true, false] {
            let mut indices: Vec<_> = (0..feeds.len())
                .filter(|&i| (feeds[i].rail < out) == left)
                .collect();
            indices.sort_by_key(|&i| (out - feeds[i].rail).abs());
            let mut next = if left {
                (out - 5).min(west_manifold.unwrap_or(out) - 5)
            } else {
                (out + 5).max(east_manifold.unwrap_or(out) + 5)
            };
            for (level, i) in indices.into_iter().enumerate() {
                let f = &mut feeds[i];
                f.head = if left {
                    f.rail.min(next)
                } else {
                    f.rail.max(next)
                };
                f.turn = 3 * level as i32;
                next = f.head + if left { -8 } else { 8 };
            }
        }
        Ok(Self {
            feeds,
            woven,
            first_output_row: first_output_row.unwrap_or(0),
        })
    }

    pub fn right(&self) -> i32 {
        self.feeds.iter().map(|f| f.head + 2).max().unwrap_or(0)
    }
    pub fn output_row(&self, i: usize, h: i32) -> i32 {
        if self.woven && i % 2 == 1 {
            h - 1
        } else {
            self.first_output_row
        }
    }
    pub fn ports<'a>(&self, branch: &'a BranchSpec) -> impl Iterator<Item = ItemPort<'a>> {
        self.feeds
            .iter()
            .zip(branch.item_inputs.chunks(2))
            .flat_map(|(feed, pair)| {
                pair.iter()
                    .zip([-2, 2])
                    .map(move |((item, rate), offset)| ItemPort {
                        item,
                        rate: -*rate,
                        x: feed.head + offset,
                    })
            })
    }

    pub fn route(
        &self,
        g: &mut GridBuilder,
        t: &BeltSpec,
        b: &BranchSpec,
        mx: i32,
        out: i32,
        top: i32,
        my: i32,
        pitch: i32,
        short: &str,
        long: Option<(&str, i32)>,
    ) -> Result<(), LayoutError> {
        let (mw, h) = b.footprint;
        let n = b.machine_count;
        let bottom = my + pitch * (n as i32 - 1) + h;
        let mut mouths = std::collections::BTreeMap::new();
        if self.woven {
            for i in (0..n).step_by(2) {
                let y = my + i as i32 * pitch;
                // The air gap covers the long-arm bases on the facing ends of a pair.
                // On an odd tail both mouths fit before/after the final long arm.
                let last = if i + 1 < n { y + pitch + 1 } else { y + h };
                mouths.insert(y + h - 2, last);
            }
        }
        for (i, f) in self.feeds.iter().enumerate() {
            let merge = top + 8;
            for j in 0..b.item_inputs[2 * i..].len().min(2) {
                let dx = if j == 0 { -2 } else { 2 };
                let x = f.head + dx;
                let mut y = top;
                while y < merge {
                    if !g.is_free(x, y + 1) && y + 2 < merge {
                        g.place_underground_spec(t, x, y, South, "input")?;
                        g.place_underground_spec(t, x, y + 2, South, "output")?;
                        y += 3;
                    } else {
                        g.place_belt_spec(t, x, y, South)?;
                        y += 1;
                    }
                }
                for step in 1..=2 {
                    g.place_belt_spec(
                        t,
                        f.head + step * dx.signum(),
                        merge,
                        if dx < 0 { East } else { West },
                    )?;
                }
            }
            let turn = merge + 2 + f.turn;
            for y in merge..turn {
                g.place_belt_spec(t, f.head, y, South)?;
            }
            for x in f.head.min(f.rail)..=f.head.max(f.rail) {
                if x != f.rail {
                    g.place_belt_spec(t, x, turn, if f.head < f.rail { East } else { West })?;
                }
            }
            let end = match f.pickup {
                Pickup::Side { row, .. } => my + row,
                Pickup::Top => my - 1,
                Pickup::Woven { .. } => bottom,
            };
            let mut y = turn;
            while y < end {
                if let Pickup::Woven { offset: 0, .. } = f.pickup
                    && let Some(&exit) = mouths.get(&y)
                {
                    g.place_underground_spec(t, f.rail, y, South, "input")?;
                    g.place_underground_spec(t, f.rail, exit, South, "output")?;
                    y = exit + 1;
                } else {
                    g.place_belt_spec(t, f.rail, y, South)?;
                    y += 1;
                }
            }
            match f.pickup {
                Pickup::Top => {
                    g.place_inserter(short, f.rail, my - 1, North)?;
                }
                Pickup::Side { side, row } => {
                    let target = if side == West { mx - 2 } else { mx + mw + 1 };
                    for x in target.min(f.rail)..=target.max(f.rail) {
                        g.place_belt_spec(t, x, my + row, side.opposite())?;
                    }
                    g.place_inserter(
                        short,
                        if side == West { mx - 1 } else { mx + mw },
                        my + row,
                        side,
                    )?;
                }
                Pickup::Woven { side, offset } => {
                    for m in 0..n {
                        let base = my + m as i32 * pitch;
                        let near = self.output_row(m, h);
                        let row = if offset == 0 { near } else { h - 1 - near };
                        let (arm, reach) = if offset == 0 {
                            (short, 1)
                        } else {
                            long.expect("woven row requires an extended inserter")
                        };
                        let x = f.rail + if side == West { reach } else { -reach };
                        g.place_inserter(arm, x, base + row, side)?;
                    }
                }
            }
        }
        if !b.item_outputs.is_empty() {
            let mut y = my;
            let end = if self.woven {
                bottom
            } else {
                my + self.first_output_row + 1
            };
            while y < end {
                if let Some(&exit) = mouths.get(&y) {
                    g.place_underground_spec(t, out, y, North, "output")?;
                    g.place_underground_spec(t, out, exit, North, "input")?;
                    y = exit + 1;
                } else {
                    g.place_belt_spec(t, out, y, North)?;
                    y += 1;
                }
            }
        }
        Ok(())
    }
}
