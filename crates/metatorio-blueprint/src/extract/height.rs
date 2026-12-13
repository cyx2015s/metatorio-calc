//! Opt for more, shorter parallel columns when a small part of the
//! factory determines its height. Reuse the completed routing as a cost
//! estimate. The caller routes and verifies the alternate plan for real.
use super::{balance, recycling, scaled_branch};
use crate::{BusPlan, FluidPortRegistry, LayoutReport, band_pressure};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy)]
struct Column {
    width: usize,
    pitch: usize,
    rows: usize,
    sides: usize,
    max_parts: usize,
}

impl Column {
    fn height(self) -> usize {
        self.pitch * self.rows
    }
    fn parts(self, height: usize) -> Option<usize> {
        if height >= self.height() {
            return Some(1);
        }
        if self.max_parts < 2 || height < self.pitch {
            return None;
        }
        let count = self.rows.div_ceil(height / self.pitch);
        (count <= self.max_parts).then_some(count)
    }

    // Preserve pairs on a two-sided branch. Splitting six machines 3+3
    // wastes two rows. The remaining odd machine belongs to the last part.
    fn groups(self, machines: usize, parts: usize) -> impl Iterator<Item = usize> {
        let base = self.rows / parts;
        (0..parts).map(move |i| {
            let rows = base + usize::from(i < self.rows % parts);
            let empty = if i + 1 == parts {
                self.rows * self.sides - machines
            } else {
                0
            };
            rows * self.sides - empty
        })
    }
}

// Estimated straight width times height including the fixed belt and
// underground routing space. Between changes in the number of required
// rows the best target is always at a row boundary.
fn shape(columns: &[Column], width: usize, height: usize) -> Option<Vec<usize>> {
    let peak = columns.iter().map(|c| c.height()).max()?;
    let overhead = height.saturating_sub(peak);
    let mut best = (width as u128 * height as u128, width);
    let mut choice = None;
    let mut levels = BTreeSet::new();
    for &column in columns {
        // Jump between distinct values of ceil(rows / parts).
        let mut k = 1;
        while k <= column.max_parts {
            let rows = column.rows.div_ceil(k);
            levels.insert(column.pitch * rows);
            if rows == 1 {
                break;
            }
            k = 1 + (column.rows - 1) / (rows - 1);
        }
    }
    for target in levels {
        let mut total_width = width;
        let mut total_body = 0;
        let mut parts = Vec::new();
        for &col in columns {
            let Some(n) = col.parts(target) else {
                break;
            };
            total_width += (n - 1) * col.width;
            total_body = total_body.max(col.rows.div_ceil(n) * col.pitch);
            parts.push(n);
        }
        if parts.len() != columns.len() || total_body >= peak {
            continue;
        }
        let score = (
            total_width as u128 * (overhead + total_body) as u128,
            total_width,
        );
        if score < best {
            best = score;
            choice = Some(parts);
        }
    }
    choice
}

// A chain of splitter taps can initially halve the residual supply
// at each new consumer. Until the preceding belts fill up, the final
// column can receive only 1/2^(n-1). Preserve an empirically useful
// replenishment rate (15 items/minute, twice that for backflow). The
// supply of externally fed items is independent of upstream crafting.
fn feed_limit(plan: &BusPlan, index: usize, rows: usize) -> usize {
    let mut limit = rows;
    let branch = &plan.branches[index];
    let terminal = branch
        .item_outputs
        .iter()
        .any(|(product, _)| plan.target_outputs.iter().any(|(k, _)| k == product));
    for (key, rate) in &branch.item_inputs {
        if plan.external_items.iter().any(|(k, _)| k == key) {
            continue;
        }
        // On slow sinks (at most one unit per ten seconds per machine),
        // belt and hand buffers take minutes to fill. Keep the initial
        // split at most two ways, counting the columns already required
        // by a different high-volume ingredient. This only constrains
        // optional height splits, never a mandatory capacity split.
        if terminal && *rate <= 0.1 * branch.machine_count as f64 + 1e-9 {
            let parallel = plan.branches.iter().enumerate().any(|(i, other)| {
                i != index
                    && other.recipe == branch.recipe
                    && other.item_inputs.iter().any(|(k, _)| k == key)
            });
            if parallel {
                return 1;
            }
            limit = limit.min(2);
        }
        let reverse = plan
            .bus_opt
            .segment_flows
            .iter()
            .find(|f| !f.is_fluid && &f.resource == key)
            .and_then(|f| f.cut_net_flows.get(index + 1))
            .is_some_and(|v| *v < -1e-6);
        let minimum = if reverse { 0.5 } else { 0.25 };
        let mut parts = 1;
        let mut available = *rate;
        while parts < limit && available * 0.5 + 1e-9 >= minimum {
            parts += 1;
            available *= 0.5;
        }
        limit = parts;
    }
    limit
}

pub(crate) fn can_change_columns(plan: &BusPlan, ports: &FluidPortRegistry) -> bool {
    plan.cold_start_loops.is_empty()
        && recycling::variable_products(&plan.branches, ports).is_empty()
}

pub(crate) fn height_candidate(
    original: &BusPlan,
    report: &LayoutReport,
    ports: &FluidPortRegistry,
    speed: f64,
) -> Option<BusPlan> {
    if !can_change_columns(original, ports) {
        return None;
    }
    let columns = original
        .branches
        .iter()
        .zip(&report.branch_layouts)
        .enumerate()
        .map(|(i, (b, area))| {
            let sides = if area.is_double_row { 2 } else { 1 };
            let rows = b.machine_count.div_ceil(sides);
            let (lo, hi) = area.machine_rows?;
            let pitch = (hi - lo + 1) as usize / rows;
            let width = report
                .compaction
                .as_ref()
                .and_then(|c| c.straight_branch_widths.get(i).copied())
                .unwrap_or(area.x_end - area.x_start + 1)
                .max(1) as usize;
            let can_split = rows > 1
                && b.beacon.is_none()
                && !b.is_direct_drop
                && !b.is_spoil_buffer
                && b.catalyst_items.is_empty()
                && b.item_inputs.len() <= 4
                && !b
                    .item_inputs
                    .iter()
                    .chain(&b.item_outputs)
                    .any(|(k, _)| ports.spoil_ticks(k).is_some());
            let max_parts = if can_split {
                feed_limit(original, i, rows)
            } else {
                1
            };
            Some(Column {
                width,
                pitch,
                rows,
                sides,
                max_parts,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let (width, height) = if let Some(c) = &report.compaction {
        (
            c.straight_width,
            c.baseline_bounds.3 - c.baseline_bounds.1 + 1,
        )
    } else {
        let (x, y, xx, yy) = report.bounding_box;
        (xx - x + 1, yy - y + 1)
    };
    let division = shape(&columns, width as usize, height as usize)?;
    let mut plan = original.clone();
    plan.branches.clear();
    for ((b, c), parts) in original.branches.iter().zip(columns).zip(division) {
        for count in c.groups(b.machine_count, parts) {
            let mut sub = scaled_branch(b, count as f64 / b.machine_count as f64, count);
            sub.index = plan.branches.len();
            plan.branches.push(sub);
        }
    }
    balance::rebuild(&mut plan, ports, speed, original.bus_opt.allocation);
    let before = band_pressure(original);
    let after = band_pressure(&plan);
    (after.reverse_tracks <= before.reverse_tracks
        && after.split_transfers <= before.split_transfers)
        .then_some(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_routing_cost_and_pairing_limit_splits() {
        let high = Column {
            width: 10,
            pitch: 4,
            rows: 20,
            sides: 1,
            max_parts: 20,
        };
        let short = Column {
            width: 120,
            rows: 5,
            ..high
        };
        assert_eq!(shape(&[high, short], 130, 105), Some(vec![4, 1]));
        assert_eq!(shape(&[high, high], 20, 105), None);
        let fixed = Column {
            max_parts: 1,
            ..high
        };
        assert_eq!(shape(&[fixed, short], 130, 105), None);
        let both = Column {
            rows: 3,
            sides: 2,
            ..high
        };
        assert_eq!(both.groups(6, 2).collect::<Vec<_>>(), [4, 2]);
        assert_eq!(both.groups(5, 2).collect::<Vec<_>>(), [4, 1]);
    }
}
