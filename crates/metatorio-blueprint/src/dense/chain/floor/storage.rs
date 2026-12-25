//! An output chest is an inventory sink. Reserve an arm and the real
//! footprint in the same free space used by pipes, belts and handoffs.
use super::*;
use route::{Arm, Board, Space};

#[derive(Clone, Copy)]
pub(super) struct Delivery<'a> {
    pub key: &'a str,
    pub machine: usize,
    pub rate: f64,
}

/// Debit only the share sold to the player. Leave the LP and the per-unit
/// flows intact for verification, including the machine's internal customers.
pub(super) fn allocate<'a>(
    nets: &mut BTreeMap<&'a str, Net<'a>>,
    units: &[BranchSpec],
    base: &FactoryPlan,
    parts: &Parts<'_>,
    metered: &BTreeSet<&str>,
) -> Vec<Delivery<'a>> {
    let mut jobs = vec![];
    for key in &parts.options.boxed_outputs {
        let Some(net) = nets.get_mut(key.as_str()) else {
            continue;
        };
        let [source] = net.sources.as_mut_slice() else {
            continue;
        };
        let b = &units[source.machine];
        let rate = net.export;
        if rate <= EPS
            || net.supply > EPS
            || net.spill
            || source.shared
            || b.is_direct_drop
            || b.item_outputs.len() != 1
            || !base
                .target_outputs
                .iter()
                .any(|(k, r)| k == key && (*r - rate).abs() <= EPS)
            || ![1, 2]
                .into_iter()
                .any(|r| matches!(parts.direct_hands(r, key, rate), Some((_, 1))))
        {
            continue;
        }
        let internal: f64 = net.sinks.iter().map(|p| p.rate).sum();
        if (internal + rate - source.rate).abs() > EPS * source.rate.max(1.) {
            continue;
        }
        // A second output arm must not drain the machine faster than
        // the net export. The quota circuit will read that arm directly.
        if internal > EPS
            && (!metered.contains(net.key)
                || !parts
                    .ports
                    .clock_lane_rates
                    .contains_key(&parts.options.effective_belt_spec().belt_name))
        {
            continue;
        }
        jobs.push(Delivery {
            key: net.key,
            machine: source.machine,
            rate,
        });
        net.export = 0.;
        source.rate = internal;
        if net.sinks.is_empty() {
            nets.remove(key.as_str());
        }
    }
    jobs
}

#[derive(Clone, Copy)]
struct Contact<'a> {
    arm: Arm<'a>,
    bin: Point,
}

fn contacts<'a>(board: &Board<'a>, job: Delivery<'a>) -> Vec<Contact<'a>> {
    let shape = board.shape;
    let r = shape.rects[job.machine];
    let mut out = vec![];
    for reach in [1, 2] {
        let Some((name, 1)) = board.problem.parts.direct_hands(reach, job.key, job.rate) else {
            continue;
        };
        r.edges(|p, d| {
            for step in 1..=reach {
                let at = p.step(d, step);
                let bin = at.step(d, reach);
                if r.contains(at.step(d, -reach)) && board.free(at) && board.free(bin) {
                    let arm = Arm {
                        at,
                        pickup: d.opposite(),
                        name,
                        filter: None,
                        limit: None,
                    };
                    out.push(Contact { arm, bin });
                }
            }
        });
    }
    // Prefer a short swing. Along the edge, occupy pockets with fewer
    // neighbours first so through routes retain their choice of turns.
    out.sort_by_cached_key(|s| {
        let free = [s.arm.at, s.bin]
            .into_iter()
            .flat_map(|p| DIRS.map(|d| p.step(d, 1)))
            .filter(|p| board.free(*p))
            .count();
        (s.arm.at.dist(s.bin), free)
    });
    out
}

type Choice<'a> = (Delivery<'a>, Vec<Contact<'a>>);

/// A shared gap is a resource, so backtrack when two destinations want
/// the same cell. Limit the work per proposal on crowded modded floors.
fn assign<'a>(board: &mut Board<'a>, todo: &[Choice<'a>], budget: &mut usize) -> bool {
    let Some(((job, sites), rest)) = todo.split_first() else {
        return true;
    };
    for s in sites {
        if *budget == 0 {
            return false;
        }
        if !board.free(s.arm.at) || !board.free(s.bin) {
            continue;
        }
        *budget -= 1;
        let i = board.shape.index(s.bin);
        let n = board.arms.len();
        board.arm(s.arm);
        board.surface[i] = Space::Solid;
        board.deliveries.push((*job, s.bin));
        if assign(board, rest, budget) {
            return true;
        }
        board.deliveries.pop();
        board.surface[i] = Space::Free;
        board.undo_arms(n);
    }
    false
}

pub(super) fn place<'a>(board: &mut Board<'a>) -> Option<()> {
    let jobs = &board.problem.deliveries;
    if jobs.is_empty() {
        return Some(());
    }
    let mut choices = Vec::with_capacity(jobs.len());
    for &job in jobs {
        let sites = contacts(board, job);
        if sites.is_empty() {
            return None;
        }
        choices.push((job, sites));
    }
    choices.sort_by_key(|(_, sites)| sites.len());
    let mut budget = jobs.len() * 12;
    assign(board, &choices, &mut budget).then_some(())
}

// Restart the sequence-pair search with independent routing costs. A
// tight incumbent can otherwise prune wider proposals that would shrink
// further after the routing pass. Reuse only unspent placement trials.
pub(super) fn restarts(
    p: &Problem<'_>,
    minimum: usize,
    bound: &Cell<i64>,
    spare: usize,
    consider: &mut impl FnMut(Result<Candidate>),
) -> usize {
    if p.deliveries.is_empty()
        || p.stream.is_some()
        || p.wet
        || !(3..=20).contains(&p.units.len())
        || p.units
            .iter()
            .any(|u| u.beacon.is_some() || u.is_direct_drop)
    {
        return 0;
    }
    let seed = p.parts.options.search.seed;
    let mut finalists = Finalists::default();
    let mut remaining = spare;
    for restart in 1..=12 {
        if remaining == 0 {
            break;
        }
        let mut rng = placement::Random::new(seed.wrapping_add(restart));
        let mut pressure = vec![0; p.nets.len() + 1];
        let mut attempts = 0;
        let mut best = None;
        let mut ceiling = bound.get().saturating_mul(2).min(8000);
        let mut alternative = None;
        for i in 0..48 {
            if remaining == 0 {
                break;
            }
            let shape = placement::sample(p, &mut rng, i, false);
            if shape.area() > ceiling {
                continue;
            }
            remaining -= 1;
            if let Some(Trial {
                route,
                result: Ok(c),
            }) = route_trial(p, shape, &mut pressure, &mut rng, minimum, &mut attempts)
                && c.layout.area() < ceiling
            {
                ceiling = c.layout.area();
                alternative = best;
                best = Some((route, c));
            }
        }
        for (mut route, c) in best.into_iter().chain(alternative) {
            let ceiling = c.layout.area();
            finalists.keep(c);
            finalists.shrink(ceiling, |local, submit| {
                route.squeeze(p, minimum, local, 60, submit);
            });
        }
    }
    finalists.submit(consider);
    spare - remaining
}
