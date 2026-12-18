//! The LP fixes the effect on each machine. The finite layout may share
//! towers and change their total number, but never their receiver loads.
use super::*;
use crate::schema::INVENTORY_BEACON_MODULES;
use placement::Random;

pub(super) fn place(a: &mut Assembly, towers: &[(usize, Rect)]) -> Result<()> {
    for &(
        id,
        Rect {
            p: Point(x, y),
            w,
            h,
        },
    ) in towers
    {
        let bc = a.plan.branches[id].beacon.as_ref().ok_or("缺少信标类型")?;
        let number = a
            .grid
            .place_rect(&bc.beacon, x, y, w, h, None, |e| {
                e.quality = super::super::super::quality(&bc.quality);
                e.items =
                    build_module_insert_plans(&bc.modules_per_beacon, INVENTORY_BEACON_MODULES);
            })
            .map_err(|e| e.to_string())?;
        a.machines.push((number, w, h));
        a.report.total_beacons += 1;
        a.report.branch_layouts[id].beacon_count += 1;
    }
    Ok(())
}

#[derive(Default)]
struct Group {
    machines: Vec<(usize, Rect)>,
    towers: Vec<(usize, Rect)>,
    width: i32,
    height: i32,
}

impl Group {
    fn make(p: &Problem<'_>, ids: &[usize], n: usize, mirrored: bool, gap: i32) -> Option<Self> {
        let first = ids[0];
        let u = &p.units[first];
        let (w, h) = u.footprint;
        let mut g = Self::default();
        if let Some(bc) = &u.beacon {
            let geo = bc.geometry?;
            let (a, b) = geo.beacon_size;
            if geo.machine_pitch < h || geo.beacon_pitch < b || a <= 0 || b <= 0 || geo.radius < 1 {
                return None;
            }
            let count = if mirrored { 2 } else { 1 };
            let ys = geo.tower_rows(h, n);
            let y0 = (-ys.first()?).max(0);
            let stride = a + 2 * gap + w;
            let left = if geo.dual_sided || !mirrored {
                a + gap
            } else {
                0
            };
            g.width = left + stride * (count - 1) + w + if geo.dual_sided { a + gap } else { 0 };
            g.height = (y0 + ys.last()? + b).max(y0 + geo.machine_pitch * (n as i32 - 1) + h);
            for column in 0..count {
                for j in 0..n {
                    let id = ids[column as usize * n + j];
                    g.machines.push((
                        id,
                        Rect {
                            p: Point(left + column * stride, y0 + j as i32 * geo.machine_pitch),
                            w,
                            h,
                        },
                    ));
                }
            }
            let middle = if mirrored && !geo.dual_sided {
                w + gap
            } else {
                0
            };
            for column in 0..=if geo.dual_sided { count } else { 0 } {
                for &y in &ys {
                    g.towers.push((
                        first,
                        Rect {
                            p: Point(middle + column * stride, y0 + y),
                            w: a,
                            h: b,
                        },
                    ));
                }
            }
        } else {
            g.width = w;
            g.height = h * n as i32;
            for (j, &id) in ids[..n].iter().enumerate() {
                g.machines.push((
                    id,
                    Rect {
                        p: Point(0, j as i32 * h),
                        w,
                        h,
                    },
                ));
            }
        }
        Some(g)
    }
    fn transpose(&mut self) {
        for (_, r) in self.machines.iter_mut().chain(&mut self.towers) {
            std::mem::swap(&mut r.p.0, &mut r.p.1);
        }
        std::mem::swap(&mut self.width, &mut self.height);
    }
    fn flip(&mut self) {
        for (_, r) in self.machines.iter_mut().chain(&mut self.towers) {
            r.p.0 = self.width - r.p.0 - r.w;
        }
    }
}

/// Pack finite runs against both faces of a shared tower strip. The
/// resolved pitch and offset include end effects for each prototype.
pub(super) fn sample(p: &Problem<'_>, rng: &mut Random, trial: usize, mix: bool) -> Option<Floor> {
    let mut groups = vec![];
    let mut i = 0;
    let n = p.units.len();
    let target = match trial % 6 {
        0 => 4,
        1 => 2,
        2 => 1,
        3 => 3,
        4 => 6,
        _ => 1 + rng.index(6),
    };
    let mut order: Vec<_> = (0..n).collect();
    if mix {
        // Cluster by compatible hardware, preserving the chain order
        // within each set unless exploring a different adjacency.
        if rng.index(3) == 1 {
            rng.shuffle(&mut order);
        }
        let mut families = vec![];
        order.sort_by_cached_key(|&id| {
            let u = &p.units[id];
            let k = (u.footprint, &u.beacon);
            families.iter().position(|v| *v == k).unwrap_or_else(|| {
                families.push(k);
                families.len() - 1
            })
        });
    }
    while i < n {
        let u = &p.units[order[i]];
        let same = order[i..]
            .iter()
            .take_while(|&&id| {
                let v = &p.units[id];
                (mix || v.recipe == u.recipe && v.machine == u.machine)
                    && v.footprint == u.footprint
                    && v.beacon == u.beacon
            })
            .count();
        let paired = same >= 2 && u.beacon.is_some() && (trial % 4 == 0 || rng.index(3) == 1);
        let length = (same / if paired { 2 } else { 1 }).min(target);
        let gap = u
            .beacon
            .as_ref()
            .and_then(|b| b.geometry)
            .map_or(2, |g| (g.radius - 1).min(2));
        let mut group = Group::make(p, &order[i..], length, paired, gap)?;
        if rng.index(2) == 1 {
            group.flip();
        }
        if rng.index(2) == 1
            && group
                .machines
                .iter()
                .chain(&group.towers)
                .all(|(_, r)| r.w == r.h)
        {
            group.transpose();
        }
        i += group.machines.len();
        groups.push(group);
    }
    if trial % 3 != 0 {
        rng.shuffle(&mut groups);
    }
    let span = 1 + rng.index(groups.len());
    let (mx, my, gap) = if mix {
        (
            rng.index(4) as i32,
            rng.index(4) as i32,
            1 + rng.index(4) as i32,
        )
    } else {
        (
            2 + rng.index(6) as i32,
            1 + rng.index(6) as i32,
            2 + rng.index(5) as i32,
        )
    };
    let mut f = Floor {
        w: 0,
        h: 0,
        rects: vec![Rect::default(); n],
        towers: vec![],
    };
    let mut y = my;
    for band in groups.chunks(span) {
        let mut x = mx;
        let height = band.iter().map(|g| g.height).max()?;
        for g in band {
            let offset = y + rng.index((height - g.height + 1) as usize) as i32;
            let shift = |mut rect: Rect| {
                rect.p.0 += x;
                rect.p.1 += offset;
                rect
            };
            for &(id, r) in &g.machines {
                f.rects[id] = shift(r);
            }
            for &(id, r) in &g.towers {
                f.towers.push((id, shift(r)));
            }
            f.w = f.w.max(x + g.width + mx);
            x += g.width + gap;
        }
        f.h = y + height + my;
        y += height + gap;
    }
    Some(f)
}

/// Place receivers before assigning towers. The row ends and aisles come
/// from the transmitter reach. Different recipes can share either face of
/// a bank, and a low-load receiver can sit outside a high-load one.
pub(super) fn cluster(p: &Problem<'_>, rng: &mut Random, trial: usize) -> Option<Floor> {
    let n = p.units.len();
    let geo = p
        .units
        .iter()
        .filter_map(|u| u.beacon.as_ref()?.geometry)
        .max_by_key(|g| g.count)?;
    let (a, b) = geo.beacon_size;
    if !(1..=32).contains(&a) || !(1..=32).contains(&b) || !(1..=64).contains(&geo.radius) {
        return None;
    }
    if trial % 5 == 3 {
        let mut f = placement::sample(p, rng, trial, false);
        let x = rng.index((a + 1) as usize) as i32 + 1;
        let y = rng.index((b + 1) as usize) as i32 + 1;
        for r in &mut f.rects {
            r.p.0 += x;
            r.p.1 += y;
        }
        f.w += 2 * x;
        f.h += 2 * y;
        return Some(f);
    }
    let vertical = rng.index(2) == 0;
    let orient = |(w, h)| if vertical { (h, w) } else { (w, h) };
    let (along, across) = orient((a, b));
    let clearance = (geo.radius - 1).min(2);
    let load = |i: usize| {
        p.units[i]
            .beacon
            .as_ref()
            .map_or(0, |bc| bc.count_per_machine)
    };
    let mut order: Vec<_> = (0..n).collect();
    if rng.index(3) != 0 {
        rng.shuffle(&mut order);
    }
    let high = order.iter().filter(|&&i| load(i) == geo.count).count();
    let width = match trial % 6 {
        0 | 1 if n > 1 && geo.dual_sided && high < n => high.max(n - high),
        0 | 1 => n.div_ceil(2),
        2 => n,
        3 => n.div_ceil(3),
        4 if geo.dual_sided => n,
        _ => n.div_ceil(2) + rng.index(n / 2 + 1),
    };
    if geo.dual_sided && trial % 3 != 2 {
        order.sort_by_key(|&i| std::cmp::Reverse(load(i)));
    }
    let gap = match rng.index(6) {
        0 | 1 => 0,
        2 | 3 => 1,
        k => k as i32 - 2,
    };
    let dual = |row: &[usize]| {
        row.iter().any(|&i| {
            p.units[i]
                .beacon
                .as_ref()
                .and_then(|bc| bc.geometry)
                .is_some_and(|g| g.dual_sided)
        })
    };
    let top = n <= width || dual(&order[..width]) || rng.index(4) == 0;
    let bottom = dual(order.chunks(width).next_back()?) || rng.index(4) == 0;
    let margin = |tower: bool, rng: &mut Random| {
        if tower {
            across + clearance
        } else {
            2 + rng.index(3) as i32
        }
    };
    let mut y = margin(top, rng);
    let mut rects = vec![Rect::default(); n];
    let mut span = 0;
    let left = (along + geo.radius - 1).min(6) - rng.index(3) as i32;
    let left = left.max(1);
    let right = (along + geo.radius - 1 - rng.index(3) as i32).max(1);
    for (k, row) in order.chunks(width).enumerate() {
        let mut x = left;
        if k > 0 {
            y += (across + 2 * clearance - rng.index(3) as i32).max(1);
            x += rng.index(width - row.len() + 1) as i32 * along;
        }
        let mut height = 0;
        for &i in row {
            let (w, h) = p.units[i].footprint;
            let (u, v) = orient((w, h));
            let (px, py) = orient((x, y));
            rects[i] = Rect {
                p: Point(px, py),
                w,
                h,
            };
            height = height.max(v);
            span = span.max(x + u);
            x += u + gap;
        }
        y += height;
    }
    let (w, h) = orient((span + right, y + margin(bottom, rng)));
    Some(Floor {
        w,
        h,
        rects,
        towers: vec![],
    })
}
