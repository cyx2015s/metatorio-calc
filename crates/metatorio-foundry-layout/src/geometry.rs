use crate::{Mixer, Site};
use metatorio_tasks::check_cancelled;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::BTreeMap;

/// Top left of the reserved rectangle, not of the inner equipment.
/// X grows right, Y grows down. Rectangles are half-open at right and bottom.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grid {
    pub machine: String,
    pub origin: [u64; 2],
    pub columns: u64,
    pub rows: u64,
}

#[derive(Debug, Serialize)]
pub struct Space {
    pub width: u64,
    pub height: u64,
    /// Totals can exceed u64 even when every coordinate is representable.
    #[serde(serialize_with = "area")]
    pub machine_tiles: u128,
    #[serde(serialize_with = "area")]
    pub reserved_tiles: u128,
}

fn area<S: Serializer>(tiles: &u128, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(tiles)
}

fn overflow() -> String {
    "设备数量或布局坐标超出 64 位整数范围。".into()
}

fn full_area(m: &Mixer<'_>, [w, h]: [u64; 2]) -> u128 {
    // Native dimensions fit u16 and each side adds at most one strip.
    u128::from(m.count) * u128::from(w) * u128::from(h)
}

/// Pack complete bands plus a final partial band per type, never a
/// padded grid. A height-only constraint transposes the band traversal
/// without changing any machine orientation. This is a heuristic.
pub fn rows(mixers: &[Mixer<'_>], site: Site) -> Result<Vec<Grid>, String> {
    site.validate()?;
    let vertical = site.max_width.is_none() && site.max_height.is_some();
    let limit = if let Some(limit) = site.max_width.or(site.max_height) {
        limit
    } else {
        let mut tiles = 0u128;
        let mut widest = 0;
        for m in mixers {
            tiles = tiles
                .checked_add(full_area(m, m.cell))
                .ok_or_else(overflow)?;
            widest = widest.max(m.cell[0]);
        }
        widest.max(tiles.isqrt() as u64)
    };
    let mut grids = Vec::new();
    let mut next = 0u64;
    for m in mixers {
        check_cancelled()?;
        let [w, h] = m.cell;
        let (step, stride, dimension) = if vertical {
            (h, w, "高度")
        } else {
            (w, h, "宽度")
        };
        let across = m.count.min(limit.checked_div(step).ok_or_else(overflow)?);
        if across == 0 {
            return Err(format!(
                "设备 {} 含预留格的{dimension}为 {step}，无法放入{dimension}为 {limit} 的场地。",
                m.machine,
            ));
        }
        for (n, bands) in [(across, m.count / across), (m.count % across, 1)] {
            if n == 0 {
                continue;
            }
            let (origin, columns, rows) = if vertical {
                ([next, 0], bands, n)
            } else {
                ([0, next], n, bands)
            };
            grids.push(Grid {
                machine: m.machine.into(),
                origin,
                columns,
                rows,
            });
            next = next
                .checked_add(stride.checked_mul(bands).ok_or_else(overflow)?)
                .ok_or_else(overflow)?;
        }
    }
    Ok(grids)
}

pub(super) fn verify(
    mixers: &[Mixer<'_>],
    site: Site,
    grids: &[Grid],
) -> Result<(Space, u64), String> {
    let mut remaining = BTreeMap::new();
    let mut total = 0u64;
    let mut space = Space {
        width: 0,
        height: 0,
        machine_tiles: 0,
        reserved_tiles: 0,
    };
    for m in mixers {
        total = total.checked_add(m.count).ok_or_else(overflow)?;
        remaining.insert(m.machine, (m.cell, m.count));
        space.machine_tiles += full_area(m, m.size);
        space.reserved_tiles += full_area(m, m.cell) - full_area(m, m.size);
    }

    let mut events = Vec::new();
    for (index, grid) in grids.iter().enumerate() {
        check_cancelled()?;
        let name = grid.machine.as_str();
        let Some(([w, h], count)) = remaining.get_mut(name) else {
            return Err(format!("布局包含不在求解清单中的设备 {name}。"));
        };
        let n = grid.columns.checked_mul(grid.rows).ok_or_else(overflow)?;
        if n == 0 || n > *count {
            return Err(format!(
                "设备 {name} 的网格台数 {n} 无效，尚应放置 {count} 台。"
            ));
        }
        *count -= n;
        let [x, y] = grid.origin;
        let right = x
            .checked_add(w.checked_mul(grid.columns).ok_or_else(overflow)?)
            .ok_or_else(overflow)?;
        let bottom = y
            .checked_add(h.checked_mul(grid.rows).ok_or_else(overflow)?)
            .ok_or_else(overflow)?;
        space.width = space.width.max(right);
        space.height = space.height.max(bottom);
        events.push((x, true, y, bottom, index));
        events.push((right, false, y, bottom, index));
    }
    for (name, (_, n)) in remaining {
        if n != 0 {
            return Err(format!("布局缺少 {n} 台设备 {name}。"));
        }
    }
    if site.max_width.is_some_and(|w| w < space.width)
        || site.max_height.is_some_and(|h| h < space.height)
    {
        return Err(format!(
            "本次排布需要 {} × {} 格，超出场地范围。可调整边界或尝试另一种排布。",
            space.width, space.height,
        ));
    }

    // At equal x, remove ending rectangles before admitting new ones.
    // The active y intervals are disjoint, so only the last one starting
    // before bottom can intersect a new interval. No per-cell expansion.
    events.sort_unstable();
    let mut active = BTreeMap::new();
    for (_, begin, top, bottom, i) in events {
        check_cancelled()?;
        if !begin {
            active.remove(&top);
            continue;
        }
        if let Some((_, &(end, j))) = active.range(..bottom).next_back()
            && end > top
        {
            return Err(format!("网格 {j} 与 {i} 的设备或预留接入格重叠。"));
        }
        active.insert(top, (bottom, i));
    }
    Ok((space, total))
}
