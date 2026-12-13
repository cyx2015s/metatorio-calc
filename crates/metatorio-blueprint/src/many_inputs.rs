//! Five independent two-lane feeds around a dry machine row. Paired machines
//! share underground spans under the two outboard long inserter bases. A finite
//! fan of terminating belts serves machines without compatible long inserters.
use super::{BeltSpec, BranchSpec, Direction, GridBuilder, ItemPort, LayoutError};
use crate::FluidPortRegistry;
use Direction::{East, North, South, West};

/// Three feeds fit using one short reach plus the near long arm on
/// each side. No inserter base interrupts the inner belts, leaving a
/// second row free for a parallel short pickup on the busiest feed.
pub(crate) fn parallel_short(b: &BranchSpec) -> bool {
    b.item_inputs.len() <= 6 && b.footprint.1 >= 3
}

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
        || (!parallel_short(b) && opt.effective_belt_spec().max_underground_span() < 3)
    {
        return None;
    }
    registry.row_arm(b.footprint.0, &opt.long_inserter_name)
}
#[derive(Clone, Copy)]
enum Pickup {
    Woven { side: Direction, offset: i32 },
    Side { side: Direction, row: i32, arms: i32 },
    Top,
}
#[derive(Clone)]
struct Feed {
    rail: i32,
    head: i32,
    turn: i32,
    pickup: Pickup,
    input_start: usize,
    input_len: usize,
}
#[derive(Clone)]
pub(super) struct Feeds {
    feeds: Vec<Feed>,
    woven: bool,
    first_output_row: i32,
    extra_pickup: bool,
    pub(super) routed_heads: bool,
}
pub(crate) fn needs_own_column(
    b: &BranchSpec,
    registry: &FluidPortRegistry,
    options: &super::LayoutOptions,
) -> bool {
    Feeds::side_inputs(b, registry, options).is_some()
}

impl Feeds {
    /// Return the short-arm placement for ONE machine at the requested
    /// per-machine rate. Coordinates are relative to its top-left corner.
    /// Multiple machines must become separate columns so the inner belts
    /// can end at their pickups, freeing the next rows for the outer belts.
    pub(super) fn side_inputs(
        b: &BranchSpec,
        registry: &FluidPortRegistry,
        options: &super::LayoutOptions,
    ) -> Option<Self> {
        if !(3..=4).contains(&b.item_inputs.len())
            || b.machine_count == 0
            || b.beacon.is_some()
            || b.is_direct_drop
            || b.is_spoil_buffer
            || !b.catalyst_items.is_empty()
            || b.item_outputs.len() != 1
            || b.fluid_inputs.is_empty() && b.fluid_outputs.is_empty()
        {
            return None;
        }
        let short = registry
            .arm(1, "bulk-inserter")
            .or_else(|| registry.arm(1, &options.inserter_name))?;
        let long = registry.arm(2, &options.long_inserter_name)?;
        let short_rate = registry.arm_rate(short, options.tech_bonuses);
        let long_rate = registry.arm_rate(long, options.tech_bonuses);
        let (width, height) = b.footprint;
        let per_machine = |i: usize| b.item_inputs[i].1 / b.machine_count as f64;
        let need = |i: usize, capacity: f64| (per_machine(i) / capacity).ceil().max(1.) as i32;
        // A dedicated near arm and a bank of far arms compete for the
        // same edge. Check slots before accepting throughput on paper.
        if need(0, short_rate).saturating_add(need(1, long_rate)) <= height
            || b.item_outputs[0].1 > short_rate * b.machine_count as f64
        {
            return None;
        }
        let vertical = |p: Option<&crate::fluid_ports::FluidPortDef>| {
            p.is_some_and(|p| matches!(p.direction, North | South))
        };
        if !b.fluid_inputs.iter().enumerate().all(|(i, (k, _))| {
            vertical(registry.input_port_for_recipe(&b.machine, &b.recipe, k, i))
        }) || !b.fluid_outputs.iter().enumerate().all(|(i, (k, _))| {
            vertical(registry.output_port_for_recipe(&b.machine, &b.recipe, k, i))
        }) {
            return None;
        }
        let mut feeds = Vec::new();
        let mut i = 0;
        for side in [West, East] {
            let mut row = i32::from(side == East); // reserve the output
            let mut rail = if side == West { -2 } else { width + 2 };
            while i < b.item_inputs.len() {
                let arms = need(i, short_rate);
                if arms > height - row {
                    break;
                }
                feeds.push(Feed {
                    rail,
                    head: rail,
                    turn: 0,
                    pickup: Pickup::Side { side, row, arms },
                    input_start: i,
                    input_len: 1,
                });
                row += arms;
                i += 1;
                rail += if side == West { -1 } else { 1 };
            }
        }
        (i == b.item_inputs.len()).then_some(Self {
            feeds,
            woven: false,
            routed_heads: true,
            first_output_row: 0,
            extra_pickup: false,
        })
    }

    /// The two busiest ingredients each have two short pickups. Three
    /// lighter feeds arrive from above. A sixth item can turn in on the
    /// west after the first belt ends. The first east row is the outlet.
    pub(super) fn individual(b: &BranchSpec) -> Option<Self> {
        let (width, height) = b.footprint;
        if width < 3
            || height < 3
            || b.machine_count != 1
            || !(5..=6).contains(&b.item_inputs.len())
            || b.beacon.is_some()
            || !b.fluid_inputs.is_empty()
            || !b.fluid_outputs.is_empty()
        {
            return None;
        }
        let mut feeds = Vec::with_capacity(b.item_inputs.len());
        let mut add = |rail, pickup| {
            feeds.push(Feed {
                rail,
                head: rail,
                turn: 0,
                pickup,
                input_start: feeds.len(),
                input_len: 1,
            })
        };
        add(
            -2,
            Pickup::Side {
                side: West,
                row: 0,
                arms: 2,
            },
        );
        add(
            width + 2,
            Pickup::Side {
                side: East,
                row: 1,
                arms: 2,
            },
        );
        if b.item_inputs.len() == 6 {
            add(
                -3,
                Pickup::Side {
                    side: West,
                    row: 2,
                    arms: 1,
                },
            );
        }
        for x in 0..3 {
            add(x, Pickup::Top);
        }
        Some(Self {
            feeds,
            woven: false,
            routed_heads: true,
            first_output_row: 0,
            extra_pickup: false,
        })
    }

    pub(super) fn shifted(&self, mx: i32) -> Self {
        let mut layout = self.clone();
        for f in &mut layout.feeds {
            f.rail += mx;
            f.head += mx;
        }
        layout
    }

    pub(super) fn side_belts(&self, dir: Direction) -> usize {
        self.feeds
            .iter()
            .filter(|f| matches!(f.pickup, Pickup::Side {side, ..} if side == dir))
            .count()
    }

    pub fn new(
        b: &BranchSpec,
        mx: i32,
        out: i32,
        blocked: &[(Direction, i32)],
        west_manifold: Option<i32>,
        east_manifold: Option<i32>,
        long_reach: Option<i32>,
        short_rate: f64,
        routed_heads: bool,
    ) -> Result<Self, LayoutError> {
        let (mw, mh) = b.footprint;
        let woven = long_reach.is_some();
        let extra_pickup = woven
            && parallel_short(b)
            && b.item_inputs.iter().take(2).map(|(_, r)| r).sum::<f64>()
                > short_rate * b.machine_count as f64;
        let first_output_row = if b.item_outputs.is_empty() {
            None
        } else {
            Some(
                (0..mh)
                    .find(|&row| !blocked.contains(&(East, row)))
                    .ok_or_else(|| LayoutError::MissingOutputPort(b.recipe.clone()))?,
            )
        };
        // Partition `b.item_inputs` into 1- or 2-item feeds.
        // For single-machine non-woven recipes, give high-rate inputs their own
        // dedicated unshared belt whenever enough pickup slots exist so bulk inserters don't
        // bottleneck picking two heavy ingredients off a mixed 2-lane belt (e.g. Foundry).
        let mut groups: Vec<(usize, usize)> = Vec::new();
        if woven {
            let mut idx = 0;
            while idx < b.item_inputs.len() {
                let len = (b.item_inputs.len() - idx).min(2);
                groups.push((idx, len));
                idx += len;
            }
        } else {
            // Count free single-row slots across West, East, and Top to know budget for unpairing.
            let mut free_slots = 0usize;
            for side in [West, East] {
                if side == West && b.beacon.is_some() {
                    continue;
                }
                for row in 0..mh {
                    if !((side == East && Some(row) == first_output_row) || blocked.contains(&(side, row))) {
                        free_slots += 1;
                    }
                }
            }
            if !blocked.iter().any(|(d, _)| *d == North) {
                free_slots += mw as usize;
            }
            let min_pairs = b.item_inputs.len().div_ceil(2);
            let mut extra_budget = free_slots.saturating_sub(min_pairs);
            let mut idx = 0;
            while idx < b.item_inputs.len() {
                let rem = b.item_inputs.len() - idx;
                if rem == 1 {
                    groups.push((idx, 1));
                    idx += 1;
                } else {
                    let r0 = b.item_inputs[idx].1;
                    let r1 = b.item_inputs[idx + 1].1;
                    if extra_budget > 0 && r0 + r1 > short_rate {
                        groups.push((idx, 1));
                        extra_budget -= 1;
                        idx += 1;
                    } else {
                        groups.push((idx, 2));
                        idx += 2;
                    }
                }
            }
        }
        let mut feeds = Vec::new();
        let pairs = groups.len();
        let mut add = |rail, pickup, g: (usize, usize)| {
            feeds.push(Feed {
                rail,
                head: 0,
                turn: 0,
                pickup,
                input_start: g.0,
                input_len: g.1,
            })
        };
        if let Some(reach) = long_reach {
            let rails = if parallel_short(b) {
                &[(West, 0), (West, 1), (East, 1)][..]
            } else {
                &[(West, 0), (West, 1), (West, 2), (East, 1), (East, 2)][..]
            };
            for (&(side, offset), g) in rails.iter().zip(groups.iter().copied())
            {
                let gap = if offset == 0 { 0 } else { reach - 2 + offset };
                let rail = if side == West {
                    mx - 2 - gap
                } else {
                    out + gap
                };
                add(rail, Pickup::Woven { side, offset }, g);
            }
        } else {
            if b.machine_count != 1 {
                return Err(LayoutError::RequiresSingleMachine(b.recipe.clone()));
            }
            // Approach side ports from successively more distant columns. The inner
            // belt ends before the next turns across it. Keep the output arm's row.
            // On high-rate single-machine recipes (e.g., 5x5 Foundry), allocate up to 2-3
            // consecutive side rows per feed so parallel bulk-inserters sustain full rate!
            let pair_arms: Vec<i32> = groups
                .iter()
                .map(|&(start, len)| {
                    let rate: f64 = b.item_inputs[start..start + len].iter().map(|(_, r)| *r).sum();
                    (rate / short_rate).ceil().clamp(1.0, 3.0) as i32
                })
                .collect();
            let mut pair_idx = 0usize;
            for side in [West, East] {
                if side == West && b.beacon.is_some() {
                    continue;
                }
                let mut k = 0;
                let mut row = 0;
                while row < mh && pair_idx < pairs {
                    if (side == East && Some(row) == first_output_row)
                        || blocked.contains(&(side, row))
                    {
                        row += 1;
                        continue;
                    }
                    let want_arms = pair_arms.get(pair_idx).copied().unwrap_or(1);
                    let mut span = 1;
                    while span < want_arms && row + span < mh {
                        let r_next = row + span;
                        if (side == East && Some(r_next) == first_output_row)
                            || blocked.contains(&(side, r_next))
                        {
                            break;
                        }
                        // Ensure remaining feeds still fit on this side or the remaining sides.
                        let remaining_after = mh - (row + span + 1);
                        let rem_pairs = pairs - pair_idx - 1;
                        if side == West && remaining_after < rem_pairs as i32 && !b.item_outputs.is_empty() && mh < 4 {
                            break;
                        }
                        span += 1;
                    }
                    let rail = if side == West {
                        mx - 2 - k
                    } else {
                        out + 1 + k
                    };
                    add(rail, Pickup::Side { side, row, arms: span }, groups[pair_idx]);
                    k += 1;
                    row += span;
                    pair_idx += 1;
                }
            }
            if !blocked.iter().any(|(d, _)| *d == North) {
                for col in 0..mw {
                    if pair_idx >= pairs {
                        break;
                    }
                    add(mx + col, Pickup::Top, groups[pair_idx]);
                    pair_idx += 1;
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
        if routed_heads {
            // Each opposing merge already occupies three cells on the
            // bottom row of the router. The first west feed lines up
            // with its rail. Both outer feeds can turn below the merges
            // in the same row, without ever crossing the output belt.
            let [near, far, east] = feeds.as_mut_slice() else {
                unreachable!()
            };
            near.head = near.rail;
            far.head = near.head - 3;
            east.head = out + east.input_len as i32;
        } else {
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
        }
        Ok(Self {
            feeds,
            woven,
            extra_pickup,
            routed_heads,
            first_output_row: first_output_row.unwrap_or(0),
        })
    }

    pub fn right(&self) -> i32 {
        self.feeds
            .iter()
            .map(|f| {
                let radius = if self.routed_heads {
                    f.input_len as i32 - 1
                } else {
                    2
                };
                f.head + radius
            })
            .max()
            .unwrap_or(0)
    }
    pub fn min_clearance(&self) -> i32 {
        if self.routed_heads {
            return if self.feeds.iter().any(|f| matches!(f.pickup, Pickup::Top)) {
                2 // one row of inserters and one of pickup tiles
            } else {
                i32::from(self.woven)
            };
        }
        let max_turn = self.feeds.iter().map(|f| f.turn).max().unwrap_or(0);
        // merge = top + 1, turn = merge + 2 + f.turn = top + 3 + f.turn;
        // Pickup::Top places inserter at my - 1 and belt ends at my - 2, so my >= top + 5 + max_turn.
        5 + max_turn
    }
    pub fn output_row(&self, i: usize, h: i32) -> i32 {
        if self.woven && i % 2 == 1 {
            h - 1
        } else {
            self.first_output_row
        }
    }
    pub(super) fn shared_inputs<'a>(
        &self,
        branch: &'a BranchSpec,
    ) -> impl Iterator<Item = super::LaneSharePort<'a>> {
        self.feeds
            .iter()
            .filter(|feed| feed.input_len == 2)
            .map(move |feed| {
                let west = &branch.item_inputs[feed.input_start];
                let east = &branch.item_inputs[feed.input_start + 1];
                super::LaneSharePort::southbound(feed.head, west, east)
            })
    }

    pub fn ports<'a>(&self, branch: &'a BranchSpec) -> impl Iterator<Item = ItemPort<'a>> {
        self.feeds
            .iter()
            .filter(|f| f.input_len == 1 || !self.routed_heads)
            .flat_map(move |feed| {
            let slice = &branch.item_inputs[feed.input_start..feed.input_start + feed.input_len];
            let offsets: &[i32] = if feed.input_len == 1 { &[0] } else { &[-2, 2] };
            slice.iter().zip(offsets.iter().copied()).map(move |((item, rate), offset)| ItemPort {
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
        (short, can_filter): (&str, bool),
        long: Option<(&str, i32)>,
    ) -> Result<(), LayoutError> {
        let (mw, h) = b.footprint;
        let n = b.machine_count;
        let bottom = my + pitch * (n as i32 - 1) + h;
        let mut mouths = std::collections::BTreeMap::new();
        if self.woven && !parallel_short(b) {
            for i in (0..n).step_by(2) {
                let y = my + i as i32 * pitch;
                // The air gap covers the long-arm bases on the facing ends of a pair.
                // On an odd tail both mouths fit before/after the final long arm.
                let last = if i + 1 < n { y + pitch + 1 } else { y + h };
                mouths.insert(y + h - 2, last);
            }
        }
        for f in &self.feeds {
            // A standalone merge takes a straight lead followed by a
            // pair of opposing side loads. A bus merge arrives pre-sorted.
            let turn = if self.routed_heads { top } else {
                let merge=top+1;
                if f.input_len==1 {
                    g.place_belt_spec(t,f.head,top,South)?;
                }else{
                    for (step,dir) in [(-1,East),(1,West)]{
                        g.place_belt_spec(t,f.head+2*step,top,South)?;
                        for distance in 1..=2{
                            g.place_belt_spec(t,f.head+distance*step,merge,dir)?;
                        }
                    }
                }
                let turn=merge+2+f.turn;
                for y in merge..turn {
                    g.place_belt_spec(t,f.head,y,South)?;
                }
                turn
            };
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
                Pickup::Side { side, row, arms } => {
                    let target = if side == West { mx - 2 } else { mx + mw + 1 };
                    let ins_x = if side == West { mx - 1 } else { mx + mw };
                    if arms <= 1 {
                        for x in target.min(f.rail)..=target.max(f.rail) {
                            g.place_belt_spec(t, x, my + row, side.opposite())?;
                        }
                        g.place_inserter(short, ins_x, my + row, side)?;
                    } else {
                        for a in 0..arms {
                            let d = if a + 1 == arms {
                                side.opposite()
                            } else {
                                South
                            };
                            if a == 0 {
                                for x in target.min(f.rail)..=target.max(f.rail) {
                                    let bd = if x == target { d } else { side.opposite() };
                                    g.place_belt_spec(t, x, my + row, bd)?;
                                }
                            } else {
                                g.place_belt_spec(t, target, my + row + a, d)?;
                            }
                            g.place_inserter(short, ins_x, my + row + a, side)?;
                        }
                    }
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
                        if offset == 0 && self.extra_pickup {
                            let inner = if near == 0 { 1 } else { h - 2 };
                            // A pair of equal, heavy batches should fill
                            // concurrently, without both hands repeatedly
                            // picking from the same lane. Unequal batches
                            // can still borrow the other hand's capacity.
                            let pair=&b.item_inputs[f.input_start..][..f.input_len];
                            if can_filter && let [one,two]=pair && (one.1-two.1).abs()<1e-8 {
                                g.place_filtered_inserter(arm, x, base + row, side, &one.0)?;
                                g.place_filtered_inserter(arm, x, base + inner, side, &two.0)?;
                            } else {
                                g.place_inserter(arm, x, base + row, side)?;
                                g.place_inserter(arm, x, base + inner, side)?;
                            }
                        } else {
                            g.place_inserter(arm, x, base + row, side)?;
                        }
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
