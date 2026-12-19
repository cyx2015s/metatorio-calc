//! Recover a pole site by passing one straight belt underneath it.
//! Only consider this after the ordinary cover (including its boundary
//! strips) failed. The originals stay intact until the network is complete.
use super::{Blueprint, HashMap, LayoutOptions, Rect};
use crate::schema::Direction;
use std::collections::HashSet;

type Tile = (i32, i32);

pub(super) struct Passage {
    pub tile: Tile,
    start: usize,
    middle: usize,
    end: usize,
}

pub(super) fn apply(
    bp: &mut Blueprint,
    passages: &[Passage],
    name: &str,
    poles: &[(u32, i32, i32)],
) {
    let mut remove = HashSet::new();
    for p in passages {
        if !poles.iter().any(|&(_, x, y)| p.tile == (x, y)) {
            continue;
        }
        for (i, kind) in [(p.start, "input"), (p.end, "output")] {
            let e = &mut bp.entities[i];
            e.name = name.to_owned();
            e.io_type = Some(kind.to_owned());
        }
        remove.insert(bp.entities[p.middle].entity_number);
    }
    bp.entities.retain(|e| !remove.contains(&e.entity_number));
}

pub(super) fn openings(
    bp: &Blueprint,
    obstacles: &[Rect],
    loads: &[Rect],
    options: &LayoutOptions,
) -> Vec<Passage> {
    let spec = options.effective_belt_spec();
    if options.pole_size() != (1, 1)
        || spec.max_underground_gap < 1
        || spec.underground_name.is_empty()
    {
        return vec![];
    }
    let wired: HashSet<_> = bp.wires.iter().flat_map(|w| [w[0], w[2]]).collect();
    let mut belts = HashMap::new();
    let mut protected = HashSet::new();
    let mut occupied = HashSet::new();
    let mut tunnels = HashSet::new();
    let mut feeds = HashMap::<_, Vec<_>>::new();
    for (idx, &(x, y, w, h)) in obstacles.iter().enumerate() {
        for dx in 0..w {
            for dy in 0..h {
                occupied.insert((x + dx, y + dy));
            }
        }
        let Some(e) = bp.entities.get(idx) else {
            continue;
        };
        let Some(dir) = Direction::from_u8(e.direction.unwrap_or(0)) else {
            continue;
        };
        let (dx, dy) = dir.delta();
        if e.name == spec.belt_name
            || e.name == spec.underground_name
            || e.name == spec.splitter_name
        {
            if e.name == spec.belt_name
                && e.control_behavior.is_none()
                && !wired.contains(&e.entity_number)
            {
                belts.insert((x, y), (idx, dir));
            }
            if e.name == spec.underground_name {
                tunnels.insert(((x, y), dx == 0));
                if e.io_type.as_deref() == Some("input") {
                    continue;
                }
            }
            for a in 0..w {
                for b in 0..h {
                    feeds.entry((x + a + dx, y + b + dy)).or_default().push(dir);
                }
            }
        } else if e.name == options.inserter_name
            || e.name == options.long_inserter_name
            || Some(&e.name) == options.output_inserter_name.as_ref()
        {
            let r = if e.name == options.long_inserter_name {
                2
            } else {
                1
            };
            for t in [-r, r] {
                protected.insert((x + t * dx, y + t * dy));
            }
        }
    }
    let (lo, hi) = super::span(1, options.supply_distance());
    let mut candidates = HashMap::<Tile, Vec<usize>>::new();
    for (i, &(x, y, w, h)) in loads.iter().enumerate() {
        let sites = || (x + lo..x + w + hi).flat_map(|a| (y + lo..y + h + hi).map(move |b| (a, b)));
        if sites().any(|p| !occupied.contains(&p)) {
            continue;
        }
        for p in sites().filter(|p| belts.contains_key(p)) {
            candidates.entry(p).or_default().push(i);
        }
    }

    let mut choices = Vec::new();
    for (p, served) in candidates {
        let (middle, dir) = belts[&p];
        let (dx, dy) = dir.delta();
        let at = |i| (p.0 + i * dx, p.1 + i * dy);
        // Keep both ends off turns and ports, and never break a
        // parallel underground crossing. Hands may keep using either
        // mouth, only the tile between them disappears.
        if !(-2..=2).all(|i| belts.get(&at(i)).is_some_and(|(_, d)| *d == dir))
            || protected.contains(&p)
            || (-1..=1).any(|i| feeds.get(&at(i)).is_none_or(|v| v.as_slice() != [dir]))
            || (1..=spec.max_underground_gap + 1)
                .any(|i| [-i, i].iter().any(|t| tunnels.contains(&(at(*t), dx == 0))))
        {
            continue;
        }
        choices.push((
            Passage {
                tile: p,
                start: belts[&at(-1)].0,
                middle,
                end: belts[&at(1)].0,
            },
            served,
        ));
    }
    let mut removed = HashSet::new();
    let mut served = HashSet::new();
    let mut edits = Vec::new();
    choices.sort_by_key(|(p, v)| (std::cmp::Reverse(v.len()), p.tile));
    for (change, v) in choices {
        let ids = [change.start, change.middle, change.end];
        if ids.iter().any(|k| removed.contains(k)) || v.iter().all(|k| served.contains(k)) {
            continue;
        }
        removed.extend(ids);
        served.extend(v);
        edits.push(change);
    }
    edits
}
