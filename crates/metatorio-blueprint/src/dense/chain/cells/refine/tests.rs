use super::super::tests::sample;
use super::*;

pub(super) fn banks() -> Graph {
    let (mut g, _) = sample(3);
    let original = g.cells.clone();
    g.cells = (0..12)
        .map(|i| {
            let mut c = original[i % 2].clone();
            c.size = (8 + ((i * 7) % 13) as i32, 5 + ((i * 5) % 9) as i32);
            c.margin = (i % 3) as i32;
            c
        })
        .collect();
    g.reindex(&BTreeSet::new());
    g
}

pub(super) fn legal(g: &Graph, p: &Proposal) {
    assert_eq!(g.cells.len(), p.poses.len());
    for (i, c) in g.cells.iter().enumerate() {
        let a = p.poses[i];
        assert!(a.x >= 0 && a.y >= 0 && a.x + c.size.0 <= p.size.0 && a.y + c.size.1 <= p.size.1);
        for &pin in &c.pins {
            let (x, y) = a.pin(c, pin).p;
            assert!((0..p.size.0).contains(&x) && (0..p.size.1).contains(&y));
        }
        for (j, d) in g.cells[..i].iter().enumerate() {
            let b = p.poses[j];
            assert!(
                a.x + c.size.0 <= b.x
                    || b.x + d.size.0 <= a.x
                    || a.y + c.size.1 <= b.y
                    || b.y + d.size.1 <= a.y
            );
        }
    }
}

fn shape() -> arrange::Shape {
    arrange::Shape {
        rows: 4,
        gap: 0,
        aisle: 7,
        border: 3,
        power: Some((2, 9)),
    }
}

#[test]
fn odd_shelves_move_a_discharge_only_by_a_half_turn() {
    let mut g = banks();
    for cell in g.cells.iter_mut().step_by(2) {
        cell.a.plan.branches[0].is_direct_drop = true;
    }
    let s = arrange::Shape { rows: 3, ..shape() };
    let mut opt = LayoutOptions::default();
    opt.search.placement_trials = 0;
    assert!(polish(&g, s, &opt).is_none());
    opt.search.placement_trials = 50;
    for seed in 0..8 {
        opt.search.seed = seed;
        let (poses, size) = polish(&g, s, &opt).unwrap();
        for p in poses.iter().step_by(2) {
            assert_eq!(p.flip, p.mirror);
        }
        legal(
            &g,
            &Proposal {
                poses,
                size,
                score: 0,
            },
        );
    }
}

#[test]
fn swaps_with_unequal_footprints_reflow_before_scoring() {
    let g = banks();
    let f = Objective::new(&g, 12);
    let initial = packing::refine(&f, shape(), 0, 2, 0).unwrap();
    let best = packing::refine(&f, shape(), 0, 2, 2500).unwrap();
    let replay = packing::refine(&f, shape(), 0, 2, 2500).unwrap();
    assert!(best.score < initial.score);
    assert_eq!(best.score, f.score(&best.poses, best.size));
    let key = |p: &Proposal| {
        p.poses
            .iter()
            .map(|a| (a.x, a.y, a.mirror, a.flip))
            .collect::<Vec<_>>()
    };
    assert_eq!(key(&best), key(&replay));
    legal(&g, &best);
    for seed in 1..8 {
        legal(&g, &packing::refine(&f, shape(), seed, 3, 500).unwrap());
    }
}

#[test]
fn joining_fluid_banks_restores_original_socket_and_branch_ids() {
    let mut g = banks();
    for i in [1, 4, 7] {
        let c = &mut g.cells[i];
        c.pins.clear();
        c.wet = true;
        c.size.1 += 25;
        let b = &mut c.a.plan.branches[0];
        b.item_inputs.clear();
        b.item_outputs.clear();
        b.fluid_inputs.push(("coolant".into(), 1.));
    }
    g.reindex(&BTreeSet::new());
    let f = Objective::new(&g, 25);
    let column = PipeColumn::split(&g).unwrap();
    let body = &column.body;
    for (i, c) in body.cells.iter().enumerate() {
        for p in &c.pins {
            let n = &body.nets[p.net];
            assert!(if p.out { &n.sources } else { &n.sinks }.contains(&i));
        }
    }
    let core = packing::refine(&Objective::new(body, 25), shape(), 11, 3, 800).unwrap();
    for west in [true, false] {
        let p = column.join(&f, &core, west);
        legal(&g, &p);
        assert_eq!(p.score, f.score(&p.poses, p.size));
        let dx = if west { p.size.0 - core.size.0 } else { 0 };
        for (j, &i) in column.indices.iter().enumerate() {
            for pin in &g.cells[i].pins {
                let old = core.poses[j].pin(&body.cells[j], *pin);
                let new = p.poses[i].pin(&g.cells[i], *pin);
                assert_eq!(old.dir, new.dir);
                assert_eq!(
                    (old.p.0 + dx, old.p.1 + (p.size.1 - core.size.1) / 2),
                    new.p
                );
            }
        }
    }
}

#[test]
fn external_cost_can_use_any_edge_and_tracks_actual_socket() {
    let (mut g, _) = sample(3);
    g.cells.truncate(1);
    g.nets.truncate(1);
    g.cells[0].pins.truncate(1);
    g.reindex(&BTreeSet::new());
    let f = Objective::new(&g, 0);
    let p = Pose {
        x: 2,
        y: 22,
        ..Pose::default()
    };
    let q = Pose { mirror: true, ..p };
    let r = Pose { x: 46, ..q };
    let score = |p| f.score(&[p], (60, 60));
    assert!(score(p) < score(q));
    assert_eq!(score(p), score(r));
    assert_eq!(g.occupied_area(&[p], None), 120);
    assert_eq!(g.area_floor(&[p], 60), 384);
}

#[test]
fn cached_sockets_match_all_four_faces_under_both_reflections() {
    let g = banks();
    let cell = &g.cells[0];
    for face in [North, South, East, West] {
        for out in [false, true] {
            let pin = Pin {
                face,
                out,
                offset: 2,
                ..cell.pins[0]
            };
            let cached = Socket::new(0, cell, pin);
            for flip in [false, true] {
                for mirror in [false, true] {
                    let p = Pose {
                        x: 42,
                        y: 31,
                        flip,
                        mirror,
                    };
                    assert_eq!(
                        p.pin(cell, pin).p,
                        (
                            p.x + cached.x[mirror as usize],
                            p.y + cached.y[flip as usize]
                        )
                    );
                }
            }
        }
    }
}
