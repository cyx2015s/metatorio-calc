//! Connect the material graph on one candidate floor. Try face-to-face
//! transfers before falling back to continuous collection and delivery.
use super::*;
use placement::Random;
use route::{Arm, Board, Buffer, Kind, Site};

fn handoff<'a>(board: &mut Board<'a>, net: &Net<'a>, a: Pin, b: Pin) -> bool {
    let from = board.shape.rects[a.machine];
    let to = board.shape.rects[b.machine];
    let filter = board.problem.units[a.machine].item_outputs.len() > 1;
    let parts = board.problem.parts;
    let rate = a.rate.min(b.rate);
    for reach in [1, 2] {
        let Some((name, count)) = parts.direct_hands(reach, net.key, rate) else {
            continue;
        };
        if filter && !parts.ports.can_filter(name) {
            continue;
        }
        // A direct handoff can reserve several *finished machines*
        // in the target assembler. Limit slow deliveries into competing
        // outputs before that extra work drains a shared intermediate.
        let limit = (board.problem.base.target_outputs.len() > 1
            && parts.options.pace_recovery
            && rate <= 0.2
            && rate
                <= 0.75
                    * parts
                        .ports
                        .arm_rate_with_limit(name, parts.options.tech_bonuses, Some(1))
            && board.problem.units[b.machine]
                .item_outputs
                .iter()
                .any(|(item, _)| {
                    board
                        .problem
                        .base
                        .target_outputs
                        .iter()
                        .any(|(key, _)| key == item)
                }))
        .then_some(1);
        let before = board.arms.len();
        from.edges(|p, d| {
            for step in 1..=reach {
                if board.arms.len() - before == count as usize {
                    return;
                }
                let at = p.step(d, step);
                if board.free(at)
                    && from.contains(at.step(d, -reach))
                    && to.contains(at.step(d, reach))
                {
                    board.arm(Arm {
                        at,
                        pickup: d.opposite(),
                        name,
                        filter: filter.then_some(net.key),
                        limit,
                    });
                }
            }
        });
        if board.arms.len() - before == count as usize {
            return true;
        }
        board.undo_arms(before);
    }
    false
}

fn direct<'a>(board: &mut Board<'a>, net: &Net<'a>) -> bool {
    if !net.handoffs() {
        return false;
    }
    let before = board.arms.len();
    for &a in &net.sources {
        for &b in &net.sinks {
            if !handoff(board, net, a, b) {
                board.undo_arms(before);
                return false;
            }
        }
    }
    true
}

// Keep local handoffs from a single producer even when another customer
// needs a belt. Only the residual drops and pickups enter the path search.
// No shared pin, split lane, diversion, or partial recipe can be debited.
fn local_drops<'a>(board: &mut Board<'a>, net: &Net<'a>) -> Option<Net<'a>> {
    let [a] = net.sources.as_slice() else {
        return None;
    };
    if net.sinks.len() < 2
        || !net.handoffs()
        || net.paired_with.is_some()
        || net.pins().any(|p| p.shared)
        || board.problem.units[a.machine].item_outputs.len() != 1
        || (net.sinks.iter().map(|b| b.rate).sum::<f64>() - a.rate).abs() > EPS
    {
        return None;
    }
    let mut rest = net.clone();
    rest.sinks.retain(|&b| !handoff(board, net, *a, b));
    if rest.sinks.len() == net.sinks.len() {
        return None;
    }
    rest.sources[0].rate = rest.sinks.iter().map(|b| b.rate).sum();
    Some(rest)
}

#[derive(Clone, Copy)]
pub(super) struct Need {
    pub pin: Pin,
    pub out: bool,
    pub count: i32,
}

impl<'a> Board<'a> {
    pub(super) fn sites(&self, net: &Net<'a>, need: Need, index: usize, v: &mut Vec<Site<'a>>) {
        if need.out && net.isolated {
            return mixed::Stream::drops(self, need.pin.machine, index, v);
        }
        let parts = self.problem.parts;
        let r = self.shape.rects[need.pin.machine];
        let filter = need.out && self.problem.units[need.pin.machine].item_outputs.len() > 1;
        for reach in [1, 2] {
            let Some((name, n)) = parts.hands(reach, need.out, net.key, need.pin.rate) else {
                continue;
            };
            if n > need.count || filter && !parts.ports.can_filter(name) {
                continue;
            }
            if !need.out
                && reach == 2
                && parts
                    .hands(1, false, net.key, need.pin.rate)
                    .is_some_and(|v| v.1 <= need.count)
            {
                // Near the swing limit, chasing a moving item around a
                // bend costs the long arm an appreciable part of a cycle.
                let cap = parts.ports.arm_rate(name, parts.options.tech_bonuses);
                if need.pin.rate > 0.9 * cap * f64::from(need.count) {
                    continue;
                }
            }
            // A slow consumer that grabs a whole handful can repeatedly
            // drain a trickle before its neighbours see a single item.
            // Bound the pickup batch only if a one-item hand can keep up.
            let limit = if !need.out
                && net.sinks.len() > 1
                && net.supply <= EPS
                && parts.options.belt_stack_size == 1
                && need.pin.rate
                    <= 0.75
                        * f64::from(need.count)
                        * parts
                            .ports
                            .arm_rate_with_limit(name, parts.options.tech_bonuses, Some(1))
            {
                Some(1)
            } else if need.out
                && need.pin.shared
                && net.export <= EPS
                && net.paired_with.is_none()
                && parts.options.belt_stack_size == 1
            {
                // Independent arms race for the same output inventory.
                // Take only the smallest swing that meets this cut, so
                // a side with spare capacity cannot drain its sibling.
                (1..=3).find(|&n| {
                    parts
                        .ports
                        .arm_rate_with_limit(name, parts.options.tech_bonuses, Some(n))
                        * f64::from(need.count)
                        + EPS
                        >= need.pin.rate
                })
            } else {
                parts.hand_limit(name, need.out, need.count, need.pin.rate)
            };
            r.edges(|p, d| {
                for step in 1..=reach {
                    let at = p.step(d, step);
                    let tap = at.step(d, reach);
                    if self.free(at) && self.free(tap) && r.contains(at.step(d, -reach)) {
                        let arm = Arm {
                            at,
                            pickup: if need.out { d.opposite() } else { d },
                            name,
                            filter: filter.then_some(net.key),
                            limit,
                        };
                        v.push(Site {
                            at: tap,
                            kind: Kind::Arm(arm),
                            pin: index,
                            cost: if reach == 1 { 0 } else { 9 + step as u32 },
                        });
                    }
                }
            });
        }
    }

    fn path(&mut self, i: usize, net: &Net<'a>) -> Option<()> {
        let f = self.shape;
        let mut todo = Vec::new();
        for (out, pins) in [(true, &net.sources), (false, &net.sinks)] {
            for &pin in pins {
                if self.served.contains(&(i, pin.machine)) {
                    continue;
                }
                if self.runs.contains_key(&(i, pin.machine)) {
                    todo.push(Need { pin, out, count: 0 });
                    continue;
                }
                if out && self.problem.units[pin.machine].is_direct_drop {
                    if net.isolated {
                        todo.push(Need { pin, out, count: 1 });
                    }
                    continue;
                }
                let hands = |load| {
                    [1, 2]
                        .into_iter()
                        .filter_map(|reach| {
                            self.problem
                                .parts
                                .hands(reach, out, net.key, load)
                                .map(|h| h.1)
                        })
                        .min()
                };
                let mut count = hands(pin.rate)?;
                // A lone unloader on a shared belt can start its swing
                // before a full hand accumulates. Leave a duty-cycle
                // margin here. Parallel unloaders already overlap swings.
                if out
                    && count == 1
                    && net.sinks.len() > 1
                    && net.sources.len() == 1
                    && net.supply <= EPS
                {
                    count = hands(pin.rate / 0.9)?;
                }
                if count > 16 {
                    return None;
                }
                for _ in 0..count {
                    todo.push(Need { pin, out, count });
                }
            }
        }
        // The first drop on a saturated lane can fill it before a
        // downstream machine gets a chance. Give the machines with only
        // one outlet priority. A shared producer can send the remainder
        // to its other belt. Use the same order for competing pickups.
        todo.sort_by_key(|t| (!t.out, t.pin.shared));
        let mut start = vec![];
        let mut spill = None;
        let mut merge = net.supply > EPS && !net.sources.is_empty();
        let mut primary = None;
        let first_arm = self.arms.len();
        let drops = todo.iter().take_while(|t| t.out).count();
        let before = self.distance;
        if let Some(s) = self.stubs.remove(&i) {
            self.resume(s);
            start.push(s);
        } else if net.supply > EPS && !merge {
            start = self.inlets();
        } else {
            let sources = todo
                .iter()
                .take_while(|v| v.out && v.pin.shared == todo[0].pin.shared)
                .count();
            let start_id = (0..sources).max_by_key(|&j| {
                let p = f.rects[todo[j].pin.machine].center();
                if net.sinks.is_empty() {
                    (f.w - 1 - p.0).min(p.1.min(f.h - 1 - p.1))
                } else {
                    net.sinks
                        .iter()
                        .map(|t| p.dist(f.rects[t.machine].center()))
                        .min()
                        .unwrap()
                }
            })?;
            let first = todo.remove(start_id);
            if let Some(&r) = self.runs.get(&(i, first.pin.machine)) {
                start.push(self.start_run(r, true)?);
            } else {
                primary = Some(first.pin.machine);
                self.sites(net, first, 0, &mut start);
            }
        }
        let mut goals = vec![];
        let align = self.runs.is_empty()
            && !net.sinks.iter().any(|pin| pin.shared)
            && net.sinks.len() > 1
            && net.supply <= EPS
            && net.sinks.iter().all(|p| {
                self.problem.units[p.machine].recipe
                    == self.problem.units[net.sinks[0].machine].recipe
            });
        let group: Vec<_> = if align {
            net.sinks.iter().map(|s| s.machine).collect()
        } else {
            Vec::new()
        };
        let mut visits = vec![];
        while let Some(first) = todo.first() {
            if !first.out && merge {
                let feed = self.merge(i, &start)?;
                start.clear();
                start.push(feed);
                merge = false;
            }
            if !first.out && net.spill && spill.is_none() {
                let (mut feed, excess) = self.fork(i, &start, false)?;
                if net.divert {
                    let Kind::Tail(Some(d)) = feed.kind else {
                        return None;
                    };
                    // No inserter may take from the stopped belt itself.
                    self.conveyor(feed.at, d, None)?;
                    self.release.insert(net.key, (feed.at.0, feed.at.1));
                    feed.at = feed.at.step(d, 1);
                    if !self.free(feed.at) {
                        return None;
                    }
                }
                start.clear();
                start.push(feed);
                spill = Some(excess);
                primary = None;
            }
            goals.clear();
            // A whole run of slow consumers can fill its intermediate
            // belts before a lone, faster consumer sees the first item.
            // Serve independent contacts ahead of a competing bank on
            // the same internal belt. Do not reorder split contacts.
            let fastest_loose = if !first.out
                && net.supply <= EPS
                && !self.runs.is_empty()
                && !net.sinks.iter().any(|p| p.shared)
            {
                todo.iter()
                    .filter(|t| !self.runs.contains_key(&(i, t.pin.machine)))
                    .map(|t| t.pin.rate)
                    .fold(0., f64::max)
            } else {
                0.
            };
            for (j, &need) in todo
                .iter()
                .enumerate()
                .take_while(|(_, v)| v.out == first.out && v.pin.shared == first.pin.shared)
            {
                if align
                    && !first.out
                    && let Some(order) = self.order.get(&group)
                    && order.get(visits.len()) != Some(&need.pin.machine)
                {
                    continue;
                }
                if let Some(&r) = self.runs.get(&(i, need.pin.machine)) {
                    // One free slot after a reducing step can tie up
                    // several items of shared input. A final product
                    // or an expanding step has no such internal buffer.
                    let machine = &self.problem.units[need.pin.machine];
                    let defer = need.pin.rate + EPS < fastest_loose
                        && matches!(machine.item_outputs.as_slice(), [(key, rate)]
                            if need.pin.rate > *rate + EPS
                            && !self.problem.base.target_outputs.iter().any(|(k, _)| k == key));
                    if !defer {
                        goals.push(self.end_run(r, j));
                    }
                } else {
                    self.sites(net, need, j, &mut goals);
                }
            }
            let last_pickup = todo.len() == 1
                && !first.out
                && net.export <= EPS
                && !net.spill
                && !self.outlets.contains_key(&i);
            let (_, mut next) = self.reach_contact(i, &start, &goals, last_pickup)?;
            let need = todo.remove(next.pin);
            if let Some(&r) = self.runs.get(&(i, need.pin.machine)) {
                next = self.start_run(r, false)?;
            }
            if align && !need.out && !todo.iter().any(|v| v.pin.machine == need.pin.machine) {
                visits.push(need.pin.machine);
            }

            if let Some(m) = primary.take()
                && net.supplement.contains(&m)
            {
                let first = self.arms[self.arms.len() - 2];
                self.buffers.push((i, first.at, Buffer::Supplement));
            }
            if need.out && net.supplement.contains(&need.pin.machine) {
                self.buffers
                    .push((i, self.arms.last()?.at, Buffer::Supplement));
            }
            start.clear();
            start.push(next);
        }
        if align {
            self.order.entry(group).or_insert(visits);
        }
        if let Some(excess) = spill {
            self.cap(i, *start.first()?)?;
            self.resume(excess);
            start.clear();
            start.push(excess);
        }
        if let Some(&outlet) = self.outlets.get(&i) {
            self.resume(outlet);
            self.extend(i, &start, &[outlet])?;
        } else if net.export > EPS || net.spill {
            goals.clear();
            // A hand can unload beyond the pulse sensor on its landing
            // tile. Competing products must cross a separate counting belt
            // even when the final arm already reaches the factory edge.
            // Only a confluence needs this separation. For an isolated
            // contact keep backpressure at the hand: one extra length of
            // loaded belt may represent many minutes of production.
            let metered = (net.sources.len() > 1 || self.arms.len() - first_arm > 1)
                && self.problem.metered.contains(net.key);
            let tail = start.first()?.at;
            let mut outlet = |p: Point, d| {
                if self.free(p)
                    && (net.sinks.is_empty() || net.spill || tail != p)
                    && (!metered || !start.iter().any(|s| s.at == p))
                {
                    goals.push(Site {
                        at: p,
                        kind: Kind::Export(d),
                        pin: 0,
                        cost: 0,
                    });
                }
            };
            for y in 0..f.h {
                outlet(Point(f.w - 1, y), East);
            }
            for x in 1..f.w {
                outlet(Point(x, 0), North);
                outlet(Point(x, f.h - 1), South);
            }
            self.export(i, &start, &goals, metered)?;
        } else {
            self.cap(i, *start.first()?)?;
        }
        // A simple internal collection visits every producer before the
        // first pickup. Record the actual drop hands, not the total arm
        // count. Split, mixed and pre-routed flows have their own rules.
        if drops >= 3
            && net.sources.len() > 1
            && net.supply <= EPS
            && net.export <= EPS
            && !net.spill
            && !net.isolated
            && net.paired_with.is_none()
            && self.runs.is_empty()
            && net
                .sources
                .iter()
                .all(|p| !p.shared && !self.problem.units[p.machine].is_direct_drop)
            && net.sources.iter().map(|p| p.rate).sum::<f64>() + EPS
                >= crate::belt_lanes::lane_capacity(self.problem.parts.speed)
            && self.arms.len() >= first_arm + drops
        {
            self.collectors.push(first_arm..first_arm + drops);
        }
        // A slow, unbranched intermediate can otherwise hold several
        // minutes of work before its producer sees backpressure. In a
        // split-and-rejoin dependency this also starves its sibling.
        // Never watch a whole multi-consumer segment. If its last
        // pickup stalls, that tail would lock out every earlier pickup.
        if net.sinks.len() == 1
            && net.export <= EPS
            && !net.spill
            && net.supply <= EPS
            && let [p] = net.sources.as_slice()
            && !self.problem.units[p.machine].is_direct_drop
            && self.problem.units[p.machine].item_outputs.len() == 1
            && self.problem.parts.options.pace_recovery
            && self
                .problem
                .parts
                .ports
                .clock_lane_rates
                .contains_key(&self.problem.belt.belt_name)
            && self.arms.len() - first_arm == net.sinks.len() + 1
        {
            let transit = f64::from(self.distance - before) * 8.0 / self.problem.parts.speed;
            let limit = (p.rate * (transit + 5.)).ceil() as u32 + 1;
            if limit < 4 * (self.distance - before) as u32 {
                self.buffers
                    .push((i, self.arms[first_arm].at, Buffer::Fixed(limit)));
            }
        }
        Some(())
    }
}

/// Reuse the piped floor (including failed rotations) across
/// independent belt orders. The cache never outlives one placement.
#[derive(Default)]
pub(super) struct Utilities<'a>([Option<Option<Board<'a>>>; 4]);

#[derive(Clone, Copy)]
pub(super) enum Pass {
    Crowded,
    Shuffle,
    Perimeter,
    Runs,
    PerimeterRuns,
    CompactRuns,
    Aligned,
    Contacts,
}
impl Pass {
    pub(super) fn variants(grouped: bool, all_edges: bool) -> &'static [Self] {
        use Pass::*;
        match (grouped, all_edges) {
            (true, true) => &[Crowded, Perimeter, PerimeterRuns, Runs, Contacts],
            (false, true) => &[Crowded, Shuffle, Perimeter, Contacts],
            (true, false) => &[Crowded, Shuffle, Runs, Contacts],
            (false, false) => &[Crowded, Shuffle, Contacts],
        }
    }
    pub(super) fn primary(self) -> bool {
        !self.bundles() && !matches!(self, Self::Contacts)
    }
    fn bundles(self) -> bool {
        matches!(
            self,
            Self::Runs | Self::PerimeterRuns | Self::CompactRuns | Self::Aligned
        )
    }
}

pub(super) fn connect<'a>(
    problem: &'a Problem<'a>,
    shape: &'a Floor,
    pressure: &[i32],
    rng: &mut Random,
    pass: Pass,
    cached: &mut Utilities<'a>,
) -> std::result::Result<Board<'a>, usize> {
    let mut board = if problem.wet {
        let rotation = rng.index(4);
        cached.0[rotation]
            .get_or_insert_with(|| {
                let mut board = Board::new(problem, shape);
                board.pipes(rotation).ok()?;
                Some(board)
            })
            .clone()
            .ok_or(problem.nets.len())?
    } else {
        Board::new(problem, shape)
    };
    board.compact_contacts = matches!(pass, Pass::Contacts | Pass::CompactRuns | Pass::Aligned);
    board.perimeter = matches!(pass, Pass::Perimeter | Pass::PerimeterRuns)
        || board.compact_contacts && problem.parts.options.belt_stack_size <= 1;
    for (i, net) in problem.nets.iter().enumerate() {
        if let Some(j) = net.paired_with
            && i < j
        {
            board.pair(i, j).ok_or(i)?;
        }
    }
    if let Some(feed) = problem.blend {
        feed.header(&mut board, rng).ok_or(problem.nets.len())?;
    }
    let mut pending = vec![];
    let mut residual = BTreeMap::new();
    if let Some(stream) = &problem.stream {
        stream.connect(&mut board, rng).ok_or(problem.nets.len())?;
    }
    for (i, net) in problem.nets.iter().enumerate() {
        if net
            .sources
            .iter()
            .any(|p| problem.units[p.machine].is_direct_drop)
        {
            if net.isolated || board.stubs.contains_key(&i) {
                pending.push(i);
            }
        } else if (!net.sources.is_empty() || !net.sinks.is_empty()) && !direct(&mut board, net) {
            if !problem.deliveries.is_empty()
                && matches!(pass, Pass::Shuffle | Pass::Contacts)
                && let Some(rest) = local_drops(&mut board, net)
            {
                if rest.sinks.is_empty() {
                    continue;
                }
                residual.insert(i, rest);
            }
            pending.push(i);
        }
    }
    // Place constrained storage contacts before belts on one pass, or
    // tuck them into remaining spaces after routing on another.
    let early = matches!(pass, Pass::Crowded | Pass::PerimeterRuns);
    if early {
        storage::place(&mut board).ok_or(problem.nets.len())?;
    }
    if pass.bundles() && problem.stream.is_none() {
        board.reserve_runs(&pending, &mut *rng, matches!(pass, Pass::Aligned));
    }
    rng.shuffle(&mut pending);
    pending.sort_by_key(|&i| {
        let net = &problem.nets[i];
        let size = (net.sinks.len() + net.sources.len()) as i32;
        -(if matches!(pass, Pass::Crowded | Pass::Contacts) {
            size * 2 + pressure[i].min(6)
        } else if pass.bundles() {
            (size.min(4) + pressure[i].min(6))
                * i32::from(!net.sources.is_empty() && !net.sinks.is_empty())
        } else {
            0
        })
    });
    for i in pending {
        if board
            .path(i, residual.get(&i).unwrap_or(&problem.nets[i]))
            .is_none()
        {
            return Err(i);
        }
    }
    if !early {
        storage::place(&mut board).ok_or(problem.nets.len())?;
    }
    Ok(board)
}
