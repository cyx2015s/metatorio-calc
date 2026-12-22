//! A narrow field can cover the receiver if the output passes
//! underneath its beacons. Choose a vertical phase for the entire row:
//! never place a hand where its drop would disappear into the tunnel.
use super::*;

pub(in crate::dense::chain) struct Phase {
    pub offsets: Vec<i32>,
    pub unload: Vec<Vec<i32>>,
}

pub(in crate::dense::chain) fn choose(b: &BranchSpec, parts: &Parts<'_>) -> Option<Phase> {
    let bc = b.beacon.as_ref()?;
    let mut g = bc.geometry?;
    let n = b.machine_count;
    let m = b.item_inputs.len();
    let (_, height) = b.footprint;
    let (_, size) = g.beacon_size;
    let spec = parts.options.effective_belt_spec();
    if !(1..3).contains(&g.radius)
        || g.dual_sided
        || g.count != 1
        || bc.count_per_machine != 1
        || !(1..=3).contains(&m)
        || n <= 1
        || g.machine_pitch < height
        || height < 3
        || size > spec.max_underground_gap
        || g.beacon_pitch < size + 2
        || !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
    {
        return None;
    }
    let mut room = height - i32::from(m == 3);
    for (i, (name, rate)) in b.item_inputs.iter().enumerate() {
        let (arm, count) = arms(parts, false, name, rate / n as f64)?;
        if i < 2 {
            room -= count;
            if m > 1 && (*rate > parts.speed * 0.5 + EPS || !parts.ports.can_filter(arm)) {
                return None;
            }
        } else if count > 1 {
            return None;
        }
    }
    if room < 0 {
        return None;
    }
    let [(item, r)] = b.item_outputs.as_slice() else {
        return None;
    };
    let (_, first) = unload(parts, b, item, *r, true)?;
    let (_, rest) = unload(parts, b, item, *r, false)?;
    let last = (n as i32 - 1) * g.machine_pitch + height;
    (0..g.beacon_pitch.min(128))
        .filter_map(|offset| {
            g.offset = offset;
            let offsets = g.tower_rows(height, n);
            let mut unload = Vec::new();
            for i in 0..n {
                let y = i as i32 * g.machine_pitch;
                if offsets
                    .iter()
                    .filter(|&&t| t - g.radius < y + height && t + size + g.radius > y)
                    .count()
                    != 1
                {
                    return None;
                }
                let hands = if i == 0 { first } else { rest } as usize;
                let rows: Vec<i32> = (0..height)
                    .filter(|&v| !offsets.iter().any(|&t| (t..t + size).contains(&(y + v))))
                    .take(hands)
                    .collect();
                if rows.len() != hands {
                    return None;
                }
                unload.push(rows);
            }
            let excess = (1 - *offsets.first()?).max(0) + (*offsets.last()? + size - last).max(0);
            Some(((offsets.len(), excess, offset), Phase { offsets, unload }))
        })
        .min_by_key(|p| p.0)
        .map(|p| p.1)
}
