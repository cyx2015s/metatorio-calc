//! Repair small, persistent conflicts after negotiated congestion.
//! Prices alone cannot always move two paths together. Split a
//! contested resource into two subproblems, each forbidding one
//! owner from using it. A new conflict can bring an otherwise fixed
//! neighbour into the search. Never commit a partial solution.
use super::*;

fn merge_id(grid: &GridBuilder, spec: &BeltSpec, end: End) -> Option<u32> {
    let (x, y) = end.p;
    let (dx, dy) = end.dir.delta();
    let entity = grid.entity_at(x + dx, y + dy)?;
    (entity.name == spec.splitter_name
        && entity.direction.and_then(Direction::from_u8) == Some(end.dir)
        && entity.filter.is_none()
        && entity.input_priority.is_none())
    .then_some(entity.entity_number)
}

impl Board {
    // The two inlets of an unfiltered merge are interchangeable only
    // in the absence of input priority. Do not touch its output policy,
    // or either supply. A crossed assignment can make two short turns
    // physically impossible, regardless of path prices.
    pub(super) fn uncross(
        &mut self,
        links: &[Wire],
        paths: &mut [Path],
        rounds: usize,
        grid: &GridBuilder,
        spec: &BeltSpec,
    ) -> bool {
        let mut inputs = BTreeMap::new();
        let mut exchange = vec![];
        for (j, link) in links.iter().enumerate() {
            if let Some(id) = merge_id(grid, spec, link.to)
                && let Some(i) = inputs.insert(id, j)
                && paths[j]
                    .uses
                    .iter()
                    .any(|&r| self.cost[r].count > 1 && paths[i].uses.contains(&r))
            {
                exchange.push((i, j));
            }
        }
        if exchange.is_empty() {
            return false;
        }
        let mut wires = links.to_vec();
        let mut changed = Vec::new();
        for (i, j) in exchange {
            wires[i].to = links[j].to;
            wires[j].to = links[i].to;
            for n in [i, j] {
                self.apply(&paths[n], false);
                changed.push((n, std::mem::take(&mut paths[n])));
            }
        }
        let price = self.w.min(256) as u32 * STEP;
        let complete = changed.iter().all(|&(i, _)| {
            let Ok(p) = self.find(wires[i], price) else {
                return false;
            };
            paths[i] = self.resolve(wires[i], price, p);
            self.apply(&paths[i], true);
            true
        });
        if complete && self.repair(&wires, paths, rounds) {
            return true;
        }
        for (i, old) in changed {
            self.apply(&paths[i], false);
            self.apply(&old, true);
            paths[i] = old;
        }
        false
    }

    pub(super) fn repair(&mut self, links: &[Wire], paths: &mut [Path], budget: usize) -> bool {
        let mut remaining = budget;
        let mut undo = vec![];
        // Solve one connected conflict at a time. A displacement may
        // reach a new neighbour, but a remote clash must not consume
        // the depth limit or force backtracking over solved islands.
        while let Some(k) = self.contested(paths.iter()) {
            if !self.displace(links, paths, k, &mut vec![], &mut remaining, &mut undo) {
                for (i, old) in undo.into_iter().rev() {
                    self.apply(&paths[i], false);
                    self.apply(&old, true);
                    paths[i] = old;
                }
                return false;
            }
        }
        true
    }

    fn contested<'a>(&self, paths: impl Iterator<Item = &'a Path>) -> Option<usize> {
        paths
            .flat_map(|p| p.uses.iter().copied())
            .filter(|&i| self.cost[i].count > 1)
            .max_by_key(|&i| (self.cost[i].count, self.cost[i].history))
    }

    fn displace(
        &mut self,
        links: &[Wire],
        paths: &mut [Path],
        k: usize,
        bans: &mut Vec<(usize, usize)>,
        remaining: &mut usize,
        undo: &mut Vec<(usize, Path)>,
    ) -> bool {
        if *remaining == 0 || bans.len() >= 24 {
            return false;
        }
        let mut choices = vec![];
        // If three or more paths intersect, resolving just one pair
        // first still covers every feasible assignment.
        for (j, path) in paths
            .iter()
            .enumerate()
            .filter(|(_, p)| p.uses.contains(&k))
            .take(2)
        {
            if *remaining == 0 {
                break;
            }
            *remaining -= 1;
            self.apply(path, false);
            bans.push((j, k));
            let saved = bans
                .iter()
                .filter(|(i, _)| *i == j)
                .map(|&(_, r)| {
                    let old = std::mem::replace(&mut self.cost[r].history, BLOCK);
                    (r, old)
                })
                .collect::<Vec<_>>();
            // Prefer an empty detour but allow displacing another path
            // when the occupied resource is the only way through.
            let price = self.w.min(256) as u32 * STEP;
            let candidate = self
                .find(links[j], price)
                .map(|p| self.resolve(links[j], price, p));
            for (r, v) in saved {
                self.cost[r].history = v;
            }
            bans.pop();
            if let Ok(p) = candidate
                && !p.uses.contains(&k)
            {
                let shared = p.uses.iter().filter(|&&q| self.cost[q].count > 0).count();
                choices.push((shared, p.tiles.len(), j, p));
            }
            self.apply(path, true);
        }
        choices.sort_by_key(|&(n, len, i, _)| (n, len, i));
        let alternatives = choices.len();
        for (index, (_, _, j, p)) in choices.into_iter().enumerate() {
            self.apply(&paths[j], false);
            self.apply(&p, true);
            undo.push((j, std::mem::replace(&mut paths[j], p)));
            bans.push((j, k));
            let conflict = self.contested(bans.iter().map(|&(i, _)| &paths[i]));
            let allowance = *remaining / (alternatives - index);
            let mut local = allowance;
            let solved = conflict
                .is_none_or(|next| self.displace(links, paths, next, bans, &mut local, undo));
            *remaining -= allowance - local;
            if solved {
                return true;
            }
            bans.pop();
            let (_, old) = undo.pop().unwrap();
            self.apply(&paths[j], false);
            self.apply(&old, true);
            paths[j] = old;
        }
        false
    }
}
