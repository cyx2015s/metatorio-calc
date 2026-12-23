use super::*;
use overlap::{Contact, Rows};
struct Strip<'a> {
    src: &'a BranchSpec,
    dst: &'a BranchSpec,
    side: BranchSpec,
    first: i32,
    second: i32,
}
pub(super) fn pair(g: &mut GridBuilder, s: &BeltSpec, x: i32) -> Result<()> {
    for (u, d) in [(x - 1, East), (x + 1, West)] {
        belt(g, s, u, 0, South)?;
        belt(g, s, u, 1, d)?;
    }
    belt(g, s, x, 1, South)
}

impl Strip<'_> {
    fn feed(&self, a: &mut Assembly, parts: &Parts<'_>, ys: &[i32], top: i32) -> Result<Vec<i32>> {
        let x = self.first;
        let n = self.src.item_inputs.len();
        let h = self.src.footprint.1;
        let g = &mut a.grid;
        let s = &parts.options.effective_belt_spec();
        let mut line = 0;
        for (i, &dy) in ys.iter().enumerate() {
            let y = dy + top;
            let mut k = 0;
            for j in 0..n.min(2) {
                k += towers::intake(g, parts, self.src, j, (x - 1, y + k), West)?;
            }
            if k > h - i32::from(n == 3) {
                return Err("进料面不足".into());
            }
            if n == 3 {
                let target = y + h - 1;
                if towers::intake(g, parts, self.src, 2, (x - 1, target), West)? != 1 {
                    return Err("末端机械臂过载".into());
                }
                if i + 1 == ys.len() {
                    run(g, s, (x - 4, line), target - 1, South)?;
                    belt(g, s, x - 4, target, East)?;
                } else {
                    run(g, s, (x - 4, line), target - 2, South)?;
                    g.place_rect(
                        &s.splitter_name,
                        x - 4,
                        target - 1,
                        2,
                        1,
                        Some(South),
                        |_| {},
                    )
                    .map_err(|e| e.to_string())?;
                    line = target;
                }
                for col in x - 3..=x - 2 {
                    belt(g, s, col, target, East)?;
                }
            }
        }
        let end = ys.last().unwrap() + top + h - 1;
        let mut pins = vec![];
        if n == 1 {
            run(g, s, (x - 2, 0), end, South)?;
            pins.push(x - 2);
        } else if n >= 2 {
            pair(g, s, x - 2)?;
            if n == 3 {
                run(g, s, (x - 2, 2), end - 2, South)?;
                belt(g, s, x - 2, end - 1, East)?;
                pins.extend([x - 3, x - 1, x - 4]);
            } else {
                run(g, s, (x - 2, 2), end, South)?;
                pins.extend([x - 3, x - 1]);
            }
        }
        Ok(pins)
    }

    // The other ingredients go underground only at an actual drop.
    // Insert through the gap onto a short surface spur. Both mouths
    // of the buried ingredient lane remain legal pickup locations.
    fn collect(
        &self,
        a: &mut Assembly,
        parts: &Parts<'_>,
        ys: &[i32],
        top: i32,
    ) -> Result<(Vec<i32>, i32)> {
        let b = self.dst;
        let n = self.side.item_inputs.len();
        let (w, h) = b.footprint;
        let x = self.second + w;
        let feed = x + 1;
        let out = feed + i32::from(n > 0);
        let g = &mut a.grid;
        let s = &parts.options.effective_belt_spec();
        let (item, total) = &b.item_outputs[0];
        let load = total / b.machine_count as f64;
        let (name, drops) = towers::arms(parts, true, item, load).ok_or("卸料臂不足")?;
        let limit = parts.hand_limit(name, true, drops, load);
        if n > 0 && ys.windows(2).any(|p| p[1] - p[0] < drops + 2) {
            return Err("相邻出料口之间没有独立的地下带出入口".into());
        }
        let mut end = 0;
        for &dy in ys {
            let y = dy + top;
            let mut k = drops;
            for j in 0..n {
                k += towers::intake(g, parts, &self.side, j, (x, y + k), East)?;
            }
            if k > h {
                return Err("接收排机械臂空间不足".into());
            }
            for v in y..y + drops {
                g.place_rect(name, x, v, 1, 1, Some(West), |e| {
                    e.override_stack_size = limit
                })
                .map_err(|e| e.to_string())?;
                if n > 0 {
                    belt(g, s, feed, v, East)?;
                }
            }
            end = y + drops - 1;
        }
        let mut pins = vec![];
        let last = top + ys.last().unwrap() + h - 1;
        if n == 1 {
            run(g, s, (feed, 0), last, South)?;
            pins.push(feed);
        } else if n == 2 {
            pair(g, s, feed - 1)?;
            belt(g, s, feed - 1, 2, East)?;
            run(g, s, (feed, 2), last, South)?;
            pins.extend([feed - 2, feed]);
        }
        run(g, s, (out, 0), end, North)?;
        Ok((pins, out))
    }
}

pub(super) fn side(
    a: &mut Assembly,
    parts: &Parts<'_>,
    b: &BranchSpec,
    x: i32,
    ys: &[i32],
    extra: &BranchSpec,
) -> Result<(Vec<i32>, i32)> {
    Strip {
        src: b,
        dst: b,
        side: extra.clone(),
        first: 0,
        second: x,
    }
    .collect(a, parts, ys, 0)
}
pub(super) fn build(
    parts: &Parts<'_>,
    data: &Extracted,
    pair: [&BranchSpec; 2],
    rows: &Rows,
    edges: &[Contact],
    pins: &[Pin],
    nets: &[Net],
) -> Option<Cell> {
    let [src, dst] = pair;
    let key = &src.item_outputs[0].0;
    let mut side = dst.clone();
    let volume = src.item_outputs[0].1;
    let demand = side.item_inputs.iter_mut().find(|(k, _)| k == key)?;
    let extra_send = volume - demand.1;
    demand.1 -= volume;
    side.item_inputs.retain(|(_, r)| *r > EPS);
    let x = 4;
    let z = x + src.footprint.0 + 1;
    let strip = Strip {
        src,
        dst,
        side,
        first: x,
        second: z,
    };
    let inlet = if extra_send > EPS {
        match src.item_inputs.len() {
            2 => 4,
            1 => 1,
            _ => 0,
        }
    } else if src.item_inputs.len() >= 2 {
        2
    } else {
        0
    };
    let top = 0
        .max(inlet - rows.left[0])
        .max(match strip.side.item_inputs.len() {
            2 => 4 - rows.right[0],
            1 => 1 - rows.right[0],
            _ => 0,
        });
    let mut a = empty_assembly(&data.plan);
    let mut loads = vec![];
    for (b, u, ys) in [(src, x, &rows.left), (dst, z, &rows.right)] {
        let h = b.footprint.1;
        let dir = if b.fluid_inputs.is_empty() {
            North
        } else {
            field::direction(parts, b, &[North, South])?
        };
        for &dy in ys {
            let y = top + dy;
            machine(&mut a, b, parts, u, y, dir).ok()?;
            loads.push((b, u, y));
        }
        record(&mut a, b, u, top + ys[0], top + ys.last()? + h - 1);
    }
    for &Contact {
        a: i,
        b: j,
        name,
        hands,
    } in edges
    {
        let y = top + rows.left[i].max(rows.right[j]);
        for y in y..y + hands {
            a.grid
                .place_rect(name, z - 1, y, 1, 1, Some(West), |_| {})
                .ok()?;
        }
    }
    let (feed, spill) = if extra_send > EPS {
        if src.item_inputs.len() > 2 || extra_send > parts.speed * 0.5 + EPS {
            return None;
        }
        let mut tray = empty_assembly(&data.plan);
        let mut sender = src.clone();
        sender.item_outputs[0].1 = extra_send;
        let key = 2 * x + src.footprint.0 - 1;
        let ys = rows.left.iter().map(|y| y + top).collect::<Vec<_>>();
        let (feed, spill) = self::side(&mut tray, parts, &sender, x, &ys, &sender).ok()?;
        tray.grid.reflect_columns(key);
        a.grid.stamp(&tray.grid, 0, 0).ok()?;
        (
            feed.into_iter().map(|u| key - u).collect(),
            Some(key - spill),
        )
    } else {
        (strip.feed(&mut a, parts, &rows.left, top).ok()?, None)
    };
    let (extra, out) = strip.collect(&mut a, parts, &rows.right, top).ok()?;
    let height = top + rows.height;
    let left = feed.iter().copied().chain(spill).min().unwrap_or(x);
    let bounds = (left, 0, out, height - 1);
    let mut pins = pins.to_vec();
    for pin in &mut pins {
        let key = &nets[pin.net].item;
        let u = if pin.out {
            if pin.branch == 0 { spill? } else { out }
        } else {
            let (items, cols) = if pin.branch == 0 {
                (src, &feed)
            } else {
                (&strip.side, &extra)
            };
            let idx = items.item_inputs.iter().position(|(k, _)| k == key)?;
            cols[idx]
        };
        pin.offset = u;
    }
    field::finish(
        a,
        &loads,
        bounds,
        vec![src.index, dst.index],
        pins,
        data,
        parts,
    )
}

pub(super) struct Face {
    pub out: i32,
    pub top: i32,
    pub end: i32,
}

// A single output travels under the two pickups of each receiver.
// The upper and lower drops touch the two ends of that tunnel.
pub(super) fn bridge_hands(
    g: &mut GridBuilder,
    parts: &Parts<'_>,
    d: &BranchSpec,
    x: i32,
    ys: [i32; 2],
    side: &BranchSpec,
) -> Option<Face> {
    if side.item_inputs.len() != 2 {
        return None;
    }
    let spec = parts.options.effective_belt_spec();
    let [y, z] = ys;
    let (w, h) = d.footprint;
    // The first and last discharge coincide for one receiver.
    let count = d.machine_count;
    let end = match count {
        1 if y == z => y,
        2 if z >= y + h => z + h - 1,
        _ => return None,
    };
    if h < 3 || end - y - 1 > spec.max_underground_gap || y < 2 {
        return None;
    }
    let (k, r) = &d.item_outputs[0];
    let per = r / count as f64;
    let (arm, hands) = towers::arms(parts, true, k, per)?;
    if hands > 1 {
        return None;
    }
    let limit = parts.hand_limit(arm, true, hands, per);
    let col = x + w;
    for &row in &[y, end][..count] {
        g.place_rect(arm, col, row, 1, 1, Some(West), |e| {
            e.override_stack_size = limit
        })
        .ok()?;
    }
    for &row in &[y + 1, z][..count] {
        for i in 0..2 {
            if towers::intake(g, parts, side, i, (col, row + i as i32), East).ok()? != 1 {
                return None;
            }
        }
    }
    Some(Face {
        out: col + 1,
        top: y,
        end,
    })
}

pub(super) fn bridge(
    a: &mut Assembly,
    parts: &Parts<'_>,
    d: &BranchSpec,
    x: i32,
    ys: [i32; 2],
    side: &BranchSpec,
) -> Option<(Vec<i32>, i32)> {
    let spec = parts.options.effective_belt_spec();
    let g = &mut a.grid;
    let face = bridge_hands(g, parts, d, x, ys, side)?;
    tunnel(g, &spec, face)
}

pub(super) fn tunnel(
    g: &mut GridBuilder,
    spec: &BeltSpec,
    Face { out, top: y, end }: Face,
) -> Option<(Vec<i32>, i32)> {
    if !(2..=spec.max_underground_gap + 1).contains(&(end - y)) {
        return None;
    }
    let col = out - 1;
    run(g, spec, (out, 0), y - 1, North).ok()?;
    g.place_underground_spec(spec, out, y, North, "output")
        .ok()?;
    g.place_underground_spec(spec, out, end, North, "input")
        .ok()?;
    run(g, spec, (out, y + 1), end - 1, South).ok()?;
    draw::pair(g, spec, col + 3).ok()?;
    belt(g, spec, col + 3, 2, West).ok()?;
    run(g, spec, (col + 2, 2), y, South).ok()?;
    belt(g, spec, col + 2, y + 1, West).ok()?;
    Some((vec![col + 2, col + 4], out))
}
