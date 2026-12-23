//! Recover a pole site by passing straight belts underneath it.
//! A footprint may straddle several independent runs. Each must have
//! two clear mouths, with all arm contacts outside the buried span.
//! Only consider this after the ordinary cover (including its boundary
//! strips) failed. The originals stay intact until the network is complete.
use super::{Blueprint, HashMap, LayoutOptions, Rect};
use crate::schema::Direction;
use std::collections::HashSet;

type Tile = (i32, i32);

pub(super) struct Passage {
    start: usize,
    middle: Vec<(Tile, usize)>,
    end: usize,
}

impl Passage {
    fn ids(&self) -> impl Iterator<Item = usize> + '_ {
        [self.start, self.end]
            .into_iter()
            .chain(self.middle.iter().map(|m| m.1))
    }

    pub(super) fn holes(&self) -> impl Iterator<Item = Tile> + '_ {
        self.middle.iter().map(|m| m.0)
    }
}

pub(super) fn apply(
    bp: &mut Blueprint,
    passages: &[Passage],
    name: &str,
    poles: &[(u32, i32, i32)],
    (pw, ph): Tile,
) {
    let mut remove = HashSet::new();
    for p in passages {
        // Cover may choose a shifted origin. Commit a crossing only
        // if a pole actually uses at least one of its interior tiles.
        if !poles.iter().any(|&(_, x, y)| {
            p.holes()
                .any(|(u, v)| x <= u && u < x + pw && y <= v && v < y + ph)
        }) {
            continue;
        }
        for (i, kind) in [(p.start, "input"), (p.end, "output")] {
            let e = &mut bp.entities[i];
            e.name = name.to_owned();
            e.io_type = Some(kind.to_owned());
        }
        remove.extend(p.middle.iter().map(|&(_, i)| bp.entities[i].entity_number));
    }
    bp.entities.retain(|e| !remove.contains(&e.entity_number));
}

#[derive(Default)]
struct Tracks {
    belts: HashMap<Tile, (usize, Direction)>,
    protected: HashSet<Tile>,
    occupied: HashSet<Tile>,
    tunnels: HashSet<(Tile, bool)>,
    feeds: HashMap<Tile, Vec<Direction>>,
}

impl Tracks {
    fn survey(bp: &Blueprint, obstacles: &[Rect], options: &LayoutOptions) -> Self {
        let mut tracks = Self::default();
        let spec = options.effective_belt_spec();
        let wired: HashSet<_> = bp.wires.iter().flat_map(|w| [w[0], w[2]]).collect();
        for (idx, &(x, y, w, h)) in obstacles.iter().enumerate() {
            for dx in 0..w {
                for dy in 0..h {
                    tracks.occupied.insert((x + dx, y + dy));
                }
            }
            let Some(e) = bp.entities.get(idx) else {
                // An access rectangle can cover an otherwise legal belt.
                for dx in 0..w {
                    for dy in 0..h {
                        tracks.belts.remove(&(x + dx, y + dy));
                    }
                }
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
                    tracks.belts.insert((x, y), (idx, dir));
                }
                if e.name == spec.underground_name {
                    tracks.tunnels.insert(((x, y), dx == 0));
                    if e.io_type.as_deref() == Some("input") {
                        continue;
                    }
                }
                for a in 0..w {
                    for b in 0..h {
                        tracks
                            .feeds
                            .entry((x + a + dx, y + b + dy))
                            .or_default()
                            .push(dir);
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
                    tracks.protected.insert((x + t * dx, y + t * dy));
                }
            }
        }
        tracks
    }

    fn crossing(&self, (x, y): Tile, (pw, ph): Tile, gap: i32) -> Option<Vec<Passage>> {
        let mut spans = Vec::<Passage>::new();
        for q in tiles((x, y), (pw, ph)) {
            if !self.occupied.contains(&q) || spans.iter().any(|p| p.holes().any(|u| u == q)) {
                continue;
            }
            let (_, dir) = *self.belts.get(&q)?;
            let (dx, dy) = dir.delta();
            let start = match dir {
                Direction::East => (x, q.1),
                Direction::West => (x + pw - 1, q.1),
                Direction::South => (q.0, y),
                Direction::North => (q.0, y + ph - 1),
            };
            let len = if dx == 0 { ph } else { pw };
            let at = |k: i32| (start.0 + dx * k, start.1 + dy * k);
            // Leave both ends off turns and side feeds. The hands
            // may keep using the two mouths. Never cut across another
            // underground of this axis, including a hood outside the site.
            if len > gap
                || !(-2..=len + 1).all(|i| self.belts.get(&at(i)).is_some_and(|(_, d)| *d == dir))
                || (0..len).any(|i| self.protected.contains(&at(i)))
                || (-1..=len).any(|i| self.feeds.get(&at(i)).is_none_or(|v| v.as_slice() != [dir]))
                || (-gap - 1..=len + gap).any(|i| self.tunnels.contains(&(at(i), dx == 0)))
            {
                return None;
            }
            spans.push(Passage {
                start: self.belts[&at(-1)].0,
                middle: (0..len).map(|i| (at(i), self.belts[&at(i)].0)).collect(),
                end: self.belts[&at(len)].0,
            });
        }
        (!spans.is_empty()).then_some(spans)
    }
}

fn tiles((x, y): Tile, (pw, ph): Tile) -> impl Iterator<Item = Tile> {
    (x..x + pw).flat_map(move |a| (y..y + ph).map(move |b| (a, b)))
}

pub(super) fn openings(
    bp: &Blueprint,
    obstacles: &[Rect],
    loads: &[Rect],
    options: &LayoutOptions,
) -> Vec<Passage> {
    let spec = options.effective_belt_spec();
    let size @ (pw, ph) = options.pole_size();
    let gap = spec.max_underground_gap;
    if pw.min(ph) < 1 || gap < pw.min(ph) || spec.underground_name.is_empty() {
        return vec![];
    }
    let tracks = Tracks::survey(bp, obstacles, options);
    let (xl, xh) = super::span(pw, options.supply_distance());
    let (yl, yh) = super::span(ph, options.supply_distance());
    let mut candidates = HashMap::<Tile, Vec<usize>>::new();
    for (i, &(x, y, w, h)) in loads.iter().enumerate() {
        let sites = || (x + xl..x + w + xh).flat_map(|a| (y + yl..y + h + yh).map(move |b| (a, b)));
        if sites().any(|p| tiles(p, size).all(|q| !tracks.occupied.contains(&q))) {
            continue;
        }
        for p in sites() {
            if tiles(p, size)
                .all(|q| !tracks.occupied.contains(&q) || tracks.belts.contains_key(&q))
            {
                candidates.entry(p).or_default().push(i);
            }
        }
    }

    let mut choices = candidates
        .into_iter()
        .filter_map(|(p, served)| {
            tracks
                .crossing(p, size, gap)
                .map(|spans| (p, spans, served))
        })
        .collect::<Vec<_>>();
    choices.sort_by_key(|(p, spans, v)| (std::cmp::Reverse(v.len()), spans.len(), *p));
    let mut removed = HashSet::new();
    let mut served = HashSet::new();
    let mut edits = Vec::new();
    for (_, spans, v) in choices {
        if spans
            .iter()
            .flat_map(Passage::ids)
            .any(|k| removed.contains(&k))
            || v.iter().all(|k| served.contains(k))
        {
            continue;
        }
        removed.extend(spans.iter().flat_map(Passage::ids));
        served.extend(v);
        edits.extend(spans);
    }
    edits
}
