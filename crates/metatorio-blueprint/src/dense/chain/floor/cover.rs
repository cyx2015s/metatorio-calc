//! Exact multicover for transmitters. Towers may serve unrelated recipes,
//! including machines whose LP sharing estimates and footprints differ.
//! A tower is an indivisible transmitter. Its entire physical effect square
//! must be compatible, not just the machine for which we first proposed it.
use super::*;

const _: () = assert!(MAX_FLOOR_MACHINES <= u128::BITS as usize);

pub(super) fn bits(mut receivers: u128) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if receivers == 0 {
            return None;
        }
        let i = receivers.trailing_zeros();
        receivers &= receivers - 1;
        Some(i as usize)
    })
}

pub(super) fn touches(a: Rect, b: Rect, r: i32) -> bool {
    a.p.0 - r < b.p.0 + b.w
        && a.p.0 + a.w + r > b.p.0
        && a.p.1 - r < b.p.1 + b.h
        && a.p.1 + a.h + r > b.p.1
}

#[derive(Clone, Copy)]
pub(super) struct Site {
    pub rect: Rect,
    pub hits: u128,
    pub penalty: u32,
}

struct Search {
    sites: Vec<Site>,
    by_machine: Vec<Vec<usize>>,
    need: Vec<usize>,
    budget: usize,
}
impl Search {
    fn solve(
        &mut self,
        remaining: u128,
        resume: Option<(usize, usize)>,
        towers: &mut Vec<(usize, Rect)>,
    ) -> bool {
        if remaining == 0 {
            return true;
        }
        if self.budget == 0 || towers.len() >= 192 {
            return false;
        }
        self.budget -= 1;
        // Branch on the most constrained remaining receiver. For a wide
        // tower a single candidate may finish this entire subproblem.
        let (pivot, first) = if let Some(next) = resume {
            next
        } else {
            let mut least = usize::MAX;
            let mut pivot = 0;
            for m in bits(remaining) {
                let demand = self.need[m];
                let count = self.by_machine[m]
                    .iter()
                    .filter(|&&i| {
                        let c = self.sites[i];
                        c.hits & !remaining == 0
                            && towers.iter().all(|&(_, r)| !touches(c.rect, r, 0))
                    })
                    .take(least.saturating_mul(demand))
                    .count();
                if count < demand {
                    return false;
                }
                if count / demand < least {
                    least = count / demand;
                    pivot = m;
                }
            }
            (pivot, 0)
        };
        for j in first..self.by_machine[pivot].len() {
            let c = self.sites[self.by_machine[pivot][j]];
            if c.hits & !remaining != 0 || towers.iter().any(|&(_, r)| touches(c.rect, r, 0)) {
                continue;
            }
            // Every hit counts, including hits on neighbours with different
            // loads. Once full, a receiver excludes all further sites in reach.
            let mut left = remaining;
            for m in bits(c.hits) {
                self.need[m] -= 1;
                if self.need[m] == 0 {
                    left &= !(1u128 << m);
                }
            }
            // Complete one receiver in increasing site order. The same
            // unordered set of k towers otherwise has k! search paths.
            let next = (self.need[pivot] > 0).then_some((pivot, j + 1));
            towers.push((pivot, c.rect));
            if self.solve(left, next, towers) {
                return true;
            }
            towers.pop();
            for m in bits(c.hits) {
                self.need[m] += 1;
            }
            if self.budget == 0 {
                break;
            }
        }
        false
    }
}

pub(super) fn sites(p: &Problem<'_>, f: &Floor, rng: &mut placement::Random) -> Option<Vec<Site>> {
    candidates(p.units.iter(), f, rng)
}

pub(super) fn candidates<'a>(
    units: impl Iterator<Item = &'a BranchSpec>,
    f: &Floor,
    rng: &mut placement::Random,
) -> Option<Vec<Site>> {
    let mut classes = vec![];
    let mut multiple = false;
    for (i, b) in units.enumerate() {
        let Some(bc) = &b.beacon else { continue };
        let g = bc.geometry?;
        if bc.count_per_machine == 0 || g.radius < 1 || g.beacon_size.0 < 1 || g.beacon_size.1 < 1 {
            return None;
        }
        multiple |= bc.count_per_machine > 1;
        let bit = 1u128 << i;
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
    let aligned = multiple && rng.index(3) != 0;
    let mut sites = vec![];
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
                let mut penalty = blocked * 4 + rng.index(32) as u32;
                if aligned {
                    penalty += 64
                        * (u32::from(x % w != 0 && (f.w - x) % w != 0)
                            + u32::from(y % h != 0 && (f.h - y) % h != 0));
                }
                sites.push(Site {
                    rect,
                    hits,
                    penalty,
                });
            }
        }
    }
    sites.sort_unstable_by_key(|c| (std::cmp::Reverse(c.hits.count_ones()), c.penalty));
    Some(sites)
}

pub(super) fn fit(p: &Problem<'_>, f: &mut Floor, rng: &mut placement::Random) -> bool {
    let Some(sites) = sites(p, f, rng) else {
        return false;
    };
    select(p.units.iter(), f, sites)
}

pub(super) fn select<'a>(
    units: impl Iterator<Item = &'a BranchSpec>,
    f: &mut Floor,
    sites: Vec<Site>,
) -> bool {
    let mut need = vec![0; f.rects.len()];
    let mut required = 0u128;
    for (i, b) in units.enumerate() {
        if let Some(bc) = &b.beacon {
            need[i] = bc.count_per_machine;
            required |= 1u128 << i;
        }
    }
    let mut search = Search {
        sites,
        need,
        by_machine: vec![vec![]; f.rects.len()],
        budget: 80 + 3 * f.rects.len(),
    };
    for (i, c) in search.sites.iter().enumerate() {
        for m in bits(c.hits) {
            search.by_machine[m].push(i);
        }
    }
    search.solve(required, None, &mut f.towers)
}
