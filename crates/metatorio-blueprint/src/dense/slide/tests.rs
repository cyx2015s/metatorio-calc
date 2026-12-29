use super::*;
use crate::layout::ProductionPort;
use crate::schema::BlueprintEntity;
use crate::{Blueprint, FactoryPlan};

fn block(x: i32) -> Rect {
    Rect {
        x,
        y: 0,
        w: 1,
        h: 1,
    }
}

#[test]
fn limiting_paths_match_exhaustive_integer_movements() {
    // Directed constraints include zero-clearance contacts, cycles and
    // objects which are only indirectly attached to the edge.
    let r = [block(-2), block(0), block(2), block(4)];
    for word in 0..3usize.pow(6) {
        let mut g = Slack::new(4);
        let mut edges = vec![];
        let mut n = word;
        for (i, j) in [(0, 1), (1, 2), (2, 3), (3, 1), (0, 2), (1, 3)] {
            let d = (n % 3) as i32;
            n /= 3;
            g.limit(i, j, d);
            edges.push((i, j, d));
        }
        let mut best = (6, i32::MAX);
        for a in 0..=2 {
            for b in 0..=4 {
                for c in 0..=6 {
                    let t = [0, a, b, c];
                    if edges.iter().any(|&(i, j, d)| t[j] > t[i] + d) {
                        continue;
                    }
                    best = best.min(((6 - c).max(4 - b).max(2 - a), a + b + c));
                }
            }
        }
        let d = g.solve(&r).unwrap_or_else(|| vec![0; 4]);
        assert!(edges.iter().all(|&(i, j, k)| d[j] <= d[i] + k));
        assert_eq!(
            ((6 - d[3]).max(4 - d[2]).max(2 - d[1]), d.iter().sum()),
            best
        );
    }
}

#[test]
fn a_terminal_and_a_crossing_cannot_capture_a_different_mouth() {
    let mut t = Tunnels::default();
    let mut g = Slack::new(3);
    // The original tunnel (0,0) -> (0,5) crosses another bore at
    // (4,2). Its closest possible final position is x=1, never 0.
    for (i, p, ray) in [(0, (0, 0), 1), (1, (0, 5), -1), (2, (4, 2), 1)] {
        t.add(false, p, i, ray);
    }
    t.protect(&mut g, 5);
    let d = g.solve(&[block(0), block(0), block(4)]).unwrap();
    assert_eq!(d, [0, 0, 3]);

    let mut t = Tunnels::default();
    let mut g = Slack::new(2);
    t.add(true, (0, 0), 0, 0);
    t.add(true, (8, 0), 1, 1);
    t.protect(&mut g, 5);
    assert_eq!(g.solve(&[block(0), block(8)]).unwrap(), [0, 2]);
}

#[test]
fn a_tower_may_shift_but_a_miss_must_remain_a_miss() {
    let r = [
        Rect {
            x: -4,
            y: 0,
            w: 2,
            h: 3,
        },
        block(0),
        block(4),
    ];
    let mut g = Slack::new(3);
    preserve_fields(&mut g, &r, &[(0, 3)], &[1, 2]);
    let d = g.solve(&r).unwrap();
    assert_eq!(d, [0, 0, 3]);
}

fn aisle(direction: Direction, name: &str) -> Candidate {
    let mut bp = Blueprint::new("test", None, vec![]);
    for x in 0..9 {
        let mut e = BlueprintEntity::new(100 + x, name, f64::from(x) + 0.5, 0.5);
        e.direction = Some(direction.as_u8());
        bp.entities.push(e);
    }
    let layout = crate::LayoutReport {
        bounding_box: (0, 0, 8, 0),
        total_entities: 9,
        item_ports: vec![
            ProductionPort {
                resource: "A".into(),
                output: false,
                rate: 1.,
                x: 0,
                y: 0,
                side: Direction::West,
            },
            ProductionPort {
                resource: "A".into(),
                output: true,
                rate: 1.,
                x: 8,
                y: 0,
                side: Direction::East,
            },
        ],
        ..Default::default()
    };
    Candidate {
        deferred: false,
        blueprint: bp,
        plan: FactoryPlan::default(),
        layout,
    }
}

#[test]
fn contraction_keeps_physical_ids_at_hands_side_loads_and_controlled_tiles() {
    let o = LayoutOptions::default();
    let axis = Axis { vertical: false };
    let ports = FluidPortRegistry::default();
    let name = o.effective_belt_spec().belt_name;
    for direction in [Direction::East, Direction::West] {
        let mut c = aisle(direction, &name);
        c.blueprint.wires.push([102, 1, 106, 1]);
        let mut source = BlueprintEntity::new(200, &name, 4.5, -0.5);
        source.direction = Some(Direction::South.as_u8());
        c.blueprint.entities.push(source);
        c.layout.bounding_box.1 = -1;
        let mv = solve(&c, &o, &ports, axis).unwrap();
        let q = apply(&c, axis, mv).unwrap();
        let es = &q.blueprint.entities;
        assert_eq!(
            es.iter().map(|e| e.entity_number).collect::<Vec<_>>(),
            [100, 102, 104, 106, 108, 200]
        );
        assert_eq!(es[5].position.x, es[2].position.x);
        assert_eq!(q.blueprint.wires, c.blueprint.wires);
        assert_eq!(q.layout.item_ports[1].tile(), (4, 0));
        assert_eq!(q.layout.total_entities, 6);
    }
    let mut c = aisle(Direction::East, &name);
    let mut arm = BlueprintEntity::new(200, "fast-inserter", 3.5, 1.5);
    arm.direction = Some(Direction::North.as_u8());
    c.blueprint.entities.push(arm);
    c.blueprint
        .entities
        .push(BlueprintEntity::new(201, "steel-chest", 3.5, 2.5));
    c.layout.bounding_box.3 = 2;
    let (_, registry) = &*crate::dense::demand::tests::DATA;
    let mv = solve(&c, &o, registry, axis).unwrap();
    let q = apply(&c, axis, mv).unwrap();
    for id in [103, 200, 201] {
        let e = q
            .blueprint
            .entities
            .iter()
            .find(|e| e.entity_number == id)
            .unwrap();
        assert_eq!(e.position.x, 1.5);
    }
}

#[test]
fn straight_pipe_can_shorten_but_not_across_its_branch_or_reader() {
    let mut c = aisle(Direction::East, "pipe");
    c.layout.fluid_ports = std::mem::take(&mut c.layout.item_ports);
    c.blueprint.entities[6].control_behavior = Some(serde_json::json!({}));
    c.blueprint
        .entities
        .push(BlueprintEntity::new(200, "pipe", 3.5, 1.5));
    c.layout.bounding_box.3 = 1;
    let axis = Axis { vertical: false };
    let mv = solve(
        &c,
        &LayoutOptions::default(),
        &crate::dense::demand::tests::DATA.1,
        axis,
    )
    .unwrap();
    let q = apply(&c, axis, mv).unwrap();
    let es = &q.blueprint.entities;
    assert_eq!(
        es.iter().map(|e| e.entity_number).collect::<Vec<_>>(),
        [100, 103, 106, 108, 200]
    );
    assert_eq!(es[1].position.x, es[4].position.x);
    assert_eq!(q.layout.fluid_ports[1].tile(), (3, 0));
}

#[test]
fn circuit_relays_are_not_replaceable_power_poles() {
    let o = LayoutOptions::default();
    let mut c = aisle(Direction::East, &o.effective_belt_spec().belt_name);
    c.blueprint.entities.push(BlueprintEntity::new(
        200,
        &o.pole.as_ref().unwrap().name,
        3.5,
        1.5,
    ));
    c.layout.total_poles = 1;
    c.blueprint.wires.push([200, 1, 102, 1]);
    assert!(electrical::lift(&c, &o).is_none());
}
