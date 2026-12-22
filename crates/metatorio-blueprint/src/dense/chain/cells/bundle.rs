//! Reduce parallel direct-output streams at their sources. Each
//! collector carries one material *and one flow partition*. No arbitrary
//! join across capacity cuts or between qualities is permitted.
use super::*;
mod approach;

pub(super) use approach::Access;
use approach::Span;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Packing {
    Full,
    Narrow,
    Balanced,
}

/// Only a consecutive block with a pure imported feed can expose
/// the back edge of the entire row. Capacity is checked per output
/// partition by `collect`, after optional pairing of opposite drops.
pub(super) fn long_run(g: &Graph, columns: usize) -> Option<usize> {
    g.cells
        .chunk_by(|a, b| a.sources == b.sources)
        .filter(|row| {
            row.len() > columns
                && row[0].a.plan.branches[0].item_outputs.len() >= 4
                && row.iter().all(|c| approach::independent(c, &g.nets))
        })
        .map(<[Cell]>::len)
        .max()
}

pub(super) fn group(
    g: &Graph,
    base: &FactoryPlan,
    parts: &Parts<'_>,
    limit: usize,
    packing: Packing,
    access: Access,
) -> Result<Graph> {
    // Consecutive banks face one another after a half turn. Alternate
    // the local lateral exit so the outer lane needn't turn back into
    // the factory. The router still decides how it reaches its sink.
    let mut flank = if access == Access::Opposite {
        East
    } else {
        West
    };
    let mut shared = false;
    let mut cells = vec![];
    let mut i = 0;
    while i < g.cells.len() {
        let c = &g.cells[i];
        if !c.a.plan.branches[0].is_direct_drop || c.pins.len() <= 2 {
            cells.push(c.clone());
            i += 1;
            continue;
        }
        if !matches!(access, Access::Separate | Access::Facing)
            || !approach::independent(c, &g.nets)
        {
            let mut rate = 0.;
            let span = g.cells[i..]
                .iter()
                .take_while(|z| {
                    z.sources == c.sources
                        && z.pins
                            .iter()
                            .map(|p| (p.out, p.net))
                            .eq(c.pins.iter().map(|p| (p.out, p.net)))
                })
                .count();
            let fit = g.cells[i..i + span]
                .iter()
                .take_while(|z| {
                    rate += z.pins.iter().filter(|p| p.out).map(|p| p.rate).sum::<f64>();
                    rate <= parts.speed * 0.45 + EPS
                })
                .count()
                .min(limit);
            if fit >= 2 && c.pins.iter().filter(|q| !q.out).count() == 1 {
                let n = balanced_prefix(span, fit);
                cells.push(sparse(&g.cells[i..i + n], &g.nets, base, parts)?);
                i += n;
                continue;
            }
        }
        let count = g.cells[i..]
            .iter()
            .take_while(|z| z.sources == c.sources)
            .count();
        let n = if packing == Packing::Balanced && c.high_fanout() {
            balanced_prefix(count, limit)
        } else {
            count.min(limit)
        };
        let rows = &g.cells[i..i + n];
        let outside = (access != Access::Front
            && rows.iter().all(|r| approach::independent(r, &g.nets)))
        .then_some(flank);
        if outside.is_some() {
            flank = flank.opposite();
        }
        let joined;
        let rows = if access == Access::Facing && outside.is_some() {
            joined = approach::facing(rows, base, parts);
            shared |= joined.len() < rows.len();
            &joined[..]
        } else {
            rows
        };
        cells.push(collect(
            rows,
            &g.nets,
            base,
            parts,
            packing == Packing::Narrow,
            outside,
        )?);
        i += n;
    }
    if access == Access::Facing && !shared {
        return Err("没有可以共带的相向列".into());
    }
    let mut graph = Graph {
        cells,
        nets: g.nets.clone(),
    };
    graph.reindex(&BTreeSet::new());
    Ok(graph)
}

/// Only spend the extra routing trial when a batch actually hid
/// the independent inlet of at least one eligible column.
pub(super) fn pooled(g: &Graph) -> bool {
    g.cells
        .iter()
        .any(|c| c.sources.len() > 1 && approach::independent(c, &g.nets))
}

/// Keep the minimum number of groups. Repeating this on the suffix
/// leaves the shortest group at most one column behind the longest.
fn balanced_prefix(count: usize, limit: usize) -> usize {
    count.div_ceil(count.div_ceil(limit))
}

// Batch neighbouring slow outlets before filtering. All drops have the
// exact same destinations, including quality and rate partition. The
// entire mixture must fit on one side of the collector.
fn sparse(rows: &[Cell], nets: &[Net], base: &FactoryPlan, parts: &Parts<'_>) -> Result<Cell> {
    let s = &parts.options.effective_belt_spec();
    let first = &rows[0];
    let input = first.pins.iter().find(|p| !p.out).ok_or("缺少混合组进料")?;
    let mut rates = BTreeMap::new();
    let mut total = 0.;
    let mut placement = Vec::new();
    let mut x = 3;
    let mut incoming = vec![];
    let mut outgoing = vec![];
    for c in rows {
        placement.push(Pose {
            x,
            y: 9,
            flip: false,
            mirror: false,
        });
        let inlet = c.pins.iter().find(|p| !p.out).ok_or("混合组缺少进料带")?;
        let outlet = c.pins.iter().find(|p| p.out).ok_or("混合组缺少出料带")?;
        if inlet.net != input.net
            || c.pins.iter().filter(|p| !p.out).count() != 1
            || c.pins.iter().any(|p| p.out && p.offset != outlet.offset)
        {
            return Err("不能合并独立的进料带或出料口".into());
        }
        incoming.push(x + inlet.offset);
        outgoing.push(x + outlet.offset);
        for p in &c.pins {
            if p.out {
                *rates.entry(p.net).or_insert(0.) += p.rate;
            } else {
                total += p.rate;
            }
        }
        x += c.size.0;
    }
    if rates.values().sum::<f64>() > parts.speed * 0.5 + EPS
        || total > parts.speed + EPS
        || s.max_underground_gap < 2
    {
        return Err("混合组运量超出限制".into());
    }
    let group = Graph {
        cells: rows.to_vec(),
        nets: vec![],
    };
    let (mut a, links) = group.place(base, &placement)?;
    let grid = &mut a.grid;
    let mut pins = vec![Pin {
        offset: 0,
        branch: 0,
        rate: total,
        ..*input
    }];
    run(grid, s, (0, 0), 5, South)?;
    let mut start = 0;
    for (i, (&u, &v)) in incoming.iter().zip(&outgoing).enumerate() {
        if i + 1 < rows.len() {
            run(grid, s, (start, 6), u - 2, East)?;
            splitter(grid, s, u - 1, 6, East, None, None)?;
            belt(grid, s, u, 7, South)?;
            start = u;
        } else {
            run(grid, s, (start, 6), u - 1, East)?;
            run(grid, s, (u, 6), 7, South)?;
        }
        belt(grid, s, u, 8, South)?;
        grid.place_underground_spec(s, v, 8, North, "input")
            .map_err(|e| e.to_string())?;
        grid.place_underground_spec(s, v, 5, North, "output")
            .map_err(|e| e.to_string())?;
    }
    let end = x.max(2 * rates.len() as i32 + 3);
    run(grid, s, (outgoing[0], 4), end - 1, East)?;
    run(grid, s, (end, 3), 4, North)?;
    belt(grid, s, end, 2, West)?;
    let mut col = end - 1;
    let len = rates.len();
    let spacing = 6_i32.min((end - 2) / len as i32).max(2);
    for (i, (net, rate)) in rates.into_iter().enumerate() {
        let offset = if i + 1 < len {
            splitter(grid, s, col, 1, West, Some("right"), Some(&nets[net].item))?;
            belt(grid, s, col - 1, 2, West)?;
            col - 1
        } else {
            belt(grid, s, col, 2, North)?;
            col
        };
        run(grid, s, (offset, 0), 1, North)?;
        pins.push(Pin {
            branch: 0,
            face: North,
            offset,
            out: true,
            net,
            rate,
        });
        if i + 1 < len && spacing > 2 {
            run(grid, s, (col - spacing + 1, 2), col - 2, West)?;
        }
        col -= spacing;
    }
    let (_, _, r, d) = grid.occupied_bounds().ok_or("空分拣单元")?;
    Ok(Cell {
        sources: rows
            .iter()
            .flat_map(|c| c.sources.iter().copied())
            .collect(),
        margin: 0,
        a,
        wires: links.wires,
        pins,
        origin: (0, 0),
        size: (r + 1, d + 1),
        wet: false,
    })
}

fn collect(
    rows: &[Cell],
    nets: &[Net],
    base: &FactoryPlan,
    parts: &Parts<'_>,
    narrow: bool,
    flank: Option<Direction>,
) -> Result<Cell> {
    let spec = &parts.options.effective_belt_spec();
    // One physical discharge may collect a pair of source columns.
    // The interval endpoints below count discharges, not plan rows.
    let mut first = 0;
    let offsets = rows
        .iter()
        .map(|c| {
            let start = first;
            first += c.sources.len();
            start
        })
        .collect::<Vec<_>>();
    let mut arcs = BTreeMap::new();
    for (i, c) in rows.iter().enumerate() {
        for pin in c.pins.iter().filter(|p| p.out) {
            let entry = arcs.entry(pin.net).or_insert((i, i, 0.));
            entry.1 = i;
            entry.2 += pin.rate;
        }
    }
    let mut order: Vec<_> = arcs.keys().copied().collect();
    // Only the interval between the first and last producer needs a
    // through line. Disjoint intervals can share a row and leave from
    // opposite ends, even if the signals happen to be different.
    order.sort_by_key(|&k| (std::cmp::Reverse(arcs[&k].0), k));
    let mut pairs = vec![];
    while let Some(first) = order.pop() {
        let (_, end, _) = arcs[&first];
        let second = {
            order
                .iter()
                .enumerate()
                .filter(|(_, k)| arcs[k].0 > end)
                .min_by_key(|(_, k)| (nets[**k].item != nets[first].item, arcs[k].0 - end))
                .map(|(j, _)| j)
        };
        pairs.push([Some(first), second.map(|i| order.remove(i))]);
    }
    pairs.reverse();
    let ml = pairs.iter().filter(|p| p[0].is_some()).count() as i32;
    let mr = pairs.iter().filter(|p| p[1].is_some()).count() as i32;
    let m = pairs.len() as i32;
    // Stagger the direction of alternating filters. Their exit turns
    // interlock, so each extra signal costs one row instead of two.
    let tight = m > 3;
    let pitch = if tight { 1 } else { 2 };
    let depth = pitch * (m - 1) + 4;
    let y_at = |j: usize| depth - 3 - pitch * j as i32;
    let hand = |j: usize| -> i32 {
        if tight && j % 2 == usize::from(narrow) {
            1
        } else {
            -1
        }
    };
    let mut left = ml + 2;
    let mut placement = vec![];
    for c in rows {
        placement.push(Pose {
            x: left,
            y: depth,
            flip: false,
            mirror: false,
        });
        let outlet = c.pins.iter().find(|p| p.out).ok_or("缺少出料带")?.offset;
        // A rear feed ends before the filters. Its last belt must
        // still miss the neighbour's first splitter, including its
        // otherwise unused second inlet.
        let gap = if tight && flank.is_none() { 5 } else { 2 };
        let pad = rows
            .get(placement.len())
            .and_then(|next| next.pins.iter().find(|p| !p.out))
            .map_or(0, |p| (outlet + gap - c.size.0 - p.offset).max(0));
        left += c.size.0 + pad;
    }
    let group = Graph {
        cells: rows.to_vec(),
        nets: vec![],
    };
    let (mut a, links) = group.place(base, &placement)?;
    let grid = &mut a.grid;
    let mut pins = vec![];
    let mut spans = vec![[None; 2]; pairs.len()];
    let last_y = grid.occupied_bounds().ok_or("空分拣单元")?.3;
    let mut holes = vec![];
    let mut taps = vec![];
    for (i, (c, p)) in rows.iter().zip(placement).enumerate() {
        let mut last = None;
        for &inlet in c.pins.iter().filter(|p| !p.out) {
            let u = p.x + inlet.offset;
            let face = if flank.is_some() {
                approach::reverse(grid, spec, u, depth, last_y)?;
                South
            } else {
                run(grid, spec, (u, 0), depth - 1, South)?;
                North
            };
            pins.push(Pin {
                branch: offsets[i] + inlet.branch,
                face,
                offset: u,
                ..inlet
            });
            last = Some(last.map_or(u, |q: i32| q.max(u)));
        }
        let u = last.ok_or("分类列无输入")?;
        let x = p.x + c.pins.iter().find(|p| p.out).ok_or("分类列无输出")?.offset;
        let mut count = c.pins.iter().filter(|p| p.out).count();
        for (j, pair) in pairs.iter().enumerate() {
            let y = y_at(j);
            // Bury the collector across the vertical feed, leaving a
            // power pocket between that feed and the sorting column.
            if c.pins.iter().filter(|p| !p.out).count() == 1
                && (flank.is_none() || c.a.plan.branches[0].beacon.is_some())
                && x - u >= 7
                && spec.max_underground_gap >= x - 4 - u
            {
                // A filter can extend through x + 1. If the tunnel
                // starting just before the inlet cannot also span the
                // filter, keep two adjacent mouths before its left tap.
                let end = x - 4 - i32::from(x - u + 2 > spec.max_underground_gap);
                for col in u + 1..end {
                    grid.reserve_unused_outlet(col, y);
                    holes.push((col, y));
                }
            }
            if count == 0 {
                continue;
            }
            if let Some((side, key)) = pair.iter().enumerate().find_map(|(side, t)| {
                t.filter(|&k| c.pins.iter().any(|q| q.out && q.net == k))
                    .map(|k| (side, k))
            }) {
                count -= 1;
                let filter = (count > 0).then_some(nets[key].item.as_str());
                let col = sorting::tap(grid, spec, (x, y), hand(j), pitch, filter)?;
                taps.push((col, y));
                Span::tap(&mut spans[j][side], side, col);
            } else {
                run(grid, spec, (x, y + 3 - pitch), y + 2, North)?;
            }
        }
    }
    if pins
        .iter()
        .any(|p| p.face == South && !grid.belt_tile_is_free(p.offset, depth - 1))
    {
        return Err("背面给料带末端接入了分拣器".into());
    }
    let side_pad = if tight && !narrow { 4 } else { 1 };
    let right = left + side_pad + mr;
    let turns_at = flank
        .map(|side| approach::outlets(grid, &spans, &taps, y_at, side))
        .transpose()?;
    let mut turns = [0, right];
    for (j, pair) in pairs.iter().enumerate() {
        for (side, item) in pair.iter().enumerate() {
            let Some(key) = *item else {
                continue;
            };
            let (owner, _, rate) = arcs[&key];
            let branch = offsets[owner];
            if rate > parts.speed * 0.5 + EPS {
                return Err("分类支路超出单侧带速".into());
            }
            let x = turns_at
                .as_ref()
                .map_or(turns[side], |positions| positions[j][side]);
            let y = y_at(j);
            let join = spans[j][side].ok_or("分类支路缺少落点")?.start;
            let dir = if side == 0 { West } else { East };
            let bend = flank != Some(dir);
            if side == 0 {
                run(grid, spec, (x + i32::from(bend), y), join, West)?;
                turns[side] += 1;
            } else {
                run(grid, spec, (join, y), x - i32::from(bend), East)?;
                turns[side] -= 1;
            }
            if bend {
                run(grid, spec, (x, 0), y, North)?;
            }
            pins.push(Pin {
                branch,
                face: if bend { North } else { dir },
                offset: if bend { x } else { y },
                out: true,
                net: key,
                rate,
            });
        }
    }
    for (x, y) in taps {
        if grid
            .entity_at(x, y)
            .is_none_or(|e| e.name != spec.belt_name)
        {
            return Err(format!("分拣落点必须在地面 {x},{y}"));
        }
    }
    for (u, v) in holes {
        grid.release_outlet(u, v);
    }
    let (l, _, r, d) = grid.occupied_bounds().ok_or("空分拣单元")?;
    for p in &mut pins {
        if matches!(p.face, North | South) {
            p.offset -= l;
        }
    }
    Ok(Cell {
        sources: rows
            .iter()
            .flat_map(|c| c.sources.iter().copied())
            .collect(),
        margin: 0,
        a,
        wires: links.wires,
        pins,
        origin: (l, 0),
        size: (r - l + 1, d + 1),
        wet: false,
    })
}

#[test]
fn balancing_keeps_the_fewest_collectors_without_a_short_tail() {
    for count in 1_usize..=128 {
        for limit in 1..=count {
            let mut left = count;
            let mut groups = vec![];
            while left > 0 {
                let n = balanced_prefix(left, limit);
                assert!((1..=limit.min(left)).contains(&n));
                groups.push(n);
                left -= n;
            }
            assert_eq!(groups.len(), count.div_ceil(limit));
            assert!(groups.iter().max().unwrap() - groups.iter().min().unwrap() <= 1);
        }
    }
}
