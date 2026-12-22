//! Partition whole filter outlets at lane capacity, then alternate the
//! side of each external merge to fit the joins between adjacent rows.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Outlet {
    pub x: i32,
    pub columns: usize,
}

/// Horizontal side loads have one lane available. For higher flows
/// two rows must meet the same boundary belt from opposite sides.
#[derive(Debug)]
struct Lane {
    rate: f64,
    taps: std::ops::Range<usize>,
}

struct Exit<'a> {
    key: &'a str,
    first: Lane,
    other: Option<Lane>,
    side: Direction,
    y: i32,
}

pub(super) struct Head<'a> {
    exits: Vec<Exit<'a>>,
    // (external belt, contributing mixed outlets) at each filter level.
    rows: Vec<Option<(usize, std::ops::Range<usize>)>>,
}

impl Head<'_> {
    pub(super) fn height(&self) -> i32 {
        self.rows.len() as i32 + 2
    }
}

/// An unpaired bank can end right at the final collector. A second
/// exit face then costs two extra columns beyond the three needed by
/// the last filter. Compare the full bounding areas, including the
/// machine rows and distribution at the far end.
pub(super) fn fit<'a>(
    products: &'a [(String, f64)],
    outlets: &[Outlet],
    speed: f64,
    width: i32,
    body: i32,
) -> Option<(Head<'a>, i32)> {
    let last = outlets.last()?.x;
    let both = width.max(last + 6);
    let folded = head(products, outlets, speed, true)?;
    if both > width {
        let one = width.max(last + 4);
        let straight = head(products, outlets, speed, false)?;
        if i64::from(one) * i64::from(straight.height() + body)
            <= i64::from(both) * i64::from(folded.height() + body)
        {
            return Some((straight, one));
        }
    }
    Some((folded, both))
}

fn head<'a>(
    products: &'a [(String, f64)],
    outlets: &[Outlet],
    speed: f64,
    interleave: bool,
) -> Option<Head<'a>> {
    let n = outlets.iter().map(|p| p.columns).sum::<usize>();
    let mut exits = Vec::new();
    for (key, r) in products {
        let belts = crate::boundary::minimum(*r, speed);
        if belts == 0 {
            return None;
        }
        // An outlet has one or two equal columns. Its filter is
        // indivisible. Group contiguous outlets without changing
        // any column's share of a product.
        let mut chunks = Vec::new();
        let mut first = 0;
        while first < outlets.len() {
            let mut end = first;
            let mut load = 0;
            while let Some(slot) = outlets.get(end) {
                let sum = load + slot.columns;
                if r * sum as f64 / n as f64 > speed * 0.5 + EPS {
                    break;
                }
                end += 1;
                load = sum;
            }
            if end == first {
                return None;
            }
            chunks.push(Lane {
                rate: r * load as f64 / n as f64,
                taps: first..end,
            });
            first = end;
        }
        if chunks.len() < belts || chunks.len() > 2 * belts {
            return None;
        }
        let doubles = chunks.len() - belts;
        let mut chunks = chunks.into_iter();
        for i in 0..belts {
            exits.push(Exit {
                key,
                first: chunks.next()?,
                other: if i < doubles {
                    Some(chunks.next()?)
                } else {
                    None
                },
                y: 0,
                side: West,
            });
        }
    }
    // Fill the gap in a west-facing pair with a signal leaving east.
    // Two pairs thus need four levels (ABAB), one pair and a single
    // need three (ABA). Their joins occupy different outer columns.
    let mut rows = Vec::new();
    let mut east = false;
    let mut next = 0;
    if interleave {
        exits.sort_by_key(|e| e.other.is_none());
    }
    for (i, exit) in exits.iter_mut().enumerate() {
        let first = if east { next - 2 } else { next };
        exit.side = if east { East } else { West };
        exit.y = first as i32 + i32::from(exit.other.is_some());
        let end = first + if exit.other.is_some() { 3 } else { 1 };
        next = next.max(end);
        rows.resize(next, None);
        rows[first] = Some((i, exit.first.taps.clone()));
        if let Some(other) = &exit.other {
            rows[first + 2] = Some((i, other.taps.clone()));
        }
        east = interleave && !east && exit.other.is_some();
    }
    Some(Head { rows, exits })
}

pub(super) fn classify(
    a: &mut Assembly,
    s: &BeltSpec,
    head: Head<'_>,
    outlets: &[Outlet],
    width: i32,
    phase: i32,
) -> Result<()> {
    let g = &mut a.grid;
    let mut taps = vec![vec![]; head.rows.len()];
    for (i, p) in outlets.iter().enumerate() {
        let x = p.x;
        let mut started = false;
        for (j, row) in head.rows.iter().enumerate() {
            let y = j as i32;
            let Some((id, _)) = row.as_ref().filter(|(_, taps)| taps.contains(&i)) else {
                if started {
                    belt(g, s, x, y + 2, North)?;
                }
                continue;
            };
            // Stagger adjacent filter exits so each new product adds
            // a single tile to the head, including on even footprints.
            let d = if (y + phase) % 2 == 0 { 1 } else { -1 };
            let filter = started.then_some(head.exits[*id].key);
            taps[j].push(tap(g, s, (x, y), d, 1, filter)?);
            started = true;
        }
    }
    for (j, tap) in taps.iter().enumerate() {
        let y = j as i32;
        let Some((id, _)) = &head.rows[j] else {
            continue;
        };
        let exit = &head.exits[*id];
        let shift = if exit.other.is_some() { 2 } else { 0 };
        let (start, end) = if exit.side == East {
            (tap[0], width - shift - 1)
        } else {
            (shift, tap[tap.len() - 1])
        };
        if start > end {
            return Err("分类出口没有回转空间".into());
        }
        run(g, s, (start, y), end, exit.side)?;
        if tap
            .iter()
            .any(|&x| g.entity_at(x, y).is_none_or(|e| e.name != s.belt_name))
        {
            return Err("分类汇入点被地下带占用".into());
        }
    }
    for e in &head.exits {
        if e.other.is_some() {
            let col = if e.side == West { 1 } else { width - 2 };
            belt(g, s, col, e.y - 1, South)?;
            belt(g, s, col, e.y + 1, North)?;
            let start = if e.side == West { 0 } else { col };
            run(g, s, (start, e.y), start + 1, e.side)?;
        }
    }
    for e in head.exits {
        let rate = e.first.rate + e.other.map_or(0., |q| q.rate);
        let x = if e.side == West { 0 } else { width - 1 };
        a.connector(e.key, rate, true, (x, e.y), e.side);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn outlets(weights: &[usize]) -> Vec<Outlet> {
        weights
            .iter()
            .enumerate()
            .map(|(i, &columns)| Outlet {
                x: 7 + 14 * i as i32,
                columns,
            })
            .collect()
    }

    #[test]
    fn interleaved_joins_preserve_capacity_and_signal_ownership() {
        let items = [
            ("beads@rare".to_string(), 140.),
            ("bits".into(), 105.),
            ("ash".into(), 6.),
            ("clay".into(), 90.),
        ];
        let taps = outlets(&[2; 8]);
        let plain = head(&items, &taps, 80., false).unwrap();
        let mixed = head(&items, &taps, 80., true).unwrap();
        assert!(mixed.rows.len() < plain.rows.len());
        assert_eq!(mixed.rows.len(), 11);
        assert_eq!(mixed.exits.len(), 7);
        for (key, total) in &items {
            let mut visits = vec![0; taps.len()];
            let mut rate = 0.;
            for exit in mixed.exits.iter().filter(|e| e.key == key) {
                let mut belt = 0.;
                for lane in std::iter::once(&exit.first).chain(exit.other.as_ref()) {
                    assert!(lane.rate <= 40. + EPS);
                    for i in lane.taps.clone() {
                        visits[i] += 1;
                    }
                    belt += lane.rate;
                }
                assert!(belt <= 80. + EPS);
                rate += belt;
            }
            assert!(visits.iter().all(|n| *n == 1));
            assert!((rate - total).abs() < EPS);
        }
    }

    #[test]
    fn an_extra_join_face_must_pay_for_its_full_width() {
        let items = [("slag".to_string(), 48.), ("ash".into(), 44.)];
        let taps = outlets(&[1, 1, 1, 1]);
        let width = taps.last().unwrap().x + 1;
        let (short, w) = fit(&items, &taps, 60., width, 10).unwrap();
        assert_eq!(w, width + 5);
        assert_eq!(short.rows.len(), 4);
        let (long, w) = fit(&items, &taps, 60., width, 100).unwrap();
        assert_eq!(w, width + 3);
        assert_eq!(long.rows.len(), 6);
    }

    #[test]
    fn a_boundary_belt_must_fit_whole_filter_outputs() {
        let item = [("chips".into(), 80.)];
        assert!(head(&item, &outlets(&[1, 2, 1]), 80., true).is_none());
        let p = head(&item, &outlets(&[2, 2]), 80., true).unwrap();
        assert_eq!(p.exits.len(), 1);
        assert!(p.exits[0].other.is_some());
    }
}
