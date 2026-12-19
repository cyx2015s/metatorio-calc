//! Give repeated operations a chance to share contact faces even on small
//! boards. A run has a common set of material connections, regardless of
//! the recipe or machine prototype. Fold a walk through those connections
//! into parallel lines. No belts, arm positions or ports are prescribed.
use super::*;
use placement::Random;

#[derive(Clone, Copy)]
struct Run {
    first: usize,
    len: usize,
    nets: ContactMask,
}

fn groups(p: &Problem<'_>) -> (Vec<Run>, ContactMask) {
    let nets = placement::contact_masks(p);
    let mut internal = ContactMask::default();
    for (i, net) in p.nets.iter().enumerate() {
        if !net.sources.is_empty() && !net.sinks.is_empty() {
            internal.insert(i);
        }
    }
    let mut runs: Vec<Run> = Vec::new();
    for (i, mask) in nets.into_iter().enumerate() {
        if let Some(last) = runs.last_mut()
            && last.nets == mask
            && p.units[last.first].index == p.units[i].index
        {
            last.len += 1;
        } else {
            runs.push(Run {
                first: i,
                len: 1,
                nets: mask,
            });
        }
    }
    (runs, internal)
}

// Grow from a long face, following intermediate materials before
// common imports. A little variety at either end helps crossing nets.
fn walk(mut pool: Vec<Run>, internal: ContactMask, rng: &mut Random, t: usize) -> Vec<Run> {
    rng.shuffle(&mut pool);
    if t % 5 == 4 {
        return pool;
    }
    let mut out = Vec::with_capacity(pool.len());
    let mut last = ContactMask::default();
    while !pool.is_empty() {
        let best = pool
            .iter()
            .enumerate()
            .max_by_key(|(_, r)| {
                let shared = last.intersect(r.nets);
                (shared.intersect(internal).count(), shared.count(), r.len)
            })
            .unwrap()
            .0;
        let next = pool.swap_remove(best);
        last = next.nets;
        out.push(next);
    }
    if t % 3 == 1 {
        out.reverse();
    }
    out
}

fn shape(p: &Problem<'_>, runs: &[Run], rng: &mut Random, t: usize, tight: bool) -> Floor {
    let vertical = t % 4 < 2;
    let axes = |a, b| if vertical { (a, b) } else { (b, a) };
    let lanes = if t % 2 == 0 {
        1
    } else {
        2 + usize::from(runs.len() >= 6 && rng.index(3) == 0)
    };
    let mut heights = vec![0; lanes];
    let mut widths = vec![0; lanes];
    let mut groups = vec![];
    let gap = if tight {
        rng.index(3)
    } else {
        1 + rng.index(5)
    } as i32;
    let cross = 3 + rng.index(4) as i32;
    for &r in runs {
        let (w, h) = p.units[r.first].footprint;
        let (width, pitch) = axes(w, h);
        let i = (0..lanes).min_by_key(|&i| heights[i]).unwrap();
        if heights[i] > 0 {
            heights[i] += gap;
        }
        groups.push((r, i, heights[i], pitch));
        heights[i] += pitch * r.len as i32;
        widths[i] = widths[i].max(width);
    }
    let mut offsets = vec![];
    let mut span = 2 + rng.index(2) as i32;
    for &w in &widths {
        offsets.push(span);
        span += w + cross;
    }
    span += 2 + rng.index(2) as i32 - cross;
    let height = *heights.iter().max().unwrap();
    let margin = 3;
    let start = rng.index(margin) as i32;
    let end = rng.index(margin) as i32;
    let (w, h) = axes(span, height + start + end);
    let mut floor = Floor {
        w,
        h,
        rects: vec![Rect::default(); p.units.len()],
        towers: vec![],
    };
    let reverse = rng.index(2) == 0;
    let right = rng.index(2) == 0;
    let center = rng.index(2) == 0;
    for (r, i, offset, pitch) in groups {
        let (w, h) = p.units[r.first].footprint;
        let left = offsets[i] + if right { widths[i] - axes(w, h).0 } else { 0 };
        let y = if i % 2 == 1 && reverse {
            heights[i] - offset - pitch * r.len as i32
        } else {
            offset
        };
        let y = y + start + if center { (height - heights[i]) / 2 } else { 0 };
        for j in 0..r.len {
            let (x, y) = axes(left, y + j as i32 * pitch);
            floor.rects[r.first + j] = Rect {
                p: Point(x, y),
                w,
                h,
            };
        }
    }
    floor
}

pub(super) fn explore(
    p: &Problem<'_>,
    together: Option<&Problem<'_>>,
    minimum: usize,
    bound: &Cell<i64>,
    spare: usize,
    consider: &mut impl FnMut(Result<Candidate>),
) {
    if spare == 0
        || p.wet
        || p.stream.is_some()
        || p.base.branches.len() < 2
        || p.units
            .iter()
            .any(|u| u.beacon.is_some() || u.is_direct_drop)
        || !p
            .base
            .branches
            .iter()
            .any(|b| b.machine_count >= 3 && b.item_inputs.len() >= 2)
    {
        return;
    }
    let (runs, internal) = groups(p);
    if internal.is_empty() || !(2..=20).contains(&runs.len()) {
        return;
    }

    // Sample placements independently of the routing RNG so a new
    // successful connection does not change which outlines are tested.
    let mut seen = std::collections::HashSet::new();
    let mut remaining = spare;
    for tight in [false, true] {
        let mut shapes = Random::new(p.parts.options.search.seed);
        let mut rng = shapes;
        let mut pressure = vec![0; together.unwrap_or(p).nets.len() + 1];
        let mut attempts = 0;
        let mut incumbent = None;
        let limit = if p.units.len() < 40 { 228 } else { 80 };
        for t in 0..128 {
            if remaining == 0 || attempts >= limit {
                break;
            }
            let order = walk(runs.clone(), internal, &mut shapes, t);
            let f = shape(p, &order, &mut shapes, t, tight);
            let shared = t / 4 % 2 == 1 && together.is_some();
            if f.area() > bound.get().min(8000) || !seen.insert((f.clone(), shared)) {
                continue;
            }
            remaining -= 1;
            let problem = together.filter(|_| shared).unwrap_or(p);
            for pass in [
                items::Pass::Aligned,
                items::Pass::CompactRuns,
                items::Pass::PerimeterRuns,
            ] {
                attempts += 1;
                let seed = rng;
                match items::connect(
                    problem,
                    &f,
                    &pressure,
                    &mut rng,
                    pass,
                    &mut items::Utilities::default(),
                ) {
                    Ok(board) => {
                        let old = bound.get();
                        consider(board.finish(minimum));
                        if bound.get() < old {
                            incumbent = Some((
                                problem,
                                Replay {
                                    shape: f,
                                    seed,
                                    pressure: pressure.clone(),
                                    pass,
                                },
                            ));
                            break;
                        }
                    }
                    Err(i) => pressure[i] += 1,
                }
            }
        }
        if let Some((problem, mut replay)) = incumbent {
            replay.squeeze(problem, minimum, bound, 32, consider);
        }
    }
}
