//! Keep the opposite edge of a sorting bank available for pure supply.
//! A local side can carry the outside collectors straight out. The
//! remaining collectors turn into the shared aisle between facing rows.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Access {
    Front,
    Rear,
    /// Rear feed with the opposite order of lateral outlets.
    Opposite,
    Separate,
    Facing,
}

/// A return loop, a lane pair, or an intermediary cannot be reversed
/// just because it happens to contain the same item as an import.
pub(super) fn independent(c: &Cell, nets: &[Net]) -> bool {
    let mut inputs = c.pins.iter().filter(|p| !p.out);
    let (Some(p), None) = (inputs.next(), inputs.next()) else {
        return false;
    };
    let n = &nets[p.net];
    c.a.plan.branches[0].is_direct_drop
        && c.pins.len() >= 5
        && p.face == North
        && n.imports > EPS
        && n.sources.is_empty()
        && !n.has_tail()
        && n.pair.is_none()
}

/// Only the dedicated belt from the bank's socket to its last hand
/// may change direction. Extend shorter columns to their common back.
/// This grid belongs to a single trial. Discard it on any obstruction.
pub(super) fn reverse(
    grid: &mut GridBuilder,
    spec: &BeltSpec,
    x: i32,
    top: i32,
    last: i32,
) -> Result<()> {
    let mut past_end = false;
    for y in top..=last {
        if let Some(e) = grid.entity_at(x, y) {
            if past_end
                || e.name != spec.belt_name
                || e.direction != Some(South.as_u8())
                || e.control_behavior.is_some()
            {
                return Err("背面给料需要独立的直带".into());
            }
            let index = e.entity_number as usize - 1;
            grid.entities[index].direction = Some(North.as_u8());
        } else {
            if y == top || !grid.belt_tile_is_free(x, y) {
                return Err("背面给料缺少连续的入口".into());
            }
            past_end = true;
            belt(grid, spec, x, y, North)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) struct Span {
    /// First and last actual side-load in the direction of travel.
    pub(super) start: i32,
    end: i32,
}

impl Span {
    // Columns are visited in increasing x. Each interval belongs to a
    // single flow partition, even when a row has two different products.
    pub(super) fn tap(line: &mut Option<Self>, side: usize, x: i32) {
        let span = line.get_or_insert(Self { start: x, end: x });
        if side == 0 {
            span.start = x;
        } else {
            span.end = x;
        }
    }
}

/// Walk outwards from the shortest turn first. Each earlier turn
/// needs a column of its own, but can use free space inside the bank.
/// Keep both the landing and the approach to each side-load clear.
pub(super) fn outlets(
    grid: &GridBuilder,
    spans: &[[Option<Span>; 2]],
    taps: &[Point],
    y_at: impl Fn(usize) -> i32,
    flank: Direction,
) -> Result<Vec<[i32; 2]>> {
    let (left, _, right, _) = grid.occupied_bounds().ok_or("空分拣单元")?;
    let inner = usize::from(flank == West);
    let outside = if flank == West { left - 1 } else { right + 1 };
    let step = if inner == 0 { -1 } else { 1 };
    let mut next = None;
    let mut exits = vec![[outside; 2]; spans.len()];
    for (j, pair) in spans.iter().enumerate().rev() {
        let Some(span) = pair[inner] else { continue };
        let y = y_at(j);
        let mut x = span.end + step;
        if let Some(bound) = next
            && step * x < step * bound
        {
            x = bound;
        }
        while !(grid.belt_tile_is_free(x - step, y)
            && (0..=y).all(|v| grid.belt_tile_is_free(x, v))
            && taps.iter().all(|&(u, v)| v >= y || (x - u).abs() > 1))
        {
            x += step;
        }
        exits[j][inner] = x;
        next = Some(x + step);
    }
    Ok(exits)
}

/// One mixed belt can replace two only when every output, including
/// its flow partition, is identical. Keep both input pins and the two
/// original branch indices for the rate and beacon audits.
fn face_pair(a: &Cell, b: &Cell, base: &FactoryPlan, parts: &Parts<'_>) -> Option<Cell> {
    if a.sources.len() != 1
        || a.sources != b.sources
        || !a
            .pins
            .iter()
            .map(|p| (p.net, p.out))
            .eq(b.pins.iter().map(|p| (p.net, p.out)))
    {
        return None;
    }
    let mut group = empty_assembly(base);
    let mut links = Links::default();
    let (step, h) = sorting::through::paired(
        &mut group,
        &mut links,
        parts,
        [&a.a.plan.branches[0], &b.a.plan.branches[0]],
    )
    .ok()?;
    let mut pins = Vec::with_capacity(a.pins.len() + 1);
    for (&p, &q) in a.pins.iter().zip(&b.pins) {
        if p.out {
            pins.push(Pin {
                offset: step,
                rate: p.rate + q.rate,
                ..p
            });
        } else {
            pins.push(Pin { offset: 0, ..p });
            pins.push(Pin {
                offset: 2 * step,
                branch: 1,
                ..q
            });
        }
    }
    Some(Cell {
        a: group,
        wires: links.wires,
        pins,
        origin: (0, 0),
        size: (step * 2 + 1, h),
        sources: vec![a.sources[0], b.sources[0]],
        wet: false,
        margin: 0,
    })
}

pub(super) fn facing(mut rows: &[Cell], base: &FactoryPlan, parts: &Parts<'_>) -> Vec<Cell> {
    let mut out = vec![];
    while let Some((a, rest)) = rows.split_first() {
        if let Some((b, tail)) = rest.split_first()
            && let Some(pair) = face_pair(a, b, base, parts)
        {
            out.push(pair);
            rows = tail;
        } else {
            out.push(a.clone());
            rows = rest;
        }
    }
    out
}
