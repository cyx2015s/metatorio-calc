//! Exact cover for sparse towers. Towers may serve unrelated recipes,
//! including machines whose LP sharing estimates and footprints differ.
//! A tower is an indivisible transmitter. Its entire physical effect square
//! must be compatible, not just the machine for which we first proposed it.
use super::*;

const _: () = assert!(MAX_FLOOR_MACHINES <= u128::BITS as usize);

fn bits(mut receivers: u128) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if receivers == 0 {
            return None;
        }
        let i = receivers.trailing_zeros();
        receivers &= receivers - 1;
        Some(i as usize)
    })
}

fn touches(a: Rect, b: Rect, r: i32) -> bool {
    a.p.0 - r < b.p.0 + b.w
        && a.p.0 + a.w + r > b.p.0
        && a.p.1 - r < b.p.1 + b.h
        && a.p.1 + a.h + r > b.p.1
}

#[derive(Clone, Copy)]
struct Site {
    rect: Rect,
    hits: u128,
    penalty: u32,
}

struct Search {
    sites: Vec<Site>,
    by_machine: Vec<Vec<usize>>,
    budget: usize,
}
impl Search {
    fn solve(&mut self, remaining: u128, towers: &mut Vec<(usize, Rect)>) -> bool {
        if remaining == 0 {
            return true;
        }
        if self.budget == 0 {
            return false;
        }
        self.budget -= 1;
        // Branch on the most constrained remaining receiver. For a wide
        // tower a single candidate may finish this entire subproblem.
        let mut least = usize::MAX;
        let mut pivot = 0;
        for m in bits(remaining) {
            let count = self.by_machine[m]
                .iter()
                .filter(|&&i| {
                    let c = self.sites[i];
                    c.hits & !remaining == 0 && towers.iter().all(|&(_, r)| !touches(c.rect, r, 0))
                })
                .take(least)
                .count();
            if count == 0 {
                return false;
            }
            if count < least {
                least = count;
                pivot = m;
            }
        }
        for j in 0..self.by_machine[pivot].len() {
            let c = self.sites[self.by_machine[pivot][j]];
            if c.hits & !remaining != 0 || towers.iter().any(|&(_, r)| touches(c.rect, r, 0)) {
                continue;
            }
            towers.push((pivot, c.rect));
            if self.solve(remaining ^ c.hits, towers) {
                return true;
            }
            towers.pop();
            if self.budget == 0 {
                break;
            }
        }
        false
    }
}

pub(super) fn fit(p: &Problem<'_>, f: &mut Floor, rng: &mut placement::Random) -> bool {
    let mut classes = vec![];
    let mut required = 0u128;
    for (i, b) in p.units.iter().enumerate() {
        let Some(bc) = &b.beacon else { continue };
        let Some(g) = bc.geometry else { return false };
        if bc.count_per_machine != 1 || g.radius < 1 || g.beacon_size.0 < 1 || g.beacon_size.1 < 1 {
            return false;
        }
        let bit = 1u128 << i;
        required |= bit;
        let identity = (
            &bc.beacon,
            &bc.quality,
            &bc.modules_per_beacon,
            g.beacon_size,
            g.radius,
        );
        if let Some((_, members)) = classes.iter_mut().find(|(k, _)| *k == identity) {
            *members |= bit;
        } else {
            classes.push((identity, bit));
        }
    }
    let mut search = Search {
        sites: vec![],
        by_machine: vec![vec![]; p.units.len()],
        budget: 80 + 3 * p.units.len(),
    };
    for ((_, _, _, (w, h), radius), compatible) in classes {
        for y in 0..=f.h - h {
            'site: for x in 0..=f.w - w {
                let rect = Rect {
                    p: Point(x, y),
                    w,
                    h,
                };
                let mut hits = 0u128;
                let mut blocked = 0;
                for (m, &other) in f.rects.iter().enumerate() {
                    if touches(rect, other, radius) {
                        let bit = 1u128 << m;
                        if compatible & bit == 0 || touches(rect, other, 0) {
                            continue 'site;
                        }
                        hits |= bit;
                        // Preserve room for machine ports. A corner loses
                        // fewer choices than an entire edge.
                        if touches(rect, other, 2) {
                            let dx = (x + w).min(other.p.0 + other.w) - x.max(other.p.0);
                            let dy = (y + h).min(other.p.1 + other.h) - y.max(other.p.1);
                            blocked += (dx.max(0) + dy.max(0)) as u32;
                        }
                    }
                }
                if hits == 0 {
                    continue;
                }
                let penalty = blocked * 4 + rng.index(32) as u32;
                search.sites.push(Site {
                    rect,
                    hits,
                    penalty,
                });
            }
        }
    }
    search
        .sites
        .sort_unstable_by_key(|c| (std::cmp::Reverse(c.hits.count_ones()), c.penalty));
    for (i, c) in search.sites.iter().enumerate() {
        for m in bits(c.hits) {
            search.by_machine[m].push(i);
        }
    }
    search.solve(required, &mut f.towers)
}
