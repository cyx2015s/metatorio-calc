//! Co-route identical customer sets on opposite lanes. The two original
//! item balances stay in the graph, even where their sockets coincide.
use super::*;

fn combine_cell(c: &Cell, i: usize, j: usize, spec: &BeltSpec, ratio: f64) -> Option<Cell> {
    if !c.wires.is_empty() || !c.a.report.metered_inputs.is_empty() {
        return None;
    }
    let mut out = c.clone();
    let mut remove = BTreeSet::new();
    let mut fill = Vec::new();
    let (l, t) = c.origin;
    // A cell can serve two distinct branches from the same pair.
    // Each receiving branch must still have exactly one physical pair.
    let mut matched = BTreeSet::new();
    for (first, p) in c
        .pins
        .iter()
        .enumerate()
        .filter(|(_, p)| p.net == i && !p.out)
    {
        let mut seconds = c
            .pins
            .iter()
            .enumerate()
            .filter(|(_, q)| q.net == j && !q.out && q.branch == p.branch);
        let (second, q) = seconds.next()?;
        if !matched.insert(second)
            || seconds.next().is_some()
            || p.face != North
            || q.face != North
            || (p.offset - q.offset).abs() != 2
            || (p.rate * ratio - q.rate).abs() > EPS
        {
            return None;
        }
        let x = l + (p.offset + q.offset) / 2;
        let mut y = t;
        let is = |x, y, d: Direction| {
            c.a.grid.entity_at(x, y).is_some_and(|e| {
                e.name == spec.belt_name
                    && e.direction.unwrap_or(0) == d as u8
                    && e.control_behavior.is_none()
            })
        };
        while is(x - 1, y, South) && is(x + 1, y, South) && c.a.grid.belt_tile_is_free(x, y) {
            remove.extend([(x - 1, y), (x + 1, y)]);
            fill.push((x, y));
            y += 1;
        }
        if y == t || !is(x - 1, y, East) || !is(x + 1, y, West) || !is(x, y, South) {
            return None;
        }
        // No arm along the approach to the old join.
        if c.a.report.branch_layouts[p.branch].machine_rows?.0 <= y {
            return None;
        }
        remove.extend([(x - 1, y), (x + 1, y)]);
        out.pins[first].offset = x - l;
        out.pins[second].offset = x - l;
    }
    if fill.is_empty() || matched.len() != c.pins.iter().filter(|p| p.net == j && !p.out).count() {
        return None;
    }
    let ids = out.a.grid.retain_unwired(|e| {
        !remove.contains(&(e.position.x.floor() as i32, e.position.y.floor() as i32))
    });
    for (id, _, _) in &mut out.a.machines {
        *id = ids[*id as usize];
        if *id == 0 {
            return None;
        }
    }
    for (x, y) in fill {
        belt(&mut out.a.grid, spec, x, y, South).ok()?;
    }
    Some(out)
}

pub(in super::super) fn expose(g: &mut Graph, parts: &Parts<'_>) {
    let eligible = |n: &Net| {
        n.imports <= EPS
            && !n.has_tail()
            && n.pair.is_none()
            && !n.sources.is_empty()
            && n.sinks.len() >= 2
            && parts.ports.spoil_ticks(&n.item).is_none()
    };
    let mut done = BTreeSet::new();
    let spec = parts.options.effective_belt_spec();
    for (i, l) in g.nets.iter().enumerate() {
        if !eligible(l) || done.contains(&i) {
            continue;
        }
        for (j, r) in g.nets.iter().enumerate().skip(i + 1) {
            if !eligible(r) || done.contains(&j) || l.sinks != r.sinks || l.item == r.item {
                continue;
            }
            let ids = l.sinks.iter().copied().collect::<BTreeSet<_>>();
            if l.sources.iter().chain(&r.sources).any(|a| ids.contains(a)) {
                continue;
            }
            let amount = |k| {
                ids.iter()
                    .flat_map(|&id| &g.cells[id].pins)
                    .filter(|p| p.net == k && !p.out)
                    .map(|p| p.rate)
                    .sum::<f64>()
            };
            let (a, b) = (amount(i), amount(j));
            if a.min(b) <= EPS || a.max(b) > parts.speed * 0.5 + EPS {
                continue;
            }
            let equal = ids
                .iter()
                .flat_map(|&id| &g.cells[id].pins)
                .filter(|p| p.net == i && !p.out)
                .all(|p| (p.rate * l.sinks.len() as f64 - a).abs() < EPS);
            let outlet = ids.iter().all(|&id| {
                g.cells[id]
                    .pins
                    .iter()
                    .filter(|p| p.out)
                    .all(|p| g.nets[p.net].sinks.is_empty())
            });
            // A lane cannot meter its two ingredients independently.
            // Share only terminal, equal-rate draws. Intermediate
            // consumers must retain their own controls.
            if !equal || !outlet {
                continue;
            }
            if let Some(cells) = ids
                .iter()
                .map(|&id| combine_cell(&g.cells[id], i, j, &spec, b / a))
                .collect::<Option<Vec<_>>>()
            {
                for (id, c) in ids.into_iter().zip(cells) {
                    g.cells[id] = c;
                }
                done.extend([i, j]);
                break;
            }
        }
    }
}

fn junction_pair(
    a: &mut Assembly,
    s: &BeltSpec,
    space: &mut Space,
    heads: [End; 2],
    goal: Point,
    wires: &mut Vec<Wire>,
) -> Result<End> {
    let (x, y) = center(&heads);
    struct Junction {
        cost: i32,
        p: Point,
        dir: Direction,
        spots: Vec<Point>,
        ends: [End; 2],
        out: End,
    }
    let mut best: Option<Junction> = None;
    for dist0 in 0..=22i32 {
        for dx in -dist0..=dist0 {
            let dy = dist0 - dx.abs();
            for sign in [-1, 1] {
                let p = (x + dx, y + dy * sign);
                if !space.free(p) {
                    continue;
                }
                for dir in [North, South, East, West] {
                    let axis = if matches!(dir, North | South) {
                        East
                    } else {
                        South
                    };
                    for order in [-1, 1] {
                        let ends = [axis, axis.opposite()]
                            .map(|d| if order > 0 { d } else { d.opposite() })
                            .map(|d| End {
                                p: advance(p, d, -1),
                                dir: d,
                            });
                        let out = End {
                            p: advance(p, dir, 1),
                            dir,
                        };
                        let mut spots = vec![p];
                        for (z, k) in [(ends[0], -1), (ends[1], -1), (out, 1)] {
                            spots.extend([z.p, advance(z.p, z.dir, k)]);
                        }
                        if !spots.iter().all(|&p| space.free(p)) {
                            continue;
                        }
                        let cost = dist(out.p, goal)
                            + junction_distance(heads[0], ends[0], true)
                            + junction_distance(heads[1], ends[1], true)
                            + space.penalty(p, p, 4);
                        if best.as_ref().is_none_or(|j| j.cost > cost) {
                            best = Some(Junction {
                                cost,
                                p,
                                dir,
                                spots,
                                ends,
                                out,
                            });
                        }
                    }
                }
            }
        }
        if best.is_some() && dist0 >= 8 {
            break;
        }
    }
    let Junction {
        p,
        dir: d,
        spots,
        ends,
        out,
        ..
    } = best.ok_or("两路原料之间没有合带空位")?;
    for tile in spots {
        space.mark(tile)?;
    }
    space.rim(advance(p, d, -1));
    belt(&mut a.grid, s, p.0, p.1, d)?;
    for (from, to) in heads.into_iter().zip(ends) {
        wires.push(Wire { from, to });
    }
    Ok(out)
}

pub(super) fn merge(
    a: &mut Assembly,
    s: &BeltSpec,
    space: &mut Space,
    wires: &mut Vec<Wire>,
    src: &mut [Vec<End>],
    dst: &[Vec<(End, usize)>],
    pair: (usize, usize),
) -> Result<()> {
    let (i, j) = pair;
    if src[i].is_empty()
        || src[j].is_empty()
        || dst[i].len() != dst[j].len()
        || dst[i]
            .iter()
            .zip(&dst[j])
            .any(|((e, k), (f, m))| e.p != f.p || e.dir != f.dir || k != m || *k == usize::MAX)
    {
        return Err("合带需求位置不一致".into());
    }
    let goal = center(&dst[i].iter().map(|(p, _)| *p).collect::<Vec<_>>());
    let mut heads = Vec::new();
    for k in [i, j] {
        heads.push(reduce(a, s, space, wires, &mut src[k], goal, None)?);
    }
    let out = junction_pair(a, s, space, [heads[0], heads[1]], goal, wires)?;
    src[i] = vec![out];
    Ok(())
}
