//! A pair of opposing machine rows shares a feed and a collector.
//! Near arms reach one track, long arms reach across it to the other.
//! If a mixed feed exceeds a single lane for either ingredient, turn a
//! second pair around and merge the two discharges on opposite sides
//! of the outlet. Repeat the entire pair for multiple full-rate streams,
//! splitting a common second ingredient inside the installation.
use super::{Assembly, Candidate, Demand, EPS, East, North, Parts, South, West, demand, pack};
use crate::{BeltSpec, layout::GridBuilder};

mod shared;

#[derive(Clone, Copy)]
struct Runs {
    count: usize,
    banks: usize,
    streams: usize,
    primary: usize,
    join_outputs: bool,
}

impl Runs {
    fn machines(self, stream: usize) -> usize {
        (self.count + self.streams - 1 - stream) / self.streams
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Contacts {
    Aligned,
    Alternating,
    AlternatingWithTunnels,
}

pub(in crate::dense) fn search(
    name: &str,
    demand: &Demand,
    parts: &Parts<'_>,
    station: Option<(i32, i32)>,
    consider: &mut impl FnMut(Result<Candidate, String>),
) {
    if !demand.surplus.is_empty() {
        return;
    }
    let [node] = demand.nodes.as_slice() else {
        shared::search(name, demand, parts, consider);
        return;
    };
    let Some(mut pattern) = pattern(node, parts) else {
        return;
    };
    let Runs { banks, streams, .. } = pattern.runs;
    let h = node.footprint.1;
    for spacing in SPACINGS {
        pattern.spacing = spacing;
        let inlet = if streams > 1 {
            Inlet::Shared
        } else {
            Inlet::Standard
        };
        consider(pattern.build(Assembly::new(name, demand), inlet));
        if banks == 1
            && node.inputs.len() == 2
            && let Some((pw, ph)) = station
        {
            // The whole production layout can rotate before installation,
            // while the selected station retains its native dimensions.
            for (width, height) in [(pw, ph), (ph, pw)] {
                if height <= h + 2 {
                    consider(
                        pattern.build(Assembly::new(name, demand), Inlet::Recessed(width.max(3))),
                    );
                }
                if pw == ph {
                    break;
                }
            }
        }
        if banks == 2 && streams == 1 {
            if parts.options.effective_belt_spec().max_underground_span() >= 5 {
                consider(pattern.centre(Assembly::new(name, demand)));
            }
            // A narrow site may need a vertical stack even if a horizontal
            // collector is cheaper. The common feed reserves a wider gap.
            if station.is_some() {
                consider(pattern.build(Assembly::new(name, demand), Inlet::Shared));
            }
        }
    }
}

const SPACINGS: [Contacts; 3] = [
    Contacts::Aligned,
    Contacts::Alternating,
    Contacts::AlternatingWithTunnels,
];

fn pattern<'a>(node: &'a demand::Node, parts: &'a Parts<'a>) -> Option<Pattern<'a>> {
    let [(product, total)] = node.outputs.as_slice() else {
        return None;
    };
    let (w, h) = node.footprint;
    let n = node.machine_count;
    if !(2..=1024).contains(&n)
        || w < 2
        || h < 2
        || node.is_direct_drop
        || node.has_return()
        || !node.fluid_inputs.is_empty()
        || node.perishable(parts.ports)
    {
        return None;
    }
    let half = parts.speed * 0.5;
    let belts = |rate: f64| ((rate - EPS) / parts.speed).ceil().max(1.) as usize;
    let exits = belts(*total);
    let (banks, primary, streams) = match node.inputs.as_slice() {
        [(_, r)] if exits == 1 && *r <= parts.speed + EPS => (1, 0, 1),
        [(_, a), (_, b)] if exits == 1 && a.max(*b) <= parts.speed + EPS => {
            (if a.max(*b) > half + EPS { 2 } else { 1 }, 0, 1)
        }
        [(_, a), (_, b)] if belts(a.min(*b)) == 1 => {
            let streams = belts(a.max(*b));
            if streams > n / 4 || !(exits == streams || 2 * exits == streams) {
                return None;
            }
            (2, usize::from(b > a), streams)
        }
        _ => return None,
    };
    let join_outputs = exits < streams;
    // A single bank fills opposite lanes from its two rows. With two
    // banks the discharge of each bank must fit one side of the exit.
    let peak = if banks == 2 {
        node.inputs.iter().fold(*total, |p, (_, r)| p.max(*r))
    } else {
        *total
    };
    // Round only when the busiest half-belt would have to carry more
    // than a lane. The sum of all machine shares stays exactly one.
    let lanes = 2 * streams;
    let count = (n..=n.next_multiple_of(lanes).min(1024)).find(|m| {
        let capacity = half * *m as f64 + EPS;
        peak * m.div_ceil(lanes) as f64 <= capacity
            && (!join_outputs || total * m.div_ceil(streams) as f64 <= capacity)
    })?;
    if count < 2 * banks * streams {
        return None;
    }
    let runs = Runs {
        count,
        banks,
        streams,
        primary,
        join_outputs,
    };
    let share = 1. / count as f64;
    let mut hands = [[""; 2]; 2];
    for (side, pair) in hands.iter_mut().enumerate() {
        let reach = side as i32 + 1;
        let input = match node.inputs.as_slice() {
            [(key, rate)] => {
                let Some((arm, 1)) = parts.hands(reach, false, key, *rate * share) else {
                    return None;
                };
                arm
            }
            [(a, ra), (b, rb)] => {
                let arm = if side == 0 {
                    &parts.options.inserter_name
                } else {
                    &parts.options.long_inserter_name
                };
                if parts.ports.inserter_reach(arm) != Some(reach)
                    || !parts.shared_duty_fits(arm, [(a, *ra * share), (b, *rb * share)], 1.)
                {
                    return None;
                }
                arm
            }
            _ => return None,
        };
        let Some((output, 1)) = parts.hands(3 - reach, true, product, *total * share) else {
            return None;
        };
        *pair = [input, output];
    }
    Some(Pattern {
        node,
        parts,
        runs,
        hands,
        spacing: Contacts::Aligned,
    })
}

struct Pattern<'a> {
    node: &'a demand::Node,
    parts: &'a Parts<'a>,
    runs: Runs,
    hands: [[&'a str; 2]; 2],
    spacing: Contacts,
}

#[derive(Clone, Copy, PartialEq)]
enum Facing {
    Through,
    UpsideDown,
    Recessed,
    LeftWing,
    RightWing,
}

#[derive(Clone, Copy, PartialEq)]
enum Inlet {
    Standard,
    Shared,
    Recessed(i32),
}

struct Bank {
    start: i32,
    end: i32,
    y: i32,
    machines: usize,
    facing: Facing,
}

impl Pattern<'_> {
    fn bank(&self, a: &mut Assembly, s: &BeltSpec, bank: Bank) -> Result<(), String> {
        let Bank {
            start,
            end,
            y,
            machines: m,
            facing,
        } = bank;
        let node = self.node;
        let (w, h) = node.footprint;
        let count = self.runs.count;
        let (_, rate) = &node.outputs[0];
        let flipped = usize::from(facing == Facing::UpsideDown);
        let feed = y + h + 1 + flipped as i32;
        let outlet = y + h + 2 - flipped as i32;
        // An odd short bank can give part of the first column to
        // the station. Align the lower row with the far end so both
        // rows still use the same pickup and drop columns.
        let stagger = facing == Facing::Recessed && m % 2 == 1;
        let mut contacts = [Vec::new(), Vec::new()];
        for side in 0..2 {
            let top = side == 0;
            let qty = if top { m.div_ceil(2) } else { m / 2 };
            let skip = usize::from(stagger && !top);
            let row = pack::Row {
                node,
                share: qty as f64 / count as f64,
                x: (skip..skip + qty).map(|i| start + i as i32 * w).collect(),
                y: if top { y } else { y + h + 4 },
            };
            a.group(&row, 0, None, false)?;
            let [input, output] = self.hands[side ^ flipped];
            let arm_y = if top { y + h } else { y + h + 3 };
            let dir = if top { South } else { North };
            for (i, x) in row.x.into_iter().enumerate() {
                // Match pickup columns on both sides so the gaps remain
                // available to power poles and tunnels.
                // Anchor the alternating phase at the distributor. In a
                // short or odd left wing an outside-in phase can force
                // the only supplier of the last arm into the station bay.
                let offset = if facing == Facing::LeftWing {
                    m.div_ceil(2) - i
                } else {
                    i + skip
                };
                let slot = if self.spacing != Contacts::Aligned && offset % 2 == 1 {
                    w - 1
                } else {
                    0
                };
                if top {
                    contacts[0].push(x + slot);
                    contacts[1].push(x + w - 1 - slot);
                }
                a.grid
                    .place_rect(input, x + slot, arm_y, 1, 1, Some(dir), |_| {})
                    .map_err(|e| e.to_string())?;
                let limit = self.parts.hand_limit(output, true, 1, rate / count as f64);
                a.grid
                    .place_rect(
                        output,
                        x + w - 1 - slot,
                        arm_y,
                        1,
                        1,
                        Some(dir.opposite()),
                        |e| e.override_stack_size = limit,
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        for (row, taps) in [feed, outlet].into_iter().zip(contacts) {
            let reverse = (row == feed && facing == Facing::LeftWing)
                || (row == outlet && facing == Facing::RightWing);
            let dir = if reverse { West } else { East };
            // The last drop in the left wing is also the entrance to
            // the collector crossing the central distributor.
            let stop = end - i32::from(row == outlet && facing == Facing::LeftWing);
            let mut cursor = if stagger && row == outlet {
                taps[0]
            } else {
                start
            };
            let mut next = 0;
            while cursor < stop {
                while next < taps.len() && taps[next] <= cursor {
                    next += 1;
                }
                if self.spacing == Contacts::AlternatingWithTunnels
                    && let Some(&to) = taps.get(next)
                    && to < stop
                    && (3..=s.max_underground_span()).contains(&(to - cursor))
                {
                    let (from, exit) = if reverse { (to, cursor) } else { (cursor, to) };
                    for (x, kind) in [(from, "input"), (exit, "output")] {
                        a.grid
                            .place_underground_spec(s, x, row, dir, kind)
                            .map_err(|e| e.to_string())?;
                    }
                    cursor = to + 1;
                } else {
                    a.grid
                        .place_belt_spec(s, cursor, row, dir)
                        .map_err(|e| e.to_string())?;
                    cursor += 1;
                }
            }
        }
        Ok(())
    }

    fn build(&self, mut a: Assembly, inlet: Inlet) -> Result<Candidate, String> {
        let (width, height) = self.place(&mut a, inlet, 0, false)?;
        a.complete(self.node.machine_count, self.parts, width, height)
    }

    /// A shared inlet continues down the west edge across recipe boundaries.
    fn place(
        &self,
        a: &mut Assembly,
        inlet: Inlet,
        top: i32,
        more: bool,
    ) -> Result<(i32, i32), String> {
        let node = self.node;
        let parts = self.parts;
        let runs = self.runs;
        let s = parts.options.effective_belt_spec();
        let Runs {
            count,
            banks,
            streams,
            ..
        } = runs;
        let (w, h) = node.footprint;
        let stride = 2 * h + 4;
        let height = banks as i32 * stride;
        let common_feed = inlet == Inlet::Shared;
        let start = if let Inlet::Recessed(width) = inlet {
            if count % 2 == 1 {
                (width - w + 1).max(3)
            } else {
                width
            }
        } else if banks == 2 {
            3 + i32::from(common_feed)
        } else if node.inputs.len() == 2 {
            2
        } else {
            0
        };
        let end = start + w * count.div_ceil(2 * banks * streams) as i32;
        let (item, rate) = &node.outputs[0];
        for i in 0..banks * streams {
            let bank = i % banks;
            self.bank(
                a,
                &s,
                Bank {
                    start,
                    end,
                    y: top + i as i32 * stride,
                    machines: (runs.machines(i / banks) + banks - 1 - bank) / banks,
                    facing: if matches!(inlet, Inlet::Recessed(_)) {
                        Facing::Recessed
                    } else if bank == 0 {
                        Facing::Through
                    } else {
                        Facing::UpsideDown
                    },
                },
            )?;
        }
        let feed = h + 1;
        if banks == 1 {
            if common_feed {
                let (main, bulk) = &node.inputs[runs.primary];
                let (secondary, shared) = &node.inputs[1 - runs.primary];
                shared::single_header(&mut a.grid, &s, top, stride, feed, more)?;
                if top == 0 {
                    a.terminal(secondary, *shared, false, end, feed - 3);
                }
                a.terminal(main, *bulk, false, end, top + feed + 1);
            } else if matches!(inlet, Inlet::Recessed(_)) {
                // Put both approaches above the feed. The entire lower
                // half of this header is free for a construction station.
                for ((key, rate), x) in node.inputs.iter().zip([0, 2]) {
                    for y in 0..feed - 1 {
                        a.grid
                            .place_belt_spec(&s, x, y, South)
                            .map_err(|e| e.to_string())?;
                    }
                    a.connector(key, *rate, false, (x, 0), South);
                }
                for (x, dir) in [(0, East), (1, South), (2, West)] {
                    a.grid
                        .place_belt_spec(&s, x, feed - 1, dir)
                        .map_err(|e| e.to_string())?;
                }
                for x in 1..start {
                    a.grid
                        .place_belt_spec(&s, x, feed, East)
                        .map_err(|e| e.to_string())?;
                }
            } else if node.inputs.len() == 2 {
                for ((key, rate), (y, dir)) in node
                    .inputs
                    .iter()
                    .zip([(feed - 1, South), (feed + 1, North)])
                {
                    a.grid
                        .place_belt_spec(&s, 0, y, East)
                        .map_err(|e| e.to_string())?;
                    a.grid
                        .place_belt_spec(&s, 1, y, dir)
                        .map_err(|e| e.to_string())?;
                    a.terminal(key, *rate, false, end, y);
                }
                a.grid
                    .place_belt_spec(&s, 1, feed, East)
                    .map_err(|e| e.to_string())?;
            } else {
                let (key, rate) = &node.inputs[0];
                a.terminal(key, *rate, false, end, feed);
            }
            a.terminal(item, *rate, true, end, top + feed + 1);
            return Ok((end, height));
        }

        let width = end + 1 + i32::from(runs.join_outputs);
        let (main, bulk) = &node.inputs[runs.primary];
        let (secondary, shared) = &node.inputs[1 - runs.primary];
        for k in 0..streams {
            let offset = top + k as i32 * height;
            let share = runs.machines(k) as f64 / count as f64;
            paired_header(
                &mut a.grid,
                &s,
                Header {
                    y: offset,
                    height,
                    end,
                    feed,
                    shared: common_feed.then_some(k + 1 < streams || more),
                },
            )?;
            a.terminal(main, *bulk * share, false, width, offset + feed - 2);
            let outlet = offset + stride - 1;
            if !runs.join_outputs {
                a.terminal(item, *rate * share, true, width, outlet);
            } else if k % 2 == 1 {
                // Each stream fits one lane. Side-load its neighbour from
                // the opposite direction, keeping the minimum output count.
                let mid = outlet - stride;
                for y in outlet - height..=outlet {
                    let dir = if y < mid {
                        South
                    } else if y > mid {
                        North
                    } else {
                        East
                    };
                    a.grid
                        .place_belt_spec(&s, end + 1, y, dir)
                        .map_err(|e| e.to_string())?;
                }
                let pair = (runs.machines(k - 1) + runs.machines(k)) as f64 / count as f64;
                a.terminal(item, *rate * pair, true, width, mid);
            }
        }
        // One external connector even when every full-rate row consumes it.
        let inlet = if common_feed {
            feed - 1
        } else {
            height - feed + 2
        };
        if top == 0 {
            a.terminal(secondary, *shared, false, width, inlet);
        }
        Ok((width, height * streams as i32))
    }

    /// Two wings share a pair of inlets. The upper crossing interleaves
    /// A A B B into A B B A before the opposed side-loads. On the return,
    /// a tunnel leaves a four-tile square clear below the inlets.
    fn centre(&self, mut a: Assembly) -> Result<Candidate, String> {
        let s = self.parts.options.effective_belt_spec();
        let (w, h) = self.node.footprint;
        let height = 2 * h + 4;
        let count = self.runs.count;
        let left = count.div_ceil(2);
        let right = count - left;
        let x = w * left.div_ceil(2) as i32;
        let width = x + 7 + w * right.div_ceil(2) as i32;
        self.bank(
            &mut a,
            &s,
            Bank {
                start: 0,
                end: x,
                y: 0,
                machines: left,
                facing: Facing::LeftWing,
            },
        )?;
        self.bank(
            &mut a,
            &s,
            Bank {
                start: x + 7,
                end: width,
                y: 0,
                machines: right,
                facing: Facing::RightWing,
            },
        )?;
        let top = h - 2;
        for ((key, rate), (inlet, split)) in self.node.inputs.iter().zip([(0, 0), (4, 3)]) {
            for y in 0..top {
                a.grid
                    .place_belt_spec(&s, x + inlet, y, South)
                    .map_err(|e| e.to_string())?;
            }
            a.grid
                .place_rect(&s.splitter_name, x + split, top, 2, 1, Some(South), |_| {})
                .map_err(|e| e.to_string())?;
            a.connector(key, *rate, false, (x + inlet, 0), South);
        }
        // Coordinates are relative to the two splitter bodies.
        for (dx, dy, dir) in [
            (0, 1, South),
            (1, 1, East),
            (3, 1, South),
            (4, 1, South),
            (6, 1, South),
            (0, 2, East),
            (1, 2, South),
            (2, 2, West),
            (3, 2, West),
            (4, 2, East),
            (5, 2, South),
            (6, 2, West),
            (0, 3, West),
            (1, 3, West),
            (5, 3, East),
            (6, 3, East),
            (6, 4, West),
        ] {
            a.grid
                .place_belt_spec(&s, x + dx, top + dy, dir)
                .map_err(|e| e.to_string())?;
        }
        for (from, to, dy) in [(2, 5, 1), (-1, 4, 4)] {
            for (dx, kind) in [(from, "input"), (to, "output")] {
                a.grid
                    .place_underground_spec(&s, x + dx, top + dy, East, kind)
                    .map_err(|e| e.to_string())?;
            }
        }
        for y in top + 4..height {
            a.grid
                .place_belt_spec(&s, x + 5, y, South)
                .map_err(|e| e.to_string())?;
        }
        let (item, rate) = &self.node.outputs[0];
        a.connector(item, *rate, true, (x + 5, height - 1), South);
        a.complete(self.node.machine_count, self.parts, width, height)
    }
}

struct Header {
    y: i32,
    height: i32,
    end: i32,
    feed: i32,
    /// None for an independent pair, otherwise whether another pair follows.
    shared: Option<bool>,
}

fn paired_header(grid: &mut GridBuilder, s: &BeltSpec, header: Header) -> Result<(), String> {
    let Header {
        y: offset,
        height,
        end,
        feed,
        shared,
    } = header;
    let left = i32::from(shared.is_some());
    let other = height - feed - 1;
    let outlet = height / 2 - 1;
    // The three parallel tracks can dive together. Leave the centre of
    // the distributor free for a station or for a large electric pole.
    let lo = feed + 1;
    let hi = (lo + s.max_underground_span()).min(other - 2);
    let buried = shared.is_some() && hi - lo >= 3;
    let resume = (other - s.max_underground_gap).max(if buried { hi + 1 } else { lo });
    let mut belt = |x, y, d| {
        grid.place_belt_spec(s, left + x, offset + y, d)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    for (x, y, d) in [
        (0, feed - 2, East),
        (1, feed - 2, South),
        (2, feed, East),
        (0, other + 3, East),
        (1, other + 3, North),
        (1, other + 1, North),
        (1, other, East),
        (2, other, East),
    ] {
        belt(x, y, d)?;
    }
    if let Some(more) = shared {
        // The shared riser is one tile further west than the header.
        // It crosses each new primary inlet in a separate tunnel.
        belt(-1, feed - 2, East)?;
        if offset > 0 {
            for y in 0..feed - 3 {
                belt(-1, y, South)?;
            }
        } else {
            belt(-1, feed - 1, East)?;
            belt(0, feed - 1, South)?;
            belt(0, feed, West)?;
        }
        for y in feed..other + 2 {
            if !buried || !(lo..=hi).contains(&y) {
                belt(-1, y, South)?;
            }
        }
        if more {
            for y in other + 3..height {
                belt(-1, y, South)?;
            }
        } else {
            belt(-1, other + 2, South)?;
            belt(-1, other + 3, East)?;
        }
    }
    for y in feed..other {
        if !buried || !(lo..=hi).contains(&y) {
            belt(1, y, South)?;
        }
    }
    for y in feed + 1..resume {
        if !buried || !(lo..=hi).contains(&y) {
            belt(2, y, North)?;
        }
    }
    for y in feed + 1..other {
        belt(
            end - left,
            y,
            if y < outlet {
                South
            } else if y > outlet {
                North
            } else {
                East
            },
        )?;
    }
    let mut split = |x, y, dir| {
        grid.place_rect(&s.splitter_name, x, offset + y, 2, 1, Some(dir), |_| {})
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    split(left + 1, feed - 1, South)?;
    split(left + 1, other + 2, North)?;
    if shared == Some(true) {
        split(0, other + 2, South)?;
    }
    let mut tunnel = |x, start, finish, dir| -> Result<(), String> {
        for (y, kind) in [(start, "input"), (finish, "output")] {
            grid.place_underground_spec(s, x, offset + y, dir, kind)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    tunnel(left + 2, other + 1, resume, North)?;
    if buried {
        tunnel(0, lo, hi, South)?;
        tunnel(left + 1, lo, hi, South)?;
        tunnel(left + 2, hi, lo, North)?;
    }
    if shared.is_some() && offset > 0 {
        // Each pair owns its crossing. Its predecessor may have a
        // different footprint and a different number of rows.
        tunnel(0, feed - 3, feed - 1, South)?;
    }
    Ok(())
}
