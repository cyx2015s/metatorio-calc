//! A rate cut can spend the entire perimeter of a receiver on hands.
//! Give each continuous run its own socket. Only join two light feeds
//! if their lane and arm budgets both fit at a free corner.
use super::*;
use crate::dense::{MAX_BANKS, quality, rim};
use crate::schema::INVENTORY_BEACON_MODULES;

pub(in crate::dense::chain) fn applies(b: &BranchSpec) -> bool {
    !b.is_direct_drop
        && !b.is_spoil_buffer
        && b.fluid_inputs.is_empty()
        && b.fluid_outputs.is_empty()
        && b.item_outputs.len() == 1
        && !b.item_inputs.is_empty()
        && (b.item_inputs.len() > 4
            || b.beacon
                .as_ref()
                .and_then(|x| x.geometry)
                .is_some_and(|g| g.radius < 3 || g.dual_sided && b.item_inputs.len() > 2))
}

const FACES: [Direction; 4] = [North, South, West, East];

struct Run<'a> {
    arm: &'a str,
    out: bool,
    key: &'a str,
    rate: f64,
    hands: i32,
    side: Direction,
    mate: Option<(&'a str, f64)>,
}

fn assign(runs: &mut [Run<'_>], (w, h): Point) -> bool {
    let Some(slots) = rim::distribute(
        runs.iter().map(|r| r.hands),
        [w, w, h, h],
        rim::Order::Spread,
    ) else {
        return false;
    };
    for (run, slot) in runs.iter_mut().zip(slots) {
        run.side = FACES[slot];
    }
    true
}

fn runs<'a>(b: &'a BranchSpec, parts: &Parts<'a>, share: f64) -> Option<Vec<Run<'a>>> {
    let (w, h) = b.footprint;
    let mut all = Vec::new();
    let mut slots = 2 * (w + h) + 1;
    for (out, terms) in [(false, &b.item_inputs), (true, &b.item_outputs)] {
        for (key, r) in terms {
            let rate = r * share;
            let (arm, hands) = towers::arms(parts, out, key, rate)?;
            let capacity = if out { 0.5 * parts.speed } else { parts.speed };
            if hands > slots || rate > capacity + EPS {
                return None;
            }
            slots -= hands;
            all.push(Run {
                arm,
                out,
                key,
                rate,
                hands,
                side: North,
                mate: None,
            });
        }
    }
    // Put the longest runs first, giving discharge the tie-break.
    all.sort_by_key(|r| (std::cmp::Reverse(r.hands), !r.out));
    if slots > 0 && assign(&mut all, b.footprint) {
        return Some(all);
    }

    let mut choices: Vec<_> = all
        .iter()
        .enumerate()
        .filter(|(_, u)| !u.out && u.hands == 1 && u.rate <= parts.speed * 0.5 + EPS)
        .collect();
    choices.sort_by(|a, b| a.1.rate.total_cmp(&b.1.rate));
    // A low-rate item can still have a small stack limit. Try the
    // remaining pairs if the two slowest feeds can't share a hand.
    let (i, j, arm) = choices.iter().enumerate().find_map(|(a, &(i, f))| {
        choices[a + 1..].iter().find_map(|&(j, q)| {
            [
                Some(parts.options.inserter_name.as_str()),
                parts.options.output_inserter_name.as_deref(),
            ]
            .into_iter()
            .flatten()
            .find(|name| {
                parts.can_share(name, [(f.key, f.rate), (q.key, q.rate)], towers::ARM_DUTY)
            })
            .map(|arm| (i, j, arm))
        })
    })?;
    all[i].arm = arm;
    all[i].mate = Some((all[j].key, all[j].rate));
    all.remove(j);
    if !assign(&mut all, b.footprint) {
        return None;
    }
    all.sort_by_key(|x| x.mate.is_none());
    Some(all)
}

pub(in crate::dense::chain) fn count(
    b: &BranchSpec,
    parts: &Parts<'_>,
    share: f64,
    minimum: usize,
) -> Result<usize> {
    let (w, h) = b.footprint;
    if b.item_inputs.len() + b.item_outputs.len() > (2 * (w + h) + 1) as usize {
        return Err("机身周长不足以独立取放".into());
    }
    (minimum..=MAX_BANKS)
        .find(|&n| runs(b, parts, share / n as f64).is_some())
        .ok_or_else(|| format!("{} 四面取放仍然缺少机械臂", b.recipe))
}

fn towers_at_corners(
    a: &mut Assembly,
    data: &Extracted,
    b: &BranchSpec,
    joined: Option<Direction>,
) -> Result<Point> {
    let base = (
        if matches!(joined, Some(West | East)) {
            3
        } else {
            2
        },
        if matches!(joined, Some(North | South)) {
            3
        } else {
            2
        },
    );
    let Some(bc) = &b.beacon else {
        return Ok(base);
    };
    let g = bc.geometry.ok_or("缺少信标几何")?;
    let (tw, th) = g.beacon_size;
    if g.radius < 1 || tw < 1 || th < 1 {
        return Err("角位不能满足信标需求".into());
    }
    let available = 4 - usize::from(joined.is_some());
    // No interpolation or assumed monotonicity. This only certifies
    // our own towers. coverage::certify recounts *all* neighbours.
    let count = if bc.count_per_machine <= available {
        bc.count_per_machine
    } else {
        let profile = data
            .exposures
            .get(b.index)
            .and_then(Option::as_ref)
            .ok_or("没有可变信标的等比例产量")?;
        (0..=available)
            .find(|&n| {
                profile
                    .ratio(bc, n)
                    .is_some_and(|r| b.exact_machines <= r * (1. + 1e-9))
            })
            .ok_or("角位信标不足以满足产能")?
    };
    if count == 0 {
        return Ok(base);
    }
    let (w, h) = b.footprint;
    let (x, y) = (tw.max(base.0), th.max(base.1));
    // Paired feeds use the first site of their face. Reserve the
    // corner immediately before it for the two opposed side loads.
    let blocked = match joined {
        Some(North | West) => Some((x - tw, y - th)),
        Some(East) => Some((x + w, y - th)),
        Some(South) => Some((x - tw, y + h)),
        None => None,
    };
    let sites = [
        (x - tw, y - th),
        (x + w, y + h),
        (x + w, y - th),
        (x - tw, y + h),
    ];
    for (u, v) in sites
        .into_iter()
        .filter(|&site| Some(site) != blocked)
        .take(count)
    {
        let num = a
            .grid
            .place_rect(&bc.beacon, u, v, tw, th, None, |e| {
                e.quality = quality(&bc.quality);
                e.items =
                    build_module_insert_plans(&bc.modules_per_beacon, INVENTORY_BEACON_MODULES);
            })
            .map_err(|e| e.to_string())?;
        a.machines.push((num, tw, th));
    }
    a.report.total_beacons = count;
    Ok((x, y))
}

pub(super) fn build(
    data: &Extracted,
    parts: &Parts<'_>,
    block: &Block,
    links: &Links,
    id: &BTreeMap<(String, usize), usize>,
) -> Result<Cell> {
    let b = &block.branch;
    let (w, h) = b.footprint;
    let spec = parts.options.effective_belt_spec();
    if b.machine_count != 1 {
        return Err("四面单元只接一台机器".into());
    }
    let allocation = runs(b, parts, 1.).ok_or("四面空间不足")?;
    let mut a = empty_assembly(&data.plan);
    let mut pins = vec![];
    let net_id = |key: &str| {
        id.get(&links.track(key, block.lane(key)))
            .copied()
            .ok_or("无效物料分区")
    };
    let joined = allocation.iter().find(|u| u.mate.is_some()).map(|u| u.side);
    let (x, y) = towers_at_corners(&mut a, data, b, joined)?;
    machine(&mut a, b, parts, x, y, North)?;
    record(&mut a, b, x, y, y + h - 1);
    a.report.branch_layouts[0].beacon_count = a.report.total_beacons;
    for face in FACES {
        let (origin, edge, pad, along) = match face {
            North | South => (x, w, y, East),
            East | West => (y, h, x, South),
        };
        let group = || allocation.iter().filter(|u| u.side == face);
        let mut at = if Some(face) == joined {
            origin
        } else {
            origin + (edge - group().map(|u| u.hands).sum::<i32>()) / 2
        };
        let site = |k: i32, r: i32| match face {
            North => (k, y - r),
            South => (k, y + h + r - 1),
            West => (x - r, k),
            East => (x + w + r - 1, k),
        };
        for u in group() {
            let net = net_id(u.key)?;
            let offset = if u.out { at + u.hands - 1 } else { at };
            let travel = if u.out { face } else { face.opposite() };
            for j in 0..u.hands {
                let (m, n) = site(at + j, 1);
                let hand = parts.hand_limit(u.arm, u.out, u.hands, u.rate);
                a.grid
                    .place_rect(u.arm, m, n, 1, 1, Some(travel.opposite()), |e| {
                        e.override_stack_size = hand
                    })
                    .map_err(|e| e.to_string())?;
                let (m, n) = site(at + j, 2);
                belt(
                    &mut a.grid,
                    &spec,
                    m,
                    n,
                    if j + 1 == u.hands { travel } else { along },
                )?;
            }
            if let Some((key, rate)) = u.mate {
                // Both belts end perpendicular to the run. Each owns
                // one lane up to the single shared pickup.
                let mut lay = |n, r, d| {
                    let (col, row) = site(at - n, r);
                    belt(&mut a.grid, &spec, col, row, d)
                };
                lay(1, 2, along)?;
                lay(1, 1, face)?;
                for v in 3..=pad {
                    lay(1, v, face.opposite())?;
                }
                for v in 2..=origin {
                    lay(v, 1, along)?;
                }
                pins.push(Pin {
                    branch: 0,
                    net,
                    face,
                    offset: at - 1,
                    out: false,
                    rate: u.rate,
                });
                let net = net_id(key)?;
                let (m, n) = site(0, 1);
                pins.push(Pin {
                    branch: 0,
                    net,
                    face: along.opposite(),
                    offset: if along == East { n } else { m },
                    out: false,
                    rate,
                });
                at += u.hands;
                continue;
            }
            for r in 3..=pad {
                let (m, n) = site(offset, r);
                belt(&mut a.grid, &spec, m, n, travel)?;
            }
            pins.push(Pin {
                branch: 0,
                net,
                face,
                offset,
                out: u.out,
                rate: u.rate,
            });
            at += u.hands;
        }
    }
    Ok(Cell {
        a,
        pins,
        wires: vec![],
        origin: (0, 0),
        size: (w + 2 * x, h + 2 * y),
        wet: false,
        sources: vec![b.index],
        margin: 0,
    })
}

/// Collapse equal material cuts only when a common inlet and the
/// discharge tunnel have both been proved to fit. Keep individual
/// workstations available as the other choice.
pub(super) fn linked(src: &(Vec<Block>, Links), parts: &Parts<'_>) -> Option<(Vec<Block>, Links)> {
    let eligible = |b: &BranchSpec| {
        b.item_inputs.len() <= 3 && applies(b) && b.machine_count == 1 && b.exact_machines > 0.
    };
    if !src.0.iter().any(|b| eligible(&b.branch)) {
        return None;
    }
    let mut groups = vec![];
    let mut links = src.1.clone();
    let mut i = 0;
    while i < src.0.len() {
        let first = &src.0[i];
        let b = &first.branch;
        let mut block = first.clone();
        let mut take = 1;
        if eligible(b) {
            let max = (21 / b.footprint.1.max(1) as usize).max(2);
            let end = src.0[i..]
                .iter()
                .take(max)
                .take_while(|z| {
                    z.branch.index == b.index
                        && z.channels == first.channels
                        && z.branch.machine_count == 1
                })
                .count();
            for count in (2..=end).rev() {
                let exact = src.0[i..i + count]
                    .iter()
                    .map(|q| q.branch.exact_machines)
                    .sum::<f64>();
                let joined = crate::extract::scaled_branch(b, exact / b.exact_machines, count);
                if towers::inset::choose(&joined, parts).is_none() {
                    continue;
                }
                block.branch = joined;
                take = count;
                for (k, _) in &b.item_inputs {
                    let taps = &mut links.get(k, first.lane(k)).taps;
                    *taps = taps.checked_sub(count - 1)?;
                }
                break;
            }
        }
        i += take;
        groups.push(block);
    }
    (groups.len() < src.0.len()).then_some((groups, links))
}
