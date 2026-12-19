//! Place customers at the unsorted stream. A take here is a physical
//! pickup, not a deduction from the capacity of a distant output lane.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Mixed,
    Network,
    Opposed,
}

#[derive(Clone, Default)]
pub(super) struct Bank {
    mate: Option<(BranchSpec, usize)>,
    taps: Vec<BranchSpec>,
}

// Upper bound per belt side at installed speed. The root is the larger
// half of an opposed pair. Local consumers have a separate discharge
// that can join the very same mixed stream downstream.
pub(super) fn collector_load(block: &Block, key: &str) -> Option<f64> {
    let installed = |b: &BranchSpec| {
        b.item_outputs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, rate)| rate * b.machine_count as f64 / b.exact_machines)
            .sum::<f64>()
    };
    let root = installed(&block.branch);
    let Some(bank) = &block.local else {
        return (block.branch.is_direct_drop || root == 0.).then_some(root);
    };
    let local = bank.taps.iter().map(installed).sum::<f64>();
    // An ordinary producer's direct handoff recipient emits independently
    // rather than joining the collector in Bank::unload.
    (block.branch.is_direct_drop || local == 0.).then_some(root + local)
}

fn drop_at(parts: &Parts<'_>, b: &BranchSpec, dir: Direction) -> Result<(i32, i32)> {
    let (w, h) = b.footprint;
    let (x, y) = parts
        .ports
        .direct_drop_tile(&b.machine, (w as f64 / 2., h as f64 / 2.), dir)
        .ok_or("无直落向量")?;
    if !(0..h).contains(&y) || (dir == East && x != w) || (dir == West && x != -1) {
        return Err("落点不在相邻带".into());
    }
    Ok((x, y))
}

// Consumers of different sizes and different output mechanics can
// share one collector when their actual discharge columns coincide.
fn discharge_offset(b: &BranchSpec) -> i32 {
    b.footprint.0 + i32::from(!b.is_direct_drop)
}

fn dry(b: &BranchSpec) -> bool {
    b.fluid_inputs.is_empty() && b.fluid_outputs.is_empty()
}
fn primary(block: &Block, links: &Links) -> bool {
    let b = &block.branch;
    b.is_direct_drop
        && dry(b)
        && b.item_outputs.len() > 1
        && b.item_inputs.len() == 1
        && links.index(&b.item_inputs[0].0, block.inlet).imports > 0.
}

pub(super) fn group(
    mut blocks: Vec<Block>,
    links: &Links,
    parts: &Parts<'_>,
    base: &FactoryPlan,
    mode: Mode,
) -> Result<Vec<Block>> {
    let speed = parts.speed / f64::from(parts.options.belt_stack_size.max(1));
    let mut i = 0;
    let mut changed = false;
    while i < blocks.len() {
        let b = &blocks[i].branch;
        if !b.is_direct_drop
            && dry(b)
            && b.item_outputs.len() > 1
            && b.item_inputs.len() <= 3
            && b.item_outputs.iter().map(|p| p.1).sum::<f64>() < speed * 0.5
        {
            let mut bank = Bank::default();
            if mode != Mode::Opposed && b.machine_count == 1 {
                let handoff = blocks
                    .iter()
                    .enumerate()
                    .skip(i + 1)
                    .filter_map(|(j, c)| {
                        let c = &c.branch;
                        let [(k, r)] = c.item_inputs.as_slice() else {
                            return None;
                        };
                        let edge = links.index(k, 0);
                        (dry(c)
                            && !c.is_direct_drop
                            && c.machine_count == 1
                            && c.item_outputs.len() == 1
                            && edge.imports == 0.
                            && edge.exports.is_none()
                            && edge.taps == 1
                            && b.item_outputs
                                .iter()
                                .any(|p| p.0 == *k && (p.1 - r).abs() < EPS)
                            && !blocks[..i]
                                .iter()
                                .any(|p| p.branch.item_outputs.iter().any(|o| o.0 == *k)))
                        .then_some((j, *r))
                    })
                    .max_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((j, _)) = handoff {
                    bank.taps.push(blocks.remove(j).branch);
                }
            }
            if !bank.taps.is_empty() || blocks[i].branch.item_outputs.len() > 3 {
                blocks[i].local = Some(bank);
                changed = true;
            }
            i += 1;
            continue;
        }
        if !primary(&blocks[i], links) {
            i += 1;
            continue;
        }
        let source = &blocks[i].branch;
        let mut bank = Bank::default();
        let opposite = blocks.get(i + 1).is_some_and(|x| &x.branch == source)
            && drop_at(parts, source, West).is_ok();
        if opposite {
            let other = blocks.remove(i + 1);
            bank.mate = Some((other.branch, other.inlet));
        }
        if mode != Mode::Opposed {
            pickups(&mut bank, &mut blocks, i, parts, links, base, speed);
        }
        balance(&mut bank, &mut blocks[i], speed);
        if !bank.taps.is_empty() || bank.mate.is_some() {
            blocks[i].local = Some(bank);
            changed = true;
        }
        i += 1;
    }
    if !changed && mode != Mode::Network {
        return Err("没有就地接料候选".into());
    }
    Ok(blocks)
}

// Rank the downstream operations by how much of the accessible
// supply they consume. Preserve a single discharge column per group.
fn pickups(
    bank: &mut Bank,
    blocks: &mut Vec<Block>,
    i: usize,
    parts: &Parts<'_>,
    links: &Links,
    base: &FactoryPlan,
    speed: f64,
) {
    let source = &blocks[i].branch;
    let opposite = bank.is_paired();
    let sides = if opposite { 2. } else { 1. };
    let mut loaded = 0.;
    let mut height = 0;
    let mut picked = BTreeSet::new();
    let mut candidates = vec![];
    for (j, child) in blocks.iter().enumerate().skip(i + 1) {
        let b = &child.branch;
        if !dry(b)
            || b.machine_count != 1
            || b.item_inputs.len() != 1
            || (b.is_direct_drop && drop_at(parts, b, East).is_err())
            || (!b.is_direct_drop && b.item_outputs.len() != 1)
        {
            continue;
        }
        let (key, draw) = &b.item_inputs[0];
        let edge = links.index(key, 0);
        let Some((_, supply)) = source.item_outputs.iter().find(|p| &p.0 == key) else {
            continue;
        };
        if edge.taps != 1
            || edge.imports > 0.
            || !edge.exports.is_some_and(|r| r > EPS)
            || base.target_outputs.iter().any(|p| &p.0 == key)
        {
            continue;
        }
        let share = *draw / (sides * supply);
        // Only group products that can always drain. A private
        // intermediate may otherwise block every other product.
        let can_mix = b
            .item_outputs
            .iter()
            .all(|(k, _)| links.index(k, 0).exports.is_some());
        candidates.push((can_mix, share, j));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
    for (can_mix, share, j) in candidates {
        let b = &blocks[j].branch;
        let used = height / source.footprint.1;
        let available = 1. - used as f64 / (source.machine_count as f64 * sides);
        let load = b.item_outputs.iter().map(|p| p.1).sum::<f64>() / b.exact_machines;
        if share * 1.1 > available
            || loaded + load > speed * 0.49
            || bank
                .taps
                .first()
                .is_some_and(|p| !can_mix || discharge_offset(p) != discharge_offset(b))
            || height + b.footprint.1 > source.footprint.1 * source.machine_count as i32
        {
            continue;
        }
        picked.insert(j);
        bank.taps.push(b.clone());
        height += b.footprint.1;
        loaded += load;
        if !can_mix {
            break;
        }
    }
    for j in picked.into_iter().rev() {
        blocks.remove(j);
    }
}

// Equalize heights without changing the installed machine count,
// solved rate or the loads on the external inlets.
fn balance(bank: &mut Bank, left: &mut Block, speed: f64) {
    let source = &left.branch;
    if let Some((mate, inlet)) = &mut bank.mate {
        let h = source.footprint.1;
        let rise = bank.taps.iter().map(|p| p.footprint.1).sum::<i32>() + 1;
        let shift = if bank.taps.is_empty() {
            0
        } else {
            ((rise + h) / (2 * h)) as usize
        };
        let old = source.machine_count;
        let work = source.item_outputs.iter().map(|p| p.1).sum::<f64>();
        if shift > 0
            && shift < old
            && *inlet == left.inlet
            && work * (old + shift) as f64 / source.exact_machines < speed * 0.5
        {
            for (b, count) in [(&mut left.branch, old + shift), (mate, old - shift)] {
                let factor = count as f64 / old as f64;
                b.machine_count = count;
                b.exact_machines *= factor;
                for (_, r) in b.item_inputs.iter_mut().chain(&mut b.item_outputs) {
                    *r *= factor;
                }
            }
        }
    }
}

fn stripe(
    a: &mut Assembly,
    parts: &Parts<'_>,
    b: &BranchSpec,
    x: i32,
    y: i32,
    dir: Direction,
    pick: bool,
) -> Result<()> {
    let (_, h) = b.footprint;
    let (key, rate) = &b.item_inputs[0];
    let face = Face {
        legs: vec![(key, *rate, false)],
    };
    for j in 0..b.machine_count as i32 {
        let top = y + j * h;
        machine(a, b, parts, x, top, dir)?;
        if pick {
            let (arm, n) = parts.hands(1, false, key, *rate).ok_or("无合适机械臂")?;
            if n > h || !parts.ports.can_filter(arm) {
                return Err("就地取料缺少筛选臂".into());
            }
            for row in top..top + n {
                a.grid
                    .place_rect(arm, x - 1, row, 1, 1, Some(West), |e| {
                        let item = parse_item_signal(key);
                        e.override_stack_size = parts.hand_limit(arm, false, n, *rate);
                        e.use_filters = Some(true);
                        e.filters = vec![ItemFilter {
                            index: 1,
                            name: item.name,
                            quality: item.quality,
                        }];
                    })
                    .map_err(|e| e.to_string())?;
            }
        } else {
            face.arms(a, parts, b, (x, top), dir == West, dir)?;
        }
    }
    record(a, b, x, y, y + b.machine_count as i32 * h - 1);
    Ok(())
}

impl Bank {
    pub(super) fn is_paired(&self) -> bool {
        self.mate.is_some()
    }
    pub(super) fn has_material(&self, k: &str) -> bool {
        self.taps.iter().any(|b| {
            b.item_inputs
                .iter()
                .chain(&b.item_outputs)
                .any(|p| p.0 == k)
        })
    }
    pub(super) fn shared_output(&self, a: &str, b: &str) -> bool {
        [a, b].iter().all(|key| {
            self.taps
                .iter()
                .any(|t| t.item_outputs.iter().any(|p| p.0 == *key))
        })
    }
    pub(super) fn place(
        &self,
        a: &mut Assembly,
        links: &mut Links,
        parts: &Parts<'_>,
        block: &Block,
        start: i32,
        top: i32,
    ) -> Result<(i32, i32)> {
        if !block.branch.is_direct_drop {
            return self.unload(a, links, parts, block, start, top);
        }
        let spec = parts.options.effective_belt_spec();
        let s = &spec;
        let b = &block.branch;
        let (w, h) = b.footprint;
        let x = start + 2;
        let (dx, dy) = drop_at(parts, b, East)?;
        let chute = x + dx;
        let mut bottom = top + b.machine_count as i32 * h - 1;
        let mut last = bottom - h + 1 + dy;
        let key = &b.item_inputs[0].0;
        stripe(a, parts, b, x, top, East, false)?;
        take(
            &mut a.grid,
            s,
            links.get(key, block.inlet),
            start,
            bottom,
            key,
        )?;
        let rise = self.taps.iter().map(|p| p.footprint.1).sum::<i32>();
        let mut end = chute + 5;
        let mut right_feed = None;
        if let Some((other, inlet)) = &self.mate {
            let (_, row) = drop_at(parts, other, West)?;
            let below = top + rise + i32::from(rise > 0);
            stripe(a, parts, other, chute + 1, below, West, false)?;
            let far = below + other.machine_count as i32 * h - 1;
            bottom = bottom.max(far);
            last = last.max(far - h + 1 + row);
            right_feed = Some((chute + w + 2, *inlet));
        }
        collect(&mut a.grid, s, links, chute, last, b, self.mate.is_some())?;
        if let Some(head) = self.taps.first() {
            let mut outputs = head.clone();
            outputs.item_outputs.clear();
            let mut height = top;
            let out = chute + 2 + discharge_offset(head);
            let mut feed = top;
            for consumer in &self.taps {
                stripe(
                    a,
                    parts,
                    consumer,
                    chute + 2,
                    height,
                    if consumer.is_direct_drop { East } else { North },
                    true,
                )?;
                let edge = links.get(&consumer.item_inputs[0].0, 0);
                edge.taps -= 1;
                feed = if consumer.is_direct_drop {
                    height + drop_at(parts, consumer, East)?.1
                } else {
                    let (item, rate) = &consumer.item_outputs[0];
                    height
                        + output_arm(a, parts, item, *rate, out - 1, height, consumer.footprint.1)?
                        - 1
                };
                height += consumer.footprint.1;
                for (key, r) in &consumer.item_outputs {
                    if let Some(pair) = outputs.item_outputs.iter_mut().find(|p| &p.0 == key) {
                        pair.1 += r;
                    } else {
                        outputs.item_outputs.push((key.clone(), *r));
                    }
                }
            }
            collect(&mut a.grid, s, links, out, feed, &outputs, false)?;
            end = out + 5;
        }
        if let Some((col, inlet)) = right_feed {
            if self.taps.is_empty() {
                take(&mut a.grid, s, links.get(key, inlet), col, bottom, key)?;
                end = end.max(col + 1);
            } else {
                let via = end + 1;
                let y = top + rise;
                let edge = links.get(key, inlet);
                take_segment(&mut a.grid, s, edge, via, y - 1, key, false)?;
                for u in col + 1..=via {
                    belt(&mut a.grid, s, u, y, West)?;
                }
                run(&mut a.grid, s, (col, y), bottom, South)?;
                end = via + 1;
            }
        }
        Ok((end + 1, bottom))
    }
}

// One short, filtered unloading arm per product (or more if the solved
// rate needs it). All outlets use the same belt side. A sole downstream
// consumer can occupy the tail of that belt instead, receiving a private
// product directly from its producer.
fn output_arm(
    a: &mut Assembly,
    parts: &Parts<'_>,
    key: &str,
    rate: f64,
    x: i32,
    y: i32,
    space: i32,
) -> Result<i32> {
    let (arm, n) = parts.hands(1, true, key, rate).ok_or("无出料臂")?;
    if n > space || !parts.ports.can_filter(arm) {
        return Err(format!("{key} 筛选臂位不足"));
    }
    for j in y..y + n {
        a.grid
            .place_rect(arm, x, j, 1, 1, Some(West), |e| {
                let item = parse_item_signal(key);
                e.override_stack_size = parts.hand_limit(arm, true, n, rate);
                e.use_filters = Some(true);
                e.filters = vec![ItemFilter {
                    index: 1,
                    name: item.name,
                    quality: item.quality,
                }];
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(n)
}

impl Bank {
    fn unload(
        &self,
        a: &mut Assembly,
        links: &mut Links,
        parts: &Parts<'_>,
        block: &Block,
        start: i32,
        top: i32,
    ) -> Result<(i32, i32)> {
        let spec = parts.options.effective_belt_spec();
        let b = &block.branch;
        let (w, h) = b.footprint;
        let mut face = Face {
            legs: b
                .item_inputs
                .iter()
                .map(|(k, r)| (k.as_str(), *r, false))
                .collect(),
        };
        face.legs.sort_by_key(|p| links.index(p.0, block.inlet).y);
        let x = start + face.depth();
        let chute = x + w + 1;
        let mut products = b.clone();
        let consumer = self.taps.first();
        if let Some(c) = consumer {
            products
                .item_outputs
                .retain(|(k, _)| *k != c.item_inputs[0].0);
        }
        let mut feed = top;
        for j in 0..b.machine_count as i32 {
            let y = top + j * h;
            machine(a, b, parts, x, y, North)?;
            face.arms(a, parts, b, (x, y), false, North)?;
            let mut pos = y;
            for (k, r) in &products.item_outputs {
                pos += output_arm(
                    a,
                    parts,
                    k,
                    r / b.machine_count as f64,
                    chute - 1,
                    pos,
                    y + h - pos,
                )?;
            }
            feed = pos - 1;
        }
        let mut bottom = top + h * b.machine_count as i32 - 1;
        for (i, &(k, _, _)) in face.legs.iter().enumerate().rev() {
            take(
                &mut a.grid,
                &spec,
                links.get(k, block.inlet),
                x - 2 - i as i32,
                bottom,
                k,
            )?;
        }
        record(a, b, x, top, bottom);
        let merge = products
            .item_outputs
            .iter()
            .any(|p| links.index(&p.0, 0).from.is_some());
        collect(&mut a.grid, &spec, links, chute, feed, &products, false)?;
        let mut end = chute + if merge { 5 } else { 3 };
        if let Some(c) = consumer {
            let (k, r) = &c.item_inputs[0];
            let (cw, ch) = c.footprint;
            let y = (feed + 1).max(top + h - ch);
            links.get(k, 0).taps -= 1;
            output_arm(a, parts, k, *r, chute - 1, y, (top + h - y).min(ch))?;
            machine(a, c, parts, chute, y, North)?;
            record(a, c, chute, y, y + ch - 1);
            let (key, rate) = &c.item_outputs[0];
            output_arm(a, parts, key, *rate, chute + cw, y, ch)?;
            let out = links.get(key, 0);
            emit(&mut a.grid, &spec, out, chute + cw + 1, y + ch - 1)?;
            end = end.max(out.from.unwrap() + 1);
            bottom = bottom.max(y + ch - 1);
        }
        Ok((end, bottom))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_load_counts_local_discharge_but_not_the_opposite_lane_twice() {
        let mut root = crate::tests::many_plan(1, 2).branches.remove(0);
        root.is_direct_drop = true;
        root.item_outputs = vec![("a".into(), 3.)];
        let mut tap = root.clone();
        tap.machine_count = 1;
        tap.exact_machines = 0.5;
        tap.item_outputs = vec![("a".into(), 2.), ("b".into(), 1.)];
        let block = Block {
            perimeter: false,
            local: Some(Bank {
                mate: Some((root.clone(), 0)),
                taps: vec![tap],
            }),
            rows: vec![],
            branch: root,
            inlet: 0,
            channels: Default::default(),
        };
        assert_eq!(collector_load(&block, "a"), Some(7.));
        assert_eq!(collector_load(&block, "b"), Some(2.));
    }

    #[test]
    fn imported_coproduct_cannot_follow_a_mixed_discharge() {
        let mut branch = crate::tests::many_plan(1, 1).branches.remove(0);
        branch.item_outputs = vec![("a".into(), 1.), ("b".into(), 1.), ("c".into(), 1.)];
        let mut links = Links::default();
        links.allocate("c", 0, 1.);
        links.allocate("a", 0, 0.);
        links.allocate("b", 0, 0.);
        links.get("b", 0).y = 2;
        links.get("a", 0).mixed = true;
        links.stream.keys = vec!["a".into(), "b".into()];
        let spec = LayoutOptions::default().effective_belt_spec();
        let mut grid = GridBuilder::new();
        assert!(collect(&mut grid, &spec, &mut links, 5, 9, &branch, false).is_err());
        assert!(grid.entities.is_empty());
    }
}
