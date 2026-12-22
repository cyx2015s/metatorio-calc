//! Feed from the back of a repeated bank. Two facing hands use opposite
//! lanes of the same mixed belt. The head sorts straight into the external
//! side ports, without sending the feed through any of the filters.
use super::*;
use std::cell::Cell;

mod classifier;
use classifier::{Outlet, classify};

/// Keep a pole-sized slot after each run of otherwise abutting machines.
/// Reserve some lateral wire reach, since a wire need not be axial.
fn service(options: &LayoutOptions, pitch: i32) -> (i32, i32) {
    let reach = options
        .wire_reach()
        .min(2. * options.supply_distance())
        .floor()
        .clamp(1., 64.) as i32;
    let pole = options.pole_size().1.max(1);
    (((reach - 2 * pole) / pitch).max(1), pole)
}

fn feed(
    a: &mut Assembly,
    s: &BeltSpec,
    key: &str,
    rate: f64,
    taps: &[i32],
    bottom: i32,
) -> Result<()> {
    let first = taps[0];
    if taps.len() == 1 {
        a.connector(key, rate, false, (first, bottom), North);
        return Ok(());
    }
    let base = bottom + 1 + i32::from(taps.len() > 2);
    splitter(&mut a.grid, s, first, base + 1, North, None, None)?;
    run(&mut a.grid, s, (first, bottom + 1), base, North)?;
    let mut x = first + 1;
    for (i, &col) in taps.iter().enumerate().skip(1) {
        if i + 1 == taps.len() {
            run(&mut a.grid, s, (x, base), col - 1, East)?;
            run(&mut a.grid, s, (col, bottom + 1), base, North)?;
        } else {
            run(&mut a.grid, s, (x, base), col - 2, East)?;
            splitter(&mut a.grid, s, col - 1, base - 1, East, None, None)?;
            belt(&mut a.grid, s, col, base - 1, North)?;
            x = col;
        }
    }
    belt(&mut a.grid, s, first, base + 2, North)?;
    a.connector(key, rate, false, (first, base + 2), North);
    Ok(())
}

#[derive(Clone, Copy)]
struct Bank {
    ports: usize,
    columns: usize,
    rows: usize,
    paired: bool,
    outside: bool,
    pockets: bool,
}

// One empty pickup tile before and after a join makes a 2x2 opening
// when the feed is buried. Its two mouths remain valid pickup sites.
// Wire and coverage geometry are still proved by the power planner.
struct Spacing {
    y: Vec<i32>,
    pickup: Vec<i32>,
    holes: Vec<(i32, i32)>,
}
impl Spacing {
    fn plan(
        options: &LayoutOptions,
        rows: usize,
        pitch: i32,
        free: i32,
        pockets: bool,
    ) -> Option<Self> {
        let (interval, gap) = service(options, pitch);
        let mut v = Self {
            y: (0..rows as i32).map(|i| i * pitch).collect(),
            pickup: vec![0; rows],
            holes: vec![],
        };
        if !pockets {
            for (i, y) in v.y.iter_mut().enumerate() {
                *y += i as i32 / interval * gap;
            }
            return Some(v);
        }
        let (pw, ph) = options.pole_size();
        if rows <= interval as usize || ph < 1 || free == 0 {
            return None;
        }
        if pw == 1 && ph <= free {
            return Some(v);
        }
        let belt = options.effective_belt_spec();
        if pw > 2
            || ph > 2 * free
            || belt.max_underground_gap < ph
            || belt.underground_name.is_empty()
        {
            return None;
        }
        let openings = rows.div_ceil(interval as usize);
        let before = ph / 2;
        let after = ph - before;
        for j in 0..openings {
            let cut = ((2 * j + 1) * rows + openings) / (2 * openings);
            if cut == 0
                || cut >= rows
                || cut + 1 == rows && after + 1 >= pitch
                || v.pickup[cut - 1] != 0
            {
                return None;
            }
            let seam = v.y[cut];
            v.pickup[cut] = after;
            v.holes.push((seam - before - 1, seam + after));
        }
        Some(v)
    }
    fn belt(&self, g: &mut GridBuilder, s: &BeltSpec, x: i32, top: i32, bottom: i32) -> Result<()> {
        let mut start = top;
        for &(a, b) in &self.holes {
            run(g, s, (x, start), top + a - 1, North)?;
            g.place_underground_spec(s, x, top + a, North, "output")
                .map_err(|e| e.to_string())?;
            g.place_underground_spec(s, x, top + b, North, "input")
                .map_err(|e| e.to_string())?;
            start = top + b + 1;
        }
        run(g, s, (x, start), bottom, North)
    }
}

/// The same receiver and chute geometry serves a whole sorting factory
/// or two columns inside one multi-process cell.
struct Face<'a> {
    part: &'a BranchSpec,
    pickup: (&'a str, i32),
    sorter: Option<Sorter<'a>>,
}

impl<'a> Face<'a> {
    fn new(part: &'a BranchSpec, parts: &Parts<'a>) -> Result<Self> {
        let (input, rate) = &part.item_inputs[0];
        let pickup = towers::arms(parts, false, input, *rate / part.machine_count as f64)
            .filter(|(_, c)| *c <= part.footprint.1)
            .ok_or("进料机械臂不足")?;
        let sorter = Sorter::hopper(part, parts.ports, parts.options);
        if parts.options.belt_stack_size > 1 && sorter.is_none() {
            return Err("缺少满手出料能力".into());
        }
        Ok(Self {
            part,
            pickup,
            sorter,
        })
    }

    fn place(
        &self,
        a: &mut Assembly,
        links: &mut Links,
        parts: &Parts<'_>,
        spacing: &Spacing,
        x: i32,
        range: (i32, i32),
        dir: Direction,
    ) -> Result<()> {
        let part = self.part;
        let (w, h) = part.footprint;
        let (arm, count) = self.pickup;
        let (top, bottom) = range;
        let east = dir == East;
        let (dx, dy) = parts
            .ports
            .direct_drop_tile(&part.machine, (w as f64 / 2., h as f64 / 2.), dir)
            .filter(|&(dx, dy)| dx == if east { w } else { -1 } && (0..h).contains(&dy))
            .ok_or("机器出口不在相邻格")?;
        for (j, &offset) in spacing.y.iter().enumerate() {
            let y = top + offset;
            machine(a, part, parts, x, y, dir)?;
            let producer = a.grid.entities.last_mut().ok_or("未放置直排机器")?;
            let id = producer.entity_number;
            if self.sorter.is_some() {
                producer.control_behavior = Some(json!({"read_contents":true}));
            }
            let other = dir.opposite();
            let pickup_x = if east { x - 1 } else { x + w };
            for k in 0..count {
                a.grid
                    .place_rect(
                        arm,
                        pickup_x,
                        y + spacing.pickup[j] + k,
                        1,
                        1,
                        Some(other),
                        |_| {},
                    )
                    .map_err(|e| e.to_string())?;
            }
            if let Some(s) = &self.sorter {
                let hand_x = x + dx;
                let hand_y = y + dy;
                controlled_hand(
                    a,
                    links,
                    s,
                    0,
                    id,
                    (hand_x, hand_y, other),
                    (hand_x, hand_y + if dy == 0 { 1 } else { -1 }),
                )?;
            }
        }
        record(a, part, x, top, bottom);
        a.report
            .branch_layouts
            .last_mut()
            .unwrap()
            .used_free_routing = true;
        Ok(())
    }
}

/// Two rear approaches. Only the centre belt and its downstream filters
/// are shared. The caller checks the channel of every single product.
pub(in crate::dense::chain) fn paired(
    a: &mut Assembly,
    links: &mut Links,
    parts: &Parts<'_>,
    [first, second]: [&BranchSpec; 2],
) -> Result<(i32, i32)> {
    let (w, h) = first.footprint;
    let hand = parts.options.belt_stack_size > 1;
    let pitch = if hand { h.max(2) } else { h };
    let step = w + 2 + i32::from(hand);
    let n = first.machine_count;
    if n == 0 || !opposite_lanes(first, parts) {
        return Err("混带需要两个独立的落点".into());
    }
    let spacing = Spacing::plan(parts.options, n, pitch, 0, false).ok_or("供电空间不足")?;
    let bottom = spacing.y[n - 1] + pitch - 1;
    for (p, x, dir) in [(first, 2, East), (second, step + 1 + i32::from(hand), West)] {
        if p.machine != first.machine
            || p.footprint != first.footprint
            || p.machine_count != n
            || !eligible(p, parts)
        {
            return Err("无法共用直排带".into());
        }
        let face = Face::new(p, parts)?;
        // A buffered three-hand bank cannot trivially be replaced with
        // one hand. Check the installed count and the lane load again.
        let (need, columns) = capacity(p, parts, 1., n, face.sorter.as_ref(), usize::MAX)?;
        if need > n || columns != 1 {
            return Err("直排单侧吞吐量不足".into());
        }
        face.place(a, links, parts, &spacing, x, (0, bottom), dir)?;
    }
    let spec = parts.options.effective_belt_spec();
    run(&mut a.grid, &spec, (0, 0), bottom, South)?;
    run(&mut a.grid, &spec, (2 * step, 0), bottom, South)?;
    run(&mut a.grid, &spec, (step, 0), bottom, North)?;
    Ok((step, bottom + 1))
}

fn emit(
    base: &FactoryPlan,
    b: &BranchSpec,
    parts: &Parts<'_>,
    minimum: usize,
    bank: Bank,
    phase: i32,
    bound: i64,
) -> Result<Candidate> {
    let s = parts.options.effective_belt_spec();
    let (w, h) = b.footprint;
    let Bank {
        ports,
        columns,
        rows,
        paired,
        outside,
        pockets,
    } = bank;
    let cols = ports * columns;
    let hand = parts.options.belt_stack_size > 1;
    let step = w + 2 + i32::from(hand);
    let left = if paired && !outside { 6 } else { 0 };
    let pos = |i: usize| {
        left + i as i32 * (step + i32::from(!paired))
            + if outside && paired {
                (i / columns) as i32
            } else {
                0
            }
    };
    let mut faces = vec![];
    let mut feeds = vec![vec![]; ports];
    let mut outlets = Vec::<Outlet>::new();
    for i in 0..cols {
        let west = paired && (i % 2 == 1) == outside;
        let x = pos(i);
        let (input, output) = if west { (x + step, x) } else { (x, x + step) };
        let group = &mut feeds[i / columns];
        if group.last() != Some(&input) {
            group.push(input);
        }
        if let Some(p) = outlets.last_mut().filter(|p| p.x == output) {
            p.columns += 1;
        } else {
            outlets.push(Outlet {
                x: output,
                columns: 1,
            });
        }
        faces.push((
            x + 2 - i32::from(west && !hand),
            if west { West } else { East },
        ));
    }
    let width = pos(cols - 1) + step + 1;
    let pitch = if hand { h.max(2) } else { h };
    let part = crate::extract::scaled_branch(b, 1. / cols as f64, rows);
    let (input, rate) = &part.item_inputs[0];
    let face = Face::new(&part, parts)?;
    let spacing = Spacing::plan(parts.options, rows, pitch, h - face.pickup.1, pockets)
        .ok_or("进料面无法留出电杆口袋")?;
    let feed_height = match feeds[0].len() {
        1 => 0,
        2 => 3,
        _ => 4,
    };
    let body = spacing.y[rows - 1] + pitch;
    let (head, width) = classifier::fit(
        &b.item_outputs,
        &outlets,
        parts.speed,
        width,
        body + feed_height,
    )
    .ok_or("分类出口无法按物料均分")?;
    let top = head.height();
    let bottom = top + body - 1;
    let height = bottom + 1 + feed_height;
    if i64::from(width) * i64::from(height) >= bound {
        return Err("已有更紧凑分拣".into());
    }
    let mut a = empty_assembly(base);
    let mut links = Links::default();
    classify(&mut a, &s, head, &outlets, width, phase)?;
    for (x, dir) in faces {
        face.place(&mut a, &mut links, parts, &spacing, x, (top, bottom), dir)?;
    }
    for p in &outlets {
        run(&mut a.grid, &s, (p.x, top), bottom, North)?;
    }
    for f in feeds {
        for &x in &f {
            spacing.belt(&mut a.grid, &s, x, top, bottom)?;
        }
        feed(&mut a, &s, input, *rate * columns as f64, &f, bottom)?;
    }
    finish(a, links, parts, base, minimum, (width, height), false)
}

/// Uncontrolled chutes can share a belt if their exact landing points
/// select opposite lanes. An ambiguous or centered chute keeps its own
/// belt, even with an even number of columns. Full hands always drop on
/// the far side of a straight belt.
fn opposite_lanes(b: &BranchSpec, parts: &Parts<'_>) -> bool {
    if parts.options.belt_stack_size > 1 {
        return true;
    }
    let (w, h) = b.footprint;
    let center = (w as f64 / 2., h as f64 / 2.);
    let lane = |dir| {
        let (x, _) = parts.ports.direct_drop_position(&b.machine, center, dir)?;
        let offset = x - x.floor() - 0.5;
        (offset.abs() > EPS).then_some(offset.is_sign_positive())
    };
    matches!((lane(East), lane(West)), (Some(a), Some(b)) if a != b)
}

fn eligible(b: &BranchSpec, parts: &Parts<'_>) -> bool {
    b.is_direct_drop
        && b.item_inputs.len() == 1
        && (2..=100).contains(&b.item_outputs.len())
        && b.beacon.is_none()
        && b.catalyst_items.is_empty()
        && b.furnace_modes.is_empty()
        && b.fluid_inputs.is_empty()
        && b.fluid_outputs.is_empty()
        && !b.is_spoil_buffer
        && !b
            .item_inputs
            .iter()
            .chain(&b.item_outputs)
            .any(|(k, _)| parts.ports.spoil_ticks(k).is_some())
        && !b.item_outputs.iter().any(|(k, _)| k == &b.item_inputs[0].0)
}

pub(in crate::dense) fn search(
    base: &FactoryPlan,
    parts: &Parts<'_>,
    minimum: usize,
    bound: &Cell<i64>,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    let [b] = base.branches.as_slice() else {
        return;
    };
    if !eligible(b, parts) {
        return;
    }

    let ports = crate::boundary::minimum(b.item_inputs[0].1, parts.speed);
    if ports == 0 || ports > crate::dense::MAX_BANKS {
        return;
    }
    let hopper = Sorter::hopper(b, parts.ports, parts.options);
    if parts.options.belt_stack_size > 1 && hopper.is_none() {
        return;
    }
    let Ok((count, minimum_lanes)) = capacity(
        b,
        parts,
        1. / ports as f64,
        minimum.div_ceil(ports),
        hopper.as_ref(),
        usize::MAX,
    ) else {
        return;
    };
    let marginal = b.item_outputs.iter().map(|x| x.1).sum::<f64>() / ports as f64;
    // Mixed lanes lose some nominal capacity to partial fills and
    // bursty production. Leave 20% of the half-belt free per column.
    let least = minimum_lanes.max(((marginal - EPS) / (0.40 * parts.speed)).ceil() as usize);
    let allow_pairs = opposite_lanes(b, parts);
    let pair = least.next_multiple_of(2);
    let mut seen = BTreeSet::new();
    for columns in [least, pair, pair + 2, pair + 4, pair + 6] {
        if ports * columns > crate::dense::MAX_BANKS || columns > count || !seen.insert(columns) {
            continue;
        }
        let paired = allow_pairs && columns.is_multiple_of(2);
        let rows = count.div_ceil(columns);
        for outside in [true, false] {
            if !outside && !paired {
                continue;
            }
            for pockets in [true, false] {
                let bank = Bank {
                    ports,
                    columns,
                    rows,
                    paired,
                    outside,
                    pockets,
                };
                let before = bound.get();
                for phase in 0..2 {
                    let result = emit(base, b, parts, minimum, bank, phase, bound.get());
                    consider(result);
                    if bound.get() < before {
                        break;
                    }
                }
                if bound.get() < before {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buried_feed_leaves_live_pickup_tiles_on_both_sides_of_each_pole() {
        let mut options = LayoutOptions::default();
        options.set_pole(&crate::PoleSpec {
            name: "relay".into(),
            footprint: (2, 2),
            wire_reach: 18.,
            supply_radius: 9.,
        });
        let spacing = Spacing::plan(&options, 31, 2, 1, true).unwrap();
        // Tight packing keeps the same pitch everywhere. Hands take
        // from both tunnel mouths, never from the hidden belt.
        assert_eq!(spacing.y.last(), Some(&60));
        assert!(spacing.holes.len() >= 4);
        let taps = spacing
            .y
            .iter()
            .zip(&spacing.pickup)
            .map(|(v, p)| v + p)
            .collect::<Vec<_>>();
        for (a, b) in spacing.holes {
            assert_eq!(b - a, 3);
            assert!(taps.contains(&a) && taps.contains(&b));
            assert!(taps.iter().all(|&t| t <= a || t >= b));
        }
        // A fully occupied pickup face has to admit explicit service gaps.
        assert!(Spacing::plan(&options, 31, 2, 0, true).is_none());
        assert!(Spacing::plan(&options, 31, 2, 0, false).unwrap().y[30] > 60);
    }
}
