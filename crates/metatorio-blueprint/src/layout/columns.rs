//! A short double row can occupy twice the width of a single column
//! without setting the factory's height. Use the actual positions in
//! the first routing pass to price both choices at every height break.
use crate::{BusPlan, FluidPortRegistry, LayoutReport};

struct Narrowing {
    branch: usize,
    bottom: i32,
    saving: i32,
}

/// For a fixed height, take every eligible width reduction that fits.
/// Only increases in the available bottom can add another column.
/// A candidate still has to be routed, compacted and checked in full.
fn choose(
    mut changes: Vec<Narrowing>,
    width: i32,
    top: i32,
    bottom: i32,
    count: usize,
) -> Option<Vec<bool>> {
    changes.sort_by_key(|c| c.bottom);
    let mut best_area = i64::from(width) * i64::from(bottom - top + 1);
    let mut best = 0;
    let mut new_width = width;
    for (i, c) in changes.iter().enumerate() {
        new_width -= c.saving;
        let area = i64::from(new_width) * i64::from(bottom.max(c.bottom) - top + 1);
        if area < best_area {
            best_area = area;
            best = i + 1;
        }
    }
    if best == 0 {
        return None;
    }
    let mut narrow = vec![false; count];
    for c in &changes[..best] {
        narrow[c.branch] = true;
    }
    Some(narrow)
}

pub(crate) fn narrow(
    plan: &BusPlan,
    layout: &LayoutReport,
    ports: &FluidPortRegistry,
) -> Option<Vec<bool>> {
    if !crate::extract::can_change_columns(plan, ports) {
        return None;
    }
    let (width, top, bottom) = if let Some(report) = &layout.compaction {
        (
            report.straight_width,
            report.baseline_bounds.1,
            report.baseline_bounds.3,
        )
    } else {
        let (x, y, xx, yy) = layout.bounding_box;
        (xx - x + 1, y, yy)
    };
    let mut changes = Vec::new();
    for (b, area) in plan.branches.iter().zip(&layout.branch_layouts) {
        // Direct drops, shared center belts, and feedback loops have
        // specific exit routing. Leave their pickup geometry unchanged.
        if !area.is_double_row
            || b.is_direct_drop
            || b.item_inputs.len() > 2
            || b.item_outputs.len() != 1
            || !b.catalyst_items.is_empty()
            || b.item_inputs
                .iter()
                .chain(&b.item_outputs)
                .any(|(k, _)| ports.spoil_ticks(k).is_some())
        {
            continue;
        }
        let (lo, hi) = area.machine_rows?;
        let first = if area.rotated {
            crate::compact::FOLD_Y - hi
        } else {
            lo
        };
        let pitch = (hi - lo + 1) / b.machine_count.div_ceil(2) as i32;
        let single_height = pitch * b.machine_count as i32;
        // Narrow only short blocks. A long vertical feeder with many
        // consecutive pickups can have excellent area but leave the far
        // end idle while the first machines fill their buffers. Keep both
        // sides once the new column would exceed twice the old block width.
        let span = layout
            .compaction
            .as_ref()
            .and_then(|r| r.straight_branch_widths.get(b.index).copied())
            .unwrap_or(area.x_end - area.x_start + 1);
        if single_height > 2 * span {
            continue;
        }
        // At or below one piece every two seconds, a fully loaded row
        // has little ability to recover from several missed pickups.
        // Keep the short, parallel feeders for that row.
        if b.exact_machines >= 0.97 * b.machine_count as f64 - 1e-8
            && b.item_outputs[0].1 <= 0.5 + 1e-8
            && b.item_outputs[0].1 / b.exact_machines < 0.2
        {
            continue;
        }
        // The second machine and its outer inserter and belts disappear.
        // Crossing constraints may consume part of that gain.
        let saving = (b.footprint.0 + 1 + b.item_inputs.len() as i32)
            .min((area.x_end - area.x_start + 1) / 2);
        if saving > 0 && pitch > 0 {
            changes.push(Narrowing {
                branch: b.index,
                bottom: first + single_height - 1,
                saving,
            });
        }
    }
    choose(changes, width, top, bottom, plan.branches.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_height_growth_only_when_total_savings_cover_it() {
        let change = |branch, bottom, saving| Narrowing {
            branch,
            bottom,
            saving,
        };
        assert_eq!(choose(vec![change(0, 14, 5)], 90, 0, 9, 1), None);
        // Either of 1 or 2 in isolation would make the area worse.
        // Together they are worth paying for one more row.
        let set = vec![
            change(0, 7, 2),
            change(3, 20, 10),
            change(2, 10, 6),
            change(1, 10, 6),
        ];
        assert_eq!(
            choose(set, 100, 0, 9, 4),
            Some(vec![true, true, true, false])
        );
        assert_eq!(
            choose(vec![change(0, 9, 5)], 50, 1, 9, 2),
            Some(vec![true, false])
        );
    }
}
