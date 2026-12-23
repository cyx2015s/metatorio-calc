//! Stagger banks along an aisle. A shallow pair can face each other
//! across the space beside a deeper neighbour. Actual sockets, fluids
//! and power still have to fit after choosing the offsets.
use super::*;

#[derive(Clone, Copy)]
enum Align {
    First,
    Middle,
    Last,
}

// Keep the vertical order of banks with overlapping projections.
// Two outward-facing ends only need a service gap. Each inward-facing
// end wants half an aisle. Never enlarge a gap already in the placement.
fn stagger(
    objective: &Objective<'_>,
    p: &Proposal,
    aisle: i32,
    clearance: i32,
    align: Align,
) -> Option<Proposal> {
    let cells = &objective.g.cells;
    let n = p.poses.len();
    let mut order: Vec<_> = (0..n).collect();
    order.sort_by_key(|&i| p.poses[i].y);
    let border = p.poses[*order.first()?].y.min(3);
    let mut first = vec![border; n];
    let mut edges = vec![vec![]; n];
    let mut height = 0;
    for (k, &i) in order.iter().enumerate() {
        let b = p.poses[i];
        let (w, h) = cells[i].size;
        for &j in &order[..k] {
            let a = p.poses[j];
            let (u, v) = cells[j].size;
            if a.x + u + clearance <= b.x || b.x + w + clearance <= a.x || a.y + v > b.y {
                continue;
            }
            let faces = i32::from(a.flip) + i32::from(!b.flip);
            let gap = b.y - a.y - v;
            let pitch = v + gap.min(2 + faces * (aisle - 2) / 2);
            first[i] = first[i].max(first[j] + pitch);
            edges[j].push((i, pitch));
        }
        height = height.max(first[i] + h);
    }
    height += border;
    if height >= p.size.1 {
        return None;
    }

    // Forward and backward longest paths bound each free interval.
    // Taking the same fraction for all banks preserves every inequality.
    let mut last = vec![height; n];
    let mut poses = p.poses.clone();
    for &i in order.iter().rev() {
        last[i] = height - border - cells[i].size.1;
        for &(j, d) in &edges[i] {
            last[i] = last[i].min(last[j] - d);
        }
        poses[i].y = match align {
            Align::First => first[i],
            Align::Middle => first[i] + (last[i] - first[i]) / 2,
            Align::Last => last[i],
        };
    }
    let size = (p.size.0, height);
    Some(Proposal {
        score: objective.score(&poses, size),
        poses,
        size,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Access {
    Open,
    PipesFirst,
    Inline,
}

pub(super) struct Offset {
    pub(super) trial: Trial,
    access: Access,
    retry: bool,
}

impl Offset {
    pub(super) fn route(
        self,
        g: &Graph,
        data: &Extracted,
        parts: &Parts<'_>,
        minimum: usize,
        routing: Routing,
    ) -> Result<Candidate> {
        let Trial { field, effort } = self.trial;
        let mut first = routing;
        match self.access {
            Access::Open => (),
            Access::PipesFirst => first.pipes_first = true,
            Access::Inline => first.junctions.approach = connect::Approach::Inline,
        }
        let mut scars = vec![];
        let attempt = proposal(
            g,
            data,
            parts,
            minimum,
            field.poses.clone(),
            field.size,
            effort,
            first,
            &mut scars,
        );
        // Only reroute near misses. A blocked pipe or an inaccessible
        // power pole cannot be fixed by negotiating more belt paths.
        if self.retry && attempt.is_err() && (1..=5).contains(&scars.len()) {
            let effort = route::Effort {
                rounds: 95,
                rise: 5,
                ..Default::default()
            };
            proposal(
                g,
                data,
                parts,
                minimum,
                field.poses,
                field.size,
                effort,
                routing,
                &mut scars,
            )
        } else {
            attempt
        }
    }
}

pub(super) fn plans(
    objective: &Objective<'_>,
    trials: &[Trial],
    columns: &[Trial],
    wet: usize,
    large: bool,
    rank: impl Fn(&Trial) -> (bool, i64),
    budget: usize,
) -> Vec<Offset> {
    let aisle = if large { 8 } else { 6 };
    let n = objective.g.cells.len();
    let candidates = |width, clearance, align| {
        let mut variants: Vec<_> = trials
            .iter()
            .chain(columns)
            .filter_map(|t| {
                let field = stagger(objective, &t.field, width, clearance, align)?;
                Some(Trial {
                    field,
                    effort: t.effort,
                })
            })
            .collect();
        variants.sort_by_key(&rank);
        variants.into_iter()
    };
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    let mut add = |trial: Trial, access, retry| {
        let p = &trial.field;
        let positions: Vec<_> = p
            .poses
            .iter()
            .map(|q| (q.x, q.y, q.flip, q.mirror))
            .collect();
        if seen.insert((p.size, positions, access)) {
            result.push(Offset {
                trial,
                access,
                retry: retry || n <= 12,
            });
        }
    };
    let mut center = candidates(aisle, 1, Align::Middle);
    if large && budget > CENTERED_OFFSETS {
        // Rank one placement by route estimates and one by physical
        // bounds. The latter can expose a narrower gap between banks
        // even when its longest link is expensive.
        if let Some(trial) = center.next() {
            add(trial, Access::Open, false);
        }
        if let Some(trial) =
            center.min_by_key(|t| (rank(t).0, objective.g.occupied_area(&t.field.poses, None)))
        {
            add(trial, Access::Open, false);
        }
    } else {
        for t in center.take(CENTERED_OFFSETS.min(budget)) {
            add(t, Access::Open, false);
        }
    }
    if budget <= CENTERED_OFFSETS {
        return result;
    }
    if wet > 0
        && let Some(t) = candidates(aisle + 1, 1, Align::First).next()
    {
        add(t, Access::PipesFirst, false);
    }
    // Use the runner-up and then the next placement at the opposite
    // end of the interval so the same shelf order gets fewer tries.
    let mut back = candidates(aisle + 1, 1, Align::Last).skip(1);
    if let Some(t) = back.next() {
        add(t, Access::Inline, false);
    }
    if large && let Some(t) = back.next() {
        add(t, Access::Open, false);
    }

    // A two-tile landing can keep a turn or a pole accessible beside
    // the socket. Keep both outside faces of a dedicated pipe column.
    let landing = candidates(aisle, 2, Align::Middle);
    for (i, t) in landing.take(3).enumerate() {
        match i {
            0 if wet > 0 && !large => add(t, Access::PipesFirst, false),
            2 if large => add(t, Access::Open, true),
            _ => (),
        }
    }
    if 3 * wet >= n {
        for t in columns.iter().take(2) {
            if let Some(field) = stagger(objective, &t.field, aisle, 2, Align::Last) {
                add(
                    Trial {
                        field,
                        effort: t.effort,
                    },
                    Access::Open,
                    true,
                );
            }
        }
    }
    result.truncate(budget);
    result
}

#[cfg(test)]
mod tests {
    use super::super::tests::{banks, legal};
    use super::*;

    #[test]
    fn short_banks_move_beside_the_opposite_long_bank_without_losing_the_aisle() {
        let mut g = banks();
        g.cells.truncate(4);
        for (c, h) in g.cells.iter_mut().zip([12, 5, 5, 12]) {
            c.size = (12, h);
        }
        g.reindex(&BTreeSet::new());
        let poses = [
            (3, 3, true),
            (16, 10, true),
            (3, 23, false),
            (16, 23, false),
        ]
        .into_iter()
        .map(|(x, y, flip)| Pose {
            x,
            y,
            flip,
            mirror: x == 16,
        })
        .collect();
        let p = Proposal {
            poses,
            size: (31, 38),
            score: 0,
        };
        let model = Objective::new(&g, 12);
        for align in [Align::First, Align::Middle, Align::Last] {
            let q = stagger(&model, &p, 6, 1, align).unwrap();
            legal(&g, &q);
            assert_eq!(q.size, (31, 29));
            assert_eq!(q.poses[2].y, 21);
            assert_eq!(q.poses[3].y, 14);
            for (i, pose) in q.poses.iter().enumerate() {
                assert_eq!(
                    (pose.x, pose.flip, pose.mirror),
                    (p.poses[i].x, p.poses[i].flip, p.poses[i].mirror)
                );
            }
            assert_eq!(q.score, model.score(&q.poses, q.size));
            assert!(stagger(&model, &q, 6, 1, align).is_none());
        }
        let reserved = stagger(&model, &p, 6, 2, Align::Middle).unwrap();
        assert!(reserved.size.1 > 29);
        legal(&g, &reserved);
    }

    #[test]
    fn congested_boards_reserve_a_slot_for_the_smallest_physical_footprint() {
        let mut g = banks();
        g.cells.truncate(2);
        for cell in &mut g.cells {
            cell.size = (10, 6);
        }
        g.reindex(&BTreeSet::new());
        let model = Objective::new(&g, 12);
        let trials = [29, 23, 15].map(|x| {
            Trial::new(
                Proposal {
                    poses: vec![
                        Pose {
                            x: 3,
                            y: 3,
                            ..Default::default()
                        },
                        Pose {
                            x,
                            y: 3,
                            ..Default::default()
                        },
                    ],
                    size: (x + 13, 22),
                    score: 0,
                },
                false,
                false,
            )
        });
        // Give the wider mock arrangements the better routing estimate.
        let rank = |t: &Trial| (false, -i64::from(t.field.size.0));
        let list = plans(&model, &trials, &[], 0, true, rank, 6);
        assert_eq!(list[0].trial.field.poses[1].x, 29);
        assert_eq!(list[1].trial.field.poses[1].x, 15);
        assert!(list.len() <= 6);
        for x in &list {
            legal(&g, &x.trial.field);
        }
        assert!(plans(&model, &trials, &[], 0, true, rank, 0).is_empty());
    }
}
