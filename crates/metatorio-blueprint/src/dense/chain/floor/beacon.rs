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
    fn make(p: &Problem<'_>, first: usize, n: usize, mirrored: bool, gap: i32) -> Option<Self> {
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
                    let id = first + column as usize * n + j;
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
            for j in 0..n {
                g.machines.push((
                    first + j,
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
pub(super) fn sample(p: &Problem<'_>, rng: &mut Random, trial: usize) -> Option<Floor> {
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
    while i < n {
        let u = &p.units[i];
        let same = p.units[i..]
            .iter()
            .take_while(|v| {
                v.recipe == u.recipe
                    && v.machine == u.machine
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
        let mut group = Group::make(p, i, length, paired, gap)?;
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
    let mx = 2 + rng.index(6) as i32;
    let my = 1 + rng.index(6) as i32;
    let gap = 2 + rng.index(5) as i32;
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
