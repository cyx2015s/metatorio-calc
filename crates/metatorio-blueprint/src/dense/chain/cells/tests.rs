//! Exercise the incidence and coordinate transforms without a game dump.
use super::*;
use crate::extract::BranchBeaconSpec;
use crate::{FluidPortRegistry, LayoutOptions};
use metatorio_runtime::beacon_strategy::ResolvedBeaconGeometry;

fn branch(i: usize, height: i32) -> BranchSpec {
    BranchSpec {
        index: i,
        recipe: format!("process-{i}"),
        recipe_quality: "normal".into(),
        machine: "press".into(),
        machine_quality: "normal".into(),
        exact_machines: 1.8,
        machine_count: 2,
        footprint: (3, 3),
        is_direct_drop: false,
        can_mirror: false,
        is_spoil_buffer: false,
        furnace_modes: vec![],
        machine_modules: vec![],
        catalyst_items: vec![],
        beacon: Some(BranchBeaconSpec {
            beacon: "field".into(),
            quality: "normal".into(),
            count_per_machine: 2,
            geometry: Some(ResolvedBeaconGeometry {
                count: 2,
                share: 1.,
                machine_pitch: 3,
                beacon_pitch: height,
                beacon_size: (3, height),
                radius: 3,
                offset: 0,
                dual_sided: false,
            }),
            share: 1.,
            modules_per_beacon: vec![],
        }),
        item_inputs: if i == 0 {
            vec![("feed".into(), 1.)]
        } else {
            vec![("part".into(), 1.), ("feed".into(), 1.)]
        },
        item_outputs: vec![((if i == 0 { "part" } else { "product" }).into(), 1.)],
        fluid_inputs: vec![],
        fluid_outputs: vec![],
    }
}

fn net(name: &str, sources: Vec<usize>, sinks: Vec<usize>) -> Net {
    Net {
        item: name.into(),
        imports: 0.,
        exports: None,
        standby: None,
        pair: None,
        first_pick: None,
        sources,
        sinks,
    }
}

pub(super) fn sample(height: i32) -> (Graph, Extracted) {
    let plan = FactoryPlan {
        branches: vec![branch(0, height), branch(1, height)],
        ..Default::default()
    };
    let pin = |net, x, out| Pin {
        net,
        offset: x,
        branch: 0,
        out,
        rate: 1.,
    };
    let mut cells = vec![];
    for (i, b) in plan.branches.iter().enumerate() {
        let mut a = empty_assembly(&plan);
        record(&mut a, b, 4, 0, 5);
        cells.push(Cell {
            a,
            wires: vec![],
            origin: (0, 0),
            size: (12, 10),
            wet: false,
            sources: vec![i],
            margin: 0,
            pins: if i == 0 {
                vec![pin(0, 1, false), pin(1, 6, true)]
            } else {
                vec![pin(1, 0, false), pin(0, 2, false), pin(2, 6, true)]
            },
        });
    }
    let mut nets = vec![
        net("feed", vec![], vec![0, 1]),
        net("part", vec![0], vec![1]),
        net("product", vec![1], vec![]),
    ];
    nets[0].imports = 2.;
    nets[2].exports = Some(1.);
    let data = Extracted {
        raw: plan.branches.clone(),
        standby: Default::default(),
        plan,
        curves: vec![],
        exposures: Default::default(),
    };
    (Graph { cells, nets }, data)
}

#[test]
fn direct_groups_keep_both_external_demands_and_the_receiver_mapping() {
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
        "assembling-machine":{"press":{}},
        "inserter":{"fast-inserter":{"pickup_position":[0,-1],"insert_position":[0,1],
            "energy_source":{"type":"electric"},"rotation_speed":0.04,"extension_speed":0.1}}
    }));
    let options = LayoutOptions::default();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: options.effective_belt_spec().items_per_sec,
    };
    for height in [3, 5] {
        let (mut g, data) = sample(height);
        // An export, even one for unscheduled relief only, cannot
        // disappear into a machine-to-machine contact.
        g.nets[1].exports = Some(0.);
        assert!(!direct::fold(&mut g, &data, &parts));
        g.nets[1].exports = None;
        assert!(direct::fold(&mut g, &data, &parts));
        assert_eq!(g.nets.len(), 2);
        assert_eq!(g.nets[0].sinks, [0, 0]);
        assert_eq!(g.nets[1].sources, [0]);
        let c = &g.cells[0];
        assert_eq!(c.sources, [0, 1]);
        assert_eq!(
            c.pins.iter().map(|p| (p.net, p.branch)).collect::<Vec<_>>(),
            [(0, 0), (0, 1), (1, 1)]
        );
        let pose = Pose {
            x: 4,
            y: 5,
            flip: true,
            mirror: true,
        };
        let (mut a, links) = g.place(&data.plan, &[pose]).unwrap();
        assert_eq!(
            a.grid.occupied_bounds(),
            Some((4, 5, 3 + c.size.0, 4 + c.size.1))
        );
        assert_eq!(links.contacts.north.len(), 2);
        assert_eq!(
            links.contacts.outlets[&0], None,
            "direct handoff has no output gate"
        );
        assert_eq!(
            links.contacts.outlets[&1],
            Some(pose.x),
            "the reflected output is on the left"
        );
        assert_eq!(
            pose.pin(c, *c.pins.iter().find(|p| p.out).unwrap()).p.0,
            pose.x
        );
        assert_eq!(g.area_floor(&[pose], 24), 20 * i64::from(5 + c.size.1));
        assert_eq!(a.report.total_beacons, 2);
        coverage::certify(&g, &mut a, &data).unwrap();
    }
}

#[test]
fn check_the_central_beacons_before_joining_tall_faces() {
    let mut options = LayoutOptions::default();
    options.set_pole(&crate::PoleSpec {
        name: "substation".into(),
        footprint: (2, 2),
        supply_radius: 9.,
        wire_reach: 18.,
    });
    // Each face by itself can be powered from the outside. After the
    // join, only an internal pocket can reach the middle transmitter.
    for opening in [1, 2] {
        let (mut graph, _) = sample(3);
        for c in &mut graph.cells {
            c.size.1 = 21;
            let a = &mut c.a;
            for y in (0..21).step_by(3) {
                let id = a
                    .grid
                    .place_rect("field", 9, y, 3, 3, None, |_| {})
                    .unwrap();
                a.machines.push((id, 3, 3));
            }
            a.report.total_beacons = 7;
            a.report.branch_layouts[0].beacon_count = 7;
            for y in 0..21 {
                for x in 0..9 {
                    if (1..1 + opening).contains(&x) && (9..11).contains(&y) {
                        continue;
                    }
                    a.grid.place_rect("wall", x, y, 1, 1, None, |_| {}).unwrap();
                }
            }
        }
        assert_eq!(sharing::supported(&mut graph, &options), opening == 2);
        assert_eq!(graph.cells.len(), if opening == 2 { 1 } else { 2 });
    }
}

#[test]
fn mirrored_beacon_faces_keep_power_ids_and_splitter_priorities() {
    let (mut g, data) = sample(3);
    for c in &mut g.cells {
        let a = &mut c.a;
        let t = a
            .grid
            .place_rect("field", 9, 0, 3, 3, None, |_| {})
            .unwrap();
        let m = a
            .grid
            .place_rect("press", 4, 0, 3, 3, None, |_| {})
            .unwrap();
        a.grid
            .place_rect("gate", 1, 1, 1, 2, Some(East), |e| {
                e.output_priority = Some("left".into())
            })
            .unwrap();
        a.machines = vec![(t, 3, 3), (m, 3, 3)];
        a.report.branch_layouts[0].beacon_count = 1;
        a.report.total_beacons = 1;
    }
    assert!(!sharing::share(&mut g, 9));
    assert!(sharing::share(&mut g, 10));
    assert_eq!(g.cells.len(), 1);
    let (a, _) = g.place(&data.plan, &[Pose::default()]).unwrap();
    assert_eq!(a.report.total_beacons, 1);
    assert_eq!(a.machines, [(1, 3, 3), (2, 3, 3), (4, 3, 3)]);
    let gate = a.grid.entity_at(19, 1).unwrap();
    assert_eq!(gate.direction, Some(West.as_u8()));
    assert_eq!(gate.output_priority.as_deref(), Some("right"));
    assert_eq!(a.grid.entity_at(16, 2).unwrap().entity_number, 4);
    assert_eq!(a.report.branch_layouts[1].x_start, 14);
}

#[test]
fn counter_yields_the_only_connected_substation_site() {
    let (_, data) = sample(3);
    let mut a = empty_assembly(&data.plan);
    let mut links = Links::default();
    record(&mut a, &data.plan.branches[0], 4, 11, 16);
    record(&mut a, &data.plan.branches[1], 13, 11, 16);
    links.contacts.outlets.insert(0, Some(9));
    links.contacts.outlets.insert(1, None);
    let mut options = LayoutOptions::default();
    options.set_pole(&crate::PoleSpec {
        name: "substation".into(),
        footprint: (2, 2),
        wire_reach: 18.,
        supply_radius: 9.,
    });
    let spec = options.effective_belt_spec();
    let mut ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
    ports.pulse_counter = true;
    ports
        .clock_lane_rates
        .insert(spec.belt_name.clone(), spec.items_per_sec / 2.);
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: spec.items_per_sec,
    };
    // The nearest 2x2 pocket is also the only possible pole site.
    // The three control components can all fit on the ledge above.
    let sites = [(9, 9), (10, 9), (9, 10), (10, 10)];
    for y in 0..23 {
        for x in 0..23 {
            if sites.contains(&(x, y)) || (y == 8 && (5..=9).contains(&x)) {
                continue;
            }
            if (x, y) == (9, 11) {
                belt(&mut a.grid, &spec, x, y, North).unwrap();
                continue;
            }
            let name = if (x, y) == (10, 11) {
                &options.inserter_name
            } else {
                "wall"
            };
            a.grid.place_rect(name, x, y, 1, 1, None, |_| {}).unwrap();
        }
    }
    assert!(
        finish_routed(
            a.clone(),
            links.clone(),
            &parts,
            &data.plan,
            0,
            (23, 23),
            &[]
        )
        .is_err()
    );
    let c = finish_routed(a, links, &parts, &data.plan, 0, (23, 23), &[(0, 9, 9)]).unwrap();
    assert_eq!(c.layout.bank_quotas.len(), 1);
    let pole = c
        .blueprint
        .entities
        .iter()
        .find(|e| e.name == "substation")
        .unwrap();
    assert_eq!((pole.position.x, pole.position.y), (10., 10.));
}

#[test]
fn repeat_preserves_boundary_rounding_and_independent_solids() {
    use super::collectors::{can_repeat, half_plan, repeat};
    let (mut g, mut data) = sample(3);
    let plan = &mut data.plan;
    plan.external_items = vec![("feed".into(), 46.)];
    plan.target_outputs = vec![("product".into(), 30.)];
    plan.external_fluids = vec![("water".into(), 1.)];
    plan.branches[0].fluid_inputs = plan.external_fluids.clone();
    assert!(can_repeat(plan, 15.));
    let half = half_plan(plan);
    assert_eq!(half.external_items[0].1, 23.);
    assert_eq!(half.target_outputs[0].1, 15.);
    assert_eq!(half.branches[0].fluid_inputs, half.external_fluids);
    assert_eq!(half.branches[0].machine_count, 1);
    assert_eq!(half.branches[0].exact_machines, 0.9);
    assert_eq!(half.branches[0].index, plan.branches[0].index);
    plan.external_items[0].1 = 45.5;
    assert!(can_repeat(plan, 15.));
    plan.external_items[0].1 = 30.;
    assert!(can_repeat(plan, 15.));
    plan.external_items[0].1 = 45.;
    assert!(!can_repeat(plan, 15.));
    plan.external_items[0].1 = 30.;
    plan.overflow_items.push(("leftover".into(), 0.));
    assert!(!can_repeat(plan, 15.));
    let mut poses = vec![
        Pose {
            x: 3,
            y: 1,
            flip: true,
            mirror: false,
        },
        Pose {
            x: 18,
            y: 1,
            flip: false,
            mirror: false,
        },
    ];
    let mut dims = (36, 14);
    g.nets[1].standby = Some(0);
    repeat(&mut g, &mut poses, &mut dims);
    assert_eq!(g.nets.len(), 6);
    assert_eq!(g.nets[1].sinks, [1]);
    assert_eq!(g.nets[4].sources, [2]);
    assert_eq!(g.nets[4].sinks, [3]);
    assert_eq!(g.nets[4].standby, Some(0));
    assert_eq!(g.nets[4].exports, None);
    assert!(g.cells[..2].iter().flat_map(|c| &c.pins).all(|p| p.net < 3));
    assert!(
        g.cells[2..]
            .iter()
            .flat_map(|c| &c.pins)
            .all(|p| p.net >= 3)
    );
    assert!(poses[0].mirror && !poses[0].flip);
    assert!(!poses[2].mirror && poses[2].flip && poses[2].x > 36);
    assert_eq!(g.cells[0].sources, g.cells[2].sources);
}

// Invented machines and item names keep physical compatibility separate
// from stock recipes. The second press shares just one input with the first.
fn remelt() -> (Extracted, FluidPortRegistry, LayoutOptions) {
    let mut ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
      "item":{
        "ceramic":{"stack_size":40},"glass":{"stack_size":80},"wire":{"stack_size":40},
        "red":{"stack_size":8},"blue":{"stack_size":8},
        "box":{"place_result":"vault"},"bias":{"place_result":"constant-combinator"}
      },
      "constant-combinator":{"constant-combinator":{
          "collision_box":[[-0.35,-0.35],[0.35,0.35]],"circuit_wire_max_distance":9}},
      "container":{"vault":{"circuit_connector":{},"circuit_wire_max_distance":9,
          "collision_box":[[-0.35,-0.35],[0.35,0.35]],"inventory_size":16}},
      "inserter":{"scoop":{"pickup_position":[0,-1],"insert_position":[0,1],
         "rotation_speed":0.04,"extension_speed":0.1,"energy_source":{"type":"electric"},
         "filter_count":4, "wait_for_full_hand":true, "max_belt_stack_size":4,"stack_size_bonus":7,
         "circuit_connector":{},"circuit_wire_max_distance":9}},
      "assembling-machine":{"press":{}},
      "furnace":{"kiln":{"crafting_categories":["remelt"],"allowed_effects":[],"energy_source":{"type":"electric"},
        "vector_to_place_result":[0,-3],"result_inventory_size":6,
        "circuit_connector":{},"circuit_wire_max_distance":9}},
      "recipe":{
        "red-melt":{"category":"remelt","ingredients":[{"name":"red","amount":1}],
          "results":[{"name":"ceramic","amount":1},{"name":"glass","amount":1}]},
        "blue-melt":{"category":"remelt","ingredients":[{"name":"blue","amount":1}],
          "results":[{"name":"wire","amount":1},{"name":"glass","amount":1}]}
      }
    }));
    ports.pulse_counter = true;
    let mut options = LayoutOptions::default();
    options.inserter_name = "scoop".into();
    options.output_inserter_name = None;
    options.belt_stack_size = 4;
    options.tech_bonuses.belt_stack_size_bonus = 3;
    options.pace_recovery = true;
    let mut plan = FactoryPlan::default();
    for (item, base) in [("red", "ceramic"), ("blue", "wire")] {
        let mut a = branch(plan.branches.len(), 3);
        a.footprint = (4, 3);
        a.beacon = None;
        a.machine_count = 1;
        a.exact_machines = 1.;
        a.item_inputs = vec![(base.to_string(), 2.), ("glass".into(), 3.)];
        a.item_outputs = vec![(item.to_string(), 0.5)];
        let mut b = a.clone();
        b.index += 1;
        b.recipe = format!("{item}-melt");
        b.footprint = (4, 2);
        b.machine = "kiln".into();
        b.exact_machines = 0.16;
        b.is_direct_drop = true;
        b.item_inputs = a.item_outputs.clone();
        b.item_outputs = vec![(base.into(), 0.5), ("glass".into(), 0.5)];
        plan.branches.extend([a, b]);
    }
    plan.external_items = vec![
        ("ceramic".into(), 1.5),
        ("wire".into(), 1.5),
        ("glass".into(), 5.),
    ];
    let data = Extracted {
        raw: plan.branches.clone(),
        plan,
        curves: vec![],
        standby: Default::default(),
        exposures: Default::default(),
    };
    (data, ports, options)
}

#[test]
fn buffered_chutes_trade_installations_only_for_a_shorter_span() {
    let (data, ports, mut options) = remelt();
    options.belt_tier = crate::BeltTier::Turbo;
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: options.effective_belt_spec().items_per_sec,
    };
    let mut b = data.plan.branches[1].clone();
    b.beacon = branch(0, 3).beacon;
    b.machine_count = 3;
    let arm = ports.stacked_arm_rate("scoop", options.tech_bonuses, Some(8), 4, parts.speed) * 0.90;
    // Each of two balanced groups needs slightly over three hands.
    b.item_outputs = ["glass", "wire", "ceramic", "blue"]
        .map(|key| (key.to_string(), arm * 1.6))
        .into();
    let check = |b: &BranchSpec, side| {
        let s = crate::layout::sorting::Sorter::new(b, &ports, &options).unwrap();
        let (s, n) = sorting::shorter(b, &s, &parts, side)?;
        Some((s.loads.len(), n))
    };
    assert_eq!(check(&b, true), Some((2, 4)));
    assert_eq!(check(&b, false), None);
    assert_eq!(b.machine_count, 3);
    // A 6-tile beacon pitch eliminates the saving.
    b.beacon
        .as_mut()
        .unwrap()
        .geometry
        .as_mut()
        .unwrap()
        .machine_pitch = 6;
    assert_eq!(check(&b, true), None);
    // With the original pitch the next column would only tie.
    b.beacon
        .as_mut()
        .unwrap()
        .geometry
        .as_mut()
        .unwrap()
        .machine_pitch = 3;
    b.machine_count = 2;
    for (_, load) in &mut b.item_outputs {
        *load = arm * 1.2;
    }
    assert_eq!(check(&b, true), None);
    // Overloading one material cannot be repaired by splitting its
    // peers among other arms, even if the total still fits the belt.
    b.machine_count = 3;
    b.item_outputs[0].1 = parts.speed * 0.51;
    assert_eq!(check(&b, true), None);
}

#[test]
fn mixed_ring_keeps_gross_duties_and_replenishes_only_net_use() {
    let (data, ports, options) = remelt();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: options.effective_belt_spec().items_per_sec,
    };
    let (steps, pairs) = sushi::project(&data.plan, &parts, true).unwrap();
    assert_eq!(pairs[&0], [(0, 1), (2, 3)]);
    assert_eq!(steps.len(), 1);
    assert_eq!(
        steps[0].item_inputs,
        [
            ("ceramic".into(), 1.5),
            ("glass".into(), 5.),
            ("wire".into(), 1.5)
        ]
    );
    assert!(steps[0].item_outputs.is_empty());
    let banks = banks::circulations(&data.plan, &steps, &parts).unwrap();
    let g = Graph::projected(&data, &parts, banks, sorting::Discharge::Compact, &pairs).unwrap();
    assert_eq!(g.cells.len(), 1);
    let cell = &g.cells[0];
    assert_eq!(cell.pins.len(), 3);
    assert_eq!(cell.a.plan.branches.len(), 3);
    assert_eq!(
        cell.a.plan.branches[0].item_inputs,
        data.plan.branches[0].item_inputs
    );
    let furnace = &cell.a.plan.branches[2];
    assert_eq!(furnace.furnace_modes.len(), 2);
    assert!((furnace.exact_machines - 0.32).abs() < 1e-7);
    assert_eq!(furnace.machine_count, 1);
    for flipped in [false, true] {
        let (a, links) = g
            .place(
                &data.plan,
                &[Pose {
                    x: 4,
                    y: 8,
                    flip: flipped,
                    mirror: flipped,
                }],
            )
            .unwrap();
        let ring = &a.report.mixed_loops[0];
        assert_eq!(ring.net_input(&a.plan, "glass"), Some(5.));
        assert_eq!(ring.net_input(&a.plan, "blue"), None);
        let mut bp = crate::Blueprint::new("test", None, vec![]);
        bp.entities = a.grid.entities.clone();
        bp.wires = links.wires;
        let mut tiles = std::collections::HashMap::new();
        let indices = bp
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| (e.entity_number, i))
            .collect::<std::collections::HashMap<_, _>>();
        for x in 0..cell.size.0 + 5 {
            for y in 0..cell.size.1 + 9 {
                if let Some(e) = a.grid.entity_at(x, y) {
                    tiles.insert((x, y), indices[&e.entity_number]);
                }
            }
        }
        let valid = |b: &crate::Blueprint, l: &LayoutReport| {
            crate::layout::mixed::verify(b, &a.plan, l, &options, Some(&ports), &indices, &tiles)
                .is_some()
        };
        assert!(valid(&bp, &a.report));
        let mut broken = bp.clone();
        broken.wires.remove(0);
        assert!(!valid(&broken, &a.report));
        let mut broken = bp.clone();
        broken.entities[indices[&ring.feeds[0].gate]].control_behavior = None;
        assert!(!valid(&broken, &a.report));
        let mut broken = bp.clone();
        broken.entities[indices[&ring.tiles[0]]].direction = broken.entities
            [indices[&ring.tiles[0]]]
            .direction
            .and_then(Direction::from_u8)
            .map(|d| d.opposite().as_u8());
        assert!(!valid(&broken, &a.report));
        let mut leak = bp.clone();
        leak.wires
            .push([ring.tiles[0], 1, ring.makers[0].product_belt, 1]);
        assert!(!valid(&leak, &a.report));
        let mut broken = a.report.clone();
        broken.mixed_loops[0].makers.swap(0, 1);
        assert!(!valid(&bp, &broken));
    }
}

#[test]
fn public_or_amplifying_products_cannot_vanish_inside_a_mixed_ring() {
    let (mut data, ports, options) = remelt();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: options.effective_belt_spec().items_per_sec,
    };
    let before = data.plan.clone();
    data.plan.target_outputs.push(("red".into(), 0.25));
    let (_, pairs) = sushi::project(&data.plan, &parts, true).unwrap();
    assert_eq!(pairs.keys().copied().collect::<Vec<_>>(), [2]);
    data.plan.branches[3].item_outputs[0].1 = 2.;
    assert!(sushi::project(&data.plan, &parts, true).is_none());
    data.plan = before;
    data.plan.branches[3].exact_machines = 0.84;
    let (_, pairs) = sushi::project(&data.plan, &parts, true).unwrap();
    assert_eq!(
        pairs.len(),
        2,
        "the switch time alone overloads a shared kiln"
    );
    data.plan.branches[1].recipe = "different".into();
    data.plan.branches[3].item_inputs[0].1 = 0.2;
    assert!(sushi::project(&data.plan, &parts, true).is_none());
}
