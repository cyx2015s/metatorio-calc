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
        face: North,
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
fn four_edges_transform_the_inward_and_outward_normal_with_the_socket() {
    let (g, _) = sample(3);
    let cell = &g.cells[0];
    for (face, x, y) in [(North, 2, -1), (South, 2, 10), (West, -1, 2), (East, 12, 2)] {
        for mirror in [false, true] {
            for flip in [false, true] {
                let pose = Pose {
                    x: 21,
                    y: 17,
                    mirror,
                    flip,
                };
                let (dx, dy) = face.delta();
                for out in [false, true] {
                    let e = pose.pin(
                        cell,
                        Pin {
                            face,
                            offset: 2,
                            out,
                            ..cell.pins[0]
                        },
                    );
                    assert_eq!(
                        e.p,
                        (
                            21 + if mirror { 11 - x } else { x },
                            17 + if flip { 9 - y } else { y }
                        )
                    );
                    assert_eq!(
                        e.dir.delta(),
                        (
                            if mirror == out { -dx } else { dx },
                            if flip == out { -dy } else { dy }
                        )
                    );
                }
            }
        }
    }
}

#[test]
fn distinct_bank_signals_share_logic_but_never_share_credit() {
    use crate::Blueprint;
    use crate::layout::quota::{self, BankQuota, Contacts, ForkPaths};
    let options = LayoutOptions {
        pace_recovery: true,
        ..Default::default()
    };
    let belt = options.effective_belt_spec();
    let mut ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
    ports.pulse_counter = true;
    ports.clock_lane_rates.insert(belt.belt_name.clone(), 15.);
    let mut a = empty_assembly(&FactoryPlan::default());
    let mut contacts = Contacts {
        share_counters: true,
        ..Default::default()
    };
    for (i, (x, item, amount)) in [(8, "wire", 0.6), (12, "wheel", 0.9), (16, "wire", 0.3)]
        .into_iter()
        .enumerate()
    {
        let mut row = branch(i, 3);
        row.item_outputs = vec![(item.into(), amount)];
        record(&mut a, &row, x - 4, 10, 15);
        contacts.outlets.insert(i, Some(x));
        a.grid.place_belt_spec(&belt, x, 10, North).unwrap();
    }
    quota::place_banks(
        &contacts,
        &mut a.grid,
        &mut a.report,
        &a.plan,
        &options,
        &ports,
        (26, 25),
    );
    let banks = &a.report.bank_quotas;
    assert_eq!(banks.len(), 3);
    assert_eq!(banks[0].counter.multiply, banks[1].counter.multiply);
    assert_ne!(banks[0].counter.multiply, banks[2].counter.multiply);
    let mut bp = Blueprint::new("shared", None, vec![]);
    bp.entities = a.grid.entities;
    BankQuota::wire_all(banks, &mut bp);
    assert_eq!(bp.wires.len(), 12);
    let ids = bp
        .entities
        .iter()
        .enumerate()
        .map(|(i, e)| (e.entity_number, i))
        .collect();
    let tiles = [(8, 10), (12, 10), (16, 10)]
        .into_iter()
        .enumerate()
        .map(|(i, p)| (p, i))
        .collect();
    let paths = ForkPaths::new(&bp.entities, |_| None);
    let valid = |bp: &Blueprint, plan: &FactoryPlan| {
        banks
            .iter()
            .all(|q| q.verify(bp, &ids, plan, &a.report, &options, &paths, &tiles, None))
    };
    assert!(valid(&bp, &a.plan));
    let mut changed = a.plan.clone();
    changed.branches[1].item_outputs[0].1 *= 0.5;
    assert!(!valid(&bp, &changed));
    let mut broken = bp.clone();
    broken.wires.remove(6);
    assert!(!valid(&broken, &a.plan));
    let mut crossed = bp.clone();
    crossed.wires.push([1, 2, 3, 2]);
    assert!(!valid(&crossed, &a.plan));
}

#[test]
fn an_inline_meter_follows_the_actual_feed_even_from_the_back() {
    use crate::layout::quota::{self, Contacts, Tap};
    let options = LayoutOptions {
        pace_recovery: true,
        ..Default::default()
    };
    let belt = options.effective_belt_spec();
    let mut ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
    ports.pulse_counter = true;
    ports.clock_lane_rates.insert(belt.belt_name.clone(), 15.);
    for (y, dir, priority) in [(7, South, "right"), (19, North, "left")] {
        let mut a = empty_assembly(&FactoryPlan::default());
        let mut b = branch(0, 3);
        b.is_direct_drop = true;
        record(&mut a, &b, 11, 10, 15);
        let split = a
            .grid
            .place_rect(
                &belt.splitter_name,
                8,
                y - i32::from(dir == South),
                1,
                2,
                Some(East),
                |_| {},
            )
            .unwrap();
        let gate = a.grid.place_belt_spec(&belt, 9, y, dir).unwrap();
        let mut contacts = Contacts::default();
        if dir == South {
            contacts.north.insert(0);
        }
        contacts.taps.push(Tap {
            branch: 0,
            item: "feed".into(),
            x: 9,
            y,
            splitter: split,
            detached: false,
        });
        quota::place_banks(
            &contacts,
            &mut a.grid,
            &mut a.report,
            &a.plan,
            &options,
            &ports,
            (25, 27),
        );
        assert_eq!(a.report.bank_quotas.len(), 1);
        assert_eq!(a.report.bank_quotas[0].counter.gates["feed"], gate);
        assert_eq!(
            a.grid.entities[split as usize - 1]
                .output_priority
                .as_deref(),
            Some(priority)
        );
    }
}

#[test]
fn facing_columns_need_opposite_lanes_and_each_signal_on_the_same_cut() {
    let (mut g, data) = sample(3);
    let options = LayoutOptions {
        belt_tier: crate::layout::BeltTier::Turbo,
        belt_stack_size: 1,
        inserter_name: "scoop".into(),
        ..Default::default()
    };
    let mut c = g.cells.remove(0);
    let b = &mut c.a.plan.branches[0];
    b.is_direct_drop = true;
    b.footprint = (5, 3);
    b.beacon = None;
    b.machine = "screen".into();
    let feed = c.pins[0];
    c.pins = vec![Pin { offset: 0, ..feed }];
    b.item_outputs.clear();
    g.nets.truncate(1);
    g.nets[0].imports = 4.;
    for k in 1..=4 {
        let item = format!("dust-{k}");
        g.nets.push(net(&item, vec![], vec![]));
        c.pins.push(Pin {
            out: true,
            net: k,
            offset: 7,
            ..feed
        });
        b.item_outputs.push((item, 1.));
    }
    g.nets.push(g.nets[4].clone());
    g.cells = vec![c; 4];
    g.reindex(&BTreeSet::new());
    let make = |g: &Graph, offset: f64| {
        let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
            "inserter":{"scoop":{"pickup_position":[0,-1],"insert_position":[0,1],
                "rotation_speed":0.04,"extension_speed":0.1,"energy_source":{"type":"electric"}}},
            "furnace":{"screen":{"vector_to_place_result":[-0.65,offset],
                "crafting_categories":["screening"],"energy_source":{"type":"electric"}}}
        }));
        let parts = Parts {
            ports: &ports,
            options: &options,
            speed: options.effective_belt_spec().items_per_sec,
        };
        bundle::group(
            g,
            &data.plan,
            &parts,
            4,
            bundle::Packing::Full,
            bundle::Access::Facing,
        )
    };
    // An eastward drop at x=5.5 offers no proof that the two
    // orientations load different sides.
    assert!(make(&g, -3.).is_err());
    let shared = make(&g, -2.88).unwrap();
    let [cell] = shared.cells.as_slice() else {
        panic!("one bank")
    };
    assert_eq!(cell.sources, vec![0; 4]);
    assert_eq!(cell.a.plan.branches.len(), 4);
    let inputs: Vec<_> = cell
        .pins
        .iter()
        .filter(|p| !p.out)
        .map(|p| (p.branch, p.rate, p.face))
        .collect();
    assert_eq!(inputs, (0..4).map(|i| (i, 1., South)).collect::<Vec<_>>());
    assert_eq!(
        cell.pins.iter().filter(|p| p.out && p.rate == 4.).count(),
        4
    );
    // Both columns still make dust-4 but owe it to separate lanes.
    for i in [0, 2] {
        g.cells[i].pins[4].net = 5;
    }
    g.reindex(&BTreeSet::new());
    assert!(make(&g, -2.88).is_err());
}

#[test]
fn rear_supply_keeps_each_flow_cut_and_leaves_filter_inputs_clear() {
    let (mut g, data) = sample(3);
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
    let options = LayoutOptions {
        belt_tier: crate::layout::BeltTier::Turbo,
        ..Default::default()
    };
    let spec = options.effective_belt_spec();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: spec.items_per_sec,
    };
    let mut c = g.cells.remove(0);
    c.size = (10, 6);
    let b = &mut c.a.plan.branches[0];
    b.is_direct_drop = true;
    b.beacon = None;
    let feed = c.pins[0];
    c.pins = vec![Pin { offset: 0, ..feed }];
    g.nets.truncate(1);
    g.nets[0].imports = 4.;
    b.item_outputs.clear();
    for i in 1..=5 {
        // The two cuts of the same item must never share a collector.
        let item = format!("product-{}", i.min(4));
        g.nets.push(net(&item, vec![], vec![]));
        if i <= 4 {
            c.pins.push(Pin {
                out: true,
                net: i,
                offset: 9,
                ..feed
            });
            b.item_outputs.push((item, 1.));
        }
    }
    run(&mut c.a.grid, &spec, (0, 0), 5, South).unwrap();
    run(&mut c.a.grid, &spec, (9, 0), 5, North).unwrap();
    g.cells = vec![c; 4];
    g.cells[1].pins[4].net = 5;
    g.cells[3].pins[4].net = 5;
    g.reindex(&BTreeSet::new());
    let build = |g: &Graph| {
        bundle::group(
            g,
            &data.plan,
            &parts,
            2,
            bundle::Packing::Full,
            bundle::Access::Rear,
        )
    };
    assert_eq!(bundle::long_run(&g, 2), Some(4));
    assert_eq!(bundle::long_run(&g, 4), None);
    let whole = bundle::group(
        &g,
        &data.plan,
        &parts,
        4,
        bundle::Packing::Full,
        bundle::Access::Rear,
    )
    .unwrap();
    let [combined] = whole.cells.as_slice() else {
        panic!("one collector")
    };
    let loads = combined
        .pins
        .iter()
        .filter(|p| p.out)
        .map(|p| (p.net, p.rate))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        loads,
        BTreeMap::from([(1, 4.), (2, 4.), (3, 4.), (4, 2.), (5, 2.)])
    );
    let mut overloaded = g.clone();
    for c in &mut overloaded.cells {
        c.pins[1].rate = parts.speed / 8. + 0.01;
    }
    assert!(
        bundle::group(
            &overloaded,
            &data.plan,
            &parts,
            4,
            bundle::Packing::Full,
            bundle::Access::Rear
        )
        .is_err()
    );
    assert!(build(&overloaded).is_ok());
    let rear = build(&g).unwrap();
    assert_eq!(rear.cells.len(), 2);
    for (cell, flank) in rear.cells.iter().zip([West, East]) {
        let mut rates = BTreeMap::new();
        for p in &cell.pins {
            if p.out {
                *rates.entry(p.net).or_insert(0.) += p.rate;
            } else {
                assert_eq!(p.face, South);
                let x = cell.origin.0 + p.offset;
                let mut y = cell.size.1 - 1;
                while let Some(e) = cell.a.grid.entity_at(x, y) {
                    assert_eq!(e.name, spec.belt_name);
                    assert_eq!(e.direction, Some(North.as_u8()));
                    y -= 1;
                }
                assert_eq!(y, cell.size.1 - 7);
            }
        }
        assert_eq!(
            rates,
            BTreeMap::from([(1, 2.), (2, 2.), (3, 2.), (4, 1.), (5, 1.)])
        );
        assert!(cell.pins.iter().any(|p| p.face == flank));
    }
    let reversed = bundle::group(
        &g,
        &data.plan,
        &parts,
        2,
        bundle::Packing::Full,
        bundle::Access::Opposite,
    )
    .unwrap();
    for ((cell, old), flank) in reversed.cells.iter().zip(&rear.cells).zip([East, West]) {
        assert!(cell.pins.iter().any(|p| p.face == flank));
        let rates = |c: &Cell| {
            c.pins
                .iter()
                .map(|p| (p.out, p.net, p.rate))
                .collect::<Vec<_>>()
        };
        assert_eq!(rates(cell), rates(old));
    }
    // A mixed import/production network must keep its front feed.
    g.nets[0].sources.push(1);
    assert_eq!(bundle::long_run(&g, 2), None);
    let front = build(&g).unwrap();
    assert!(
        front
            .cells
            .iter()
            .flat_map(|c| &c.pins)
            .all(|p| p.face == North)
    );
    g.nets[0].sources.clear();
    // The rear alternative cannot rewrite an inline controller.
    g.cells[0].a.grid.entities[0].control_behavior =
        Some(serde_json::json!({"read_contents":true}));
    assert!(build(&g).is_err());
    assert_eq!(g.cells[0].a.grid.entities[0].direction, Some(South.as_u8()));
}

#[test]
fn extra_depth_never_erases_a_lane_cut_even_on_the_same_import_belt() {
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
        "inserter":{"fast-inserter":{"filter_count":2,"pickup_position":[0,-1],"insert_position":[0,1],
            "energy_source":{"type":"electric"},"rotation_speed":0.04,"extension_speed":0.1}}
    }));
    let options = LayoutOptions::default();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 12.,
    };
    let mut b = branch(1, 4);
    b.index = 0;
    b.beacon
        .as_mut()
        .unwrap()
        .geometry
        .as_mut()
        .unwrap()
        .machine_pitch = 4;
    b.machine_count = 36;
    b.exact_machines = 35.8;
    b.item_inputs[0].1 = 9.;
    let mut plan = FactoryPlan {
        external_items: b.item_inputs.clone(),
        target_outputs: b.item_outputs.clone(),
        branches: vec![b],
        ..Default::default()
    };
    let make = |plan: &FactoryPlan, d: &mut banks::Depths| {
        banks::flexible(plan, &plan.branches, &parts, d).unwrap()
    };
    let mut d = banks::Depths::default();
    assert_eq!(make(&plan, &mut d).0.len(), 6);
    // Two intakes of 4.5/s draw from the same 12/s import. A
    // single intake would put 9/s onto its 6/s lane.
    assert_eq!(d.alternatives(), [72, 36]);
    for (limit, expected) in [(36, 4), (72, 2), (144, 2)] {
        let (rows, links) = make(&plan, &mut banks::Depths::fixed(limit));
        assert_eq!(rows.len(), expected);
        assert_eq!(links.index("part", 0).taps, expected);
        assert!(rows.iter().all(|r| r.branch.item_inputs[0].1 <= 6.));
        let work = rows.iter().map(|r| r.branch.exact_machines).sum::<f64>();
        assert!((work - 35.8).abs() < EPS);
        assert_eq!(
            rows.iter().map(|r| r.branch.machine_count).sum::<usize>(),
            36
        );
    }
    plan.branches[0].fluid_inputs.push(("brine".into(), 1.));
    let mut wet = banks::Depths::default();
    assert_eq!(make(&plan, &mut wet).0.len(), 6);
    assert!(wet.alternatives().is_empty());
}

#[test]
fn opposed_feeds_clear_the_leading_tower_on_both_sides() {
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
        "assembling-machine":{"press":{}},
        "inserter":{"fast-inserter":{"filter_count":2,"pickup_position":[0,-1],"insert_position":[0,1],
            "energy_source":{"type":"electric"},"rotation_speed":0.04,"extension_speed":0.1}}
    }));
    let options = LayoutOptions::default();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: options.effective_belt_spec().items_per_sec,
    };
    for (w, h, radius, offset) in [(3, 3, 3, 1), (2, 5, 4, 2), (4, 4, 5, 0)] {
        let mut b = branch(1, h);
        b.index = 0;
        let spec = b.beacon.as_mut().unwrap();
        let geo = spec.geometry.as_mut().unwrap();
        geo.dual_sided = true;
        geo.beacon_size = (w, h);
        geo.machine_pitch = h;
        geo.radius = radius;
        geo.offset = offset;
        geo.count = 2 * geo.tower_rows(3, 1).len();
        spec.count_per_machine = geo.count;
        let (_, mut data) = sample(h);
        data.plan.external_items = b.item_inputs.clone();
        data.plan.target_outputs = b.item_outputs.clone();
        data.plan.branches = vec![b];
        data.raw = data.plan.branches.clone();
        let banks = banks::split(&data.plan, &data.plan.branches, &parts, true).unwrap();
        let g = Graph::build(&data, &parts, banks, sorting::Discharge::Full).unwrap();
        let c = &g.cells[0];
        assert_eq!(c.pins.len(), 3);
        assert_eq!(c.origin.1, 0);
        let top =
            c.a.grid
                .entities
                .iter()
                .filter(|e| e.name == "field")
                .map(|e| crate::verify::top_left(e, (w, h)).1)
                .min()
                .unwrap();
        assert_eq!(top, 2);
        let (mut a, _) = g.place(&data.plan, &[Pose::default()]).unwrap();
        coverage::certify(&g, &mut a, &data).unwrap();

        // Two copies can use the same inner column. Both outer
        // columns and both feed pairs must remain after reflection.
        let mut pair = g.clone();
        pair.cells.push(c.clone());
        pair.reindex(&BTreeSet::new());
        let mut power = options.clone();
        power.set_pole(&crate::PoleSpec {
            name: "supply".into(),
            footprint: (1, 1),
            supply_radius: 24.,
            wire_reach: 48.,
        });
        let joined = sharing::sandwich(&pair, &power).unwrap();
        assert_eq!(pair.cells.len(), 2);
        assert_eq!(joined.cells.len(), 1);
        assert_eq!(joined.cells[0].size.0, 2 * c.size.0 - w);
        assert_eq!(joined.cells[0].pins.len(), 6);
        let (mut a, _) = joined.place(&data.plan, &[Pose::default()]).unwrap();
        assert_eq!(a.report.total_beacons, 3 * c.a.report.total_beacons / 2);
        assert_eq!(a.machines.len(), 4 + a.report.total_beacons);
        coverage::certify(&joined, &mut a, &data).unwrap();

        pair.cells.extend([c.clone(), c.clone()]);
        pair.reindex(&BTreeSet::new());
        let group = sharing::groups(&pair, &power).unwrap();
        assert_eq!(group.cells.len(), 1);
        assert_eq!(group.cells[0].size.0, 4 * c.size.0 - 3 * w);
        assert_eq!(group.cells[0].pins.len(), 12);
        let (mut a, _) = group.place(&data.plan, &[Pose::default()]).unwrap();
        assert_eq!(a.report.total_beacons, 5 * c.a.report.total_beacons / 2);
        assert_eq!(a.machines.len(), 8 + a.report.total_beacons);
        coverage::certify(&group, &mut a, &data).unwrap();
    }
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
    let mut different = g.clone();
    different.cells[1].a.grid.entities[0].quality = Some("rare".into());
    assert!(!sharing::share(&mut different, 10));
    let mut wired = g.clone();
    wired.cells[1].wires.push([2, 1, 3, 1]);
    assert!(!sharing::share(&mut wired, 10));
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
fn converters_can_share_the_longer_feed_but_not_merge_two_supply_cuts() {
    let (mut g, data) = sample(3);
    let options = LayoutOptions::default();
    let spec = options.effective_belt_spec();
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 4.,
    };
    let mut c = g.cells[0].clone();
    c.origin = (2, 0);
    c.size = (10, 10);
    c.wet = true;
    c.pins.truncate(1);
    c.pins[0].offset = 0;
    let b = &mut c.a.plan.branches[0];
    b.item_outputs.clear();
    b.fluid_outputs.push(("slurry".into(), 2.));
    c.a.report.total_beacons = 1;
    c.a.report.branch_layouts[0].beacon_count = 1;
    for (name, x, y) in [("press", 4, 0), ("press", 4, 3), ("field", 9, 0)] {
        let id = c.a.grid.place_rect(name, x, y, 3, 3, None, |_| {}).unwrap();
        c.a.machines.push((id, 3, 3));
    }
    g.cells = vec![c; 2];
    for (cell, height) in g.cells.iter_mut().zip([5, 6]) {
        for y in 0..height {
            belt(&mut cell.a.grid, &spec, 2, y, South).unwrap();
        }
        for y in [0, height - 1] {
            cell.a
                .grid
                .place_rect("hand", 3, y, 1, 1, Some(West), |_| {})
                .unwrap();
        }
    }
    g.nets.truncate(1);
    g.nets.push(g.nets[0].clone());
    g.nets[0].pair = Some(1);
    g.nets[1].pair = Some(0);
    g.reindex(&BTreeSet::new());
    let reject = |mut other: Graph| assert!(!sharing::inlets(&mut other, &parts));
    let mut different = g.clone();
    different.cells[1].pins[0].net = 1;
    reject(different);
    let mut busy = g.clone();
    busy.cells[1].pins[0].rate += 0.1;
    reject(busy);
    let mut sensor = g.clone();
    let grid = &mut sensor.cells[0].a.grid;
    let id = grid.entity_at(2, 3).unwrap().entity_number;
    grid.entities[id as usize - 1].control_behavior =
        Some(serde_json::json!({"circuit_read_hand_contents":true}));
    reject(sensor);
    let mut competing = g.clone();
    competing.cells.push(competing.cells[0].clone());
    competing.reindex(&BTreeSet::new());
    reject(competing);
    assert!(sharing::inlets(&mut g, &parts));
    assert_eq!(g.nets[0].sinks, [0]);
    let cell = &g.cells[0];
    assert_eq!(cell.sources, [0, 0]);
    assert_eq!(cell.size, (19, 10));
    assert_eq!((cell.pins[0].offset, cell.pins[0].rate), (9, 2.));
    let (a, _) = g.place(&data.plan, &[Pose::default()]).unwrap();
    assert_eq!(a.grid.entity_at(9, 5).unwrap().name, spec.belt_name);
    assert_eq!(
        a.grid.entity_at(8, 4).unwrap().direction,
        Some(East.as_u8())
    );
    assert_eq!(
        a.grid.entity_at(10, 5).unwrap().direction,
        Some(West.as_u8())
    );
    assert_eq!(a.report.total_beacons, 2);
    assert_eq!(a.report.branch_layouts[1].x_start, 5);
    assert_eq!(a.machines.len(), 6);
    assert_eq!(a.plan.branches.len(), 2);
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

fn four_face_parts() -> FluidPortRegistry {
    FluidPortRegistry::from_raw_dump(&serde_json::json!({
        "assembling-machine":{"press":{}},
        "inserter":{"fast-inserter":{"filter_count":2,"pickup_position":[0,-1],"insert_position":[0,1],
            "energy_source":{"type":"electric"},"rotation_speed":0.04,"extension_speed":0.1}}
    }))
}

#[test]
fn corner_pair_keeps_two_inlets_and_one_hand_across_reflections() {
    let ports = four_face_parts();
    let options = LayoutOptions::default();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 12.,
    };
    for (w, h) in [(3, 3), (2, 4), (4, 2), (4, 5)] {
        let cap = (2 * (w + h)) as usize;
        let mut b = branch(0, 2);
        b.machine_count = 1;
        b.exact_machines = 0.75;
        b.footprint = (w, h);
        b.item_inputs = (0..cap).map(|i| (format!("feed-{i}"), 0.05)).collect();
        let spec = b.beacon.as_mut().unwrap();
        spec.count_per_machine = 3;
        let geo = spec.geometry.as_mut().unwrap();
        geo.count = 3;
        geo.beacon_size = (2, 2);
        geo.radius = 1;
        let (_, mut data) = sample(3);
        data.plan.external_items = b.item_inputs.clone();
        data.plan.target_outputs = b.item_outputs.clone();
        data.plan.branches = vec![b.clone()];
        data.raw = data.plan.branches.clone();
        let make = |data: &Extracted| {
            let bank = banks::flexible(
                &data.plan,
                &data.plan.branches,
                &parts,
                &mut banks::Depths::default(),
            )?;
            Graph::build(data, &parts, bank, sorting::Discharge::Full)
        };
        let g = make(&data).unwrap();
        let c = &g.cells[0];
        assert_eq!(c.pins.len(), cap + 1);
        assert_eq!(
            c.a.grid
                .entities
                .iter()
                .filter(|e| e.name == "fast-inserter")
                .count(),
            cap
        );
        assert_eq!(c.a.report.total_beacons, 3);
        assert_eq!(c.pins.iter().filter(|p| p.out).count(), 1);
        for flip in [true, false] {
            for mirror in [true, false] {
                let pose = Pose {
                    x: 10,
                    y: 11,
                    flip,
                    mirror,
                };
                let (mut a, _) = g.place(&data.plan, &[pose]).unwrap();
                coverage::certify(&g, &mut a, &data).unwrap();
                let mut sites = BTreeSet::new();
                for pin in &c.pins {
                    let end = pose.pin(c, *pin);
                    assert!(sites.insert(end.p));
                    let (x, y) = end.p;
                    let (dx, dy) = end.dir.delta();
                    let sign = if pin.out { -1 } else { 1 };
                    let e = a.grid.entity_at(x + sign * dx, y + sign * dy).unwrap();
                    assert_eq!(e.name, options.effective_belt_spec().belt_name);
                    assert_eq!(e.direction.unwrap_or(0), end.dir.as_u8());
                }
            }
        }
        // No exposure curve means no authority to drop a tower.
        data.plan.branches[0]
            .beacon
            .as_mut()
            .unwrap()
            .count_per_machine = 4;
        assert!(make(&data).is_err());
        b.item_inputs.push(("extra".into(), 0.01));
        assert!(radial::count(&b, &parts, 1., 1).is_err());
    }
}

#[test]
fn inset_strip_tests_the_phase_and_keeps_both_discharge_mouths() {
    let ports = four_face_parts();
    let options = LayoutOptions::default();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 12.,
    };
    let mut b = branch(0, 2);
    b.machine_count = 6;
    b.exact_machines = 5.9;
    let spec = b.beacon.as_mut().unwrap();
    spec.count_per_machine = 1;
    let geo = spec.geometry.as_mut().unwrap();
    geo.count = 1;
    geo.beacon_size = (2, 2);
    geo.beacon_pitch = 9;
    geo.radius = 2;
    let (_, mut data) = sample(3);
    data.plan.external_items = b.item_inputs.clone();
    data.plan.target_outputs = b.item_outputs.clone();
    data.plan.branches = vec![b.clone()];
    data.raw = data.plan.branches.clone();
    let bank = banks::flexible(
        &data.plan,
        &data.plan.branches,
        &parts,
        &mut banks::Depths::default(),
    )
    .unwrap();
    assert_eq!(bank.0.len(), 6);
    let joined = radial::linked(&bank, &parts).unwrap();
    assert_eq!(joined.0.len(), 1);
    let g = Graph::build(&data, &parts, joined, sorting::Discharge::Full).unwrap();
    let c = &g.cells[0];
    assert_eq!(c.a.report.total_beacons, 2);
    assert_eq!(c.pins.len(), 2);
    let (mut a, _) = g.place(&data.plan, &[Pose::default()]).unwrap();
    coverage::certify(&g, &mut a, &data).unwrap();
    let spec = options.effective_belt_spec();
    assert_eq!(
        a.grid
            .entities
            .iter()
            .filter(|e| e.name == spec.underground_name)
            .count(),
        4
    );
    let geo = b.beacon.as_mut().unwrap().geometry.as_mut().unwrap();
    geo.beacon_size.1 = spec.max_underground_gap + 1;
    assert!(towers::inset::choose(&b, &parts).is_none());
}

#[test]
fn screen_inventory_by_the_last_pickup_rate_and_actual_lifetime() {
    assert!(within_pickup_budget(27, 1. / 3., 10, 1800 * 60));
    assert!(!within_pickup_budget(32, 0.5, 12, 600 * 60));
    assert!(within_pickup_budget(12, 0.5, 12, 600 * 60));
    assert!(!within_pickup_budget(12, 0.5, 12, 300 * 60));
    assert!(!within_pickup_budget(1, 0., 1, 600 * 60));
    assert!(!within_pickup_budget(1, f64::NAN, 1, 600 * 60));
}

#[test]
fn facing_banks_share_one_raw_cut_and_keep_their_own_exports() {
    let (mut g, data) = sample(3);
    let options = LayoutOptions::default();
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 2.,
    };
    let spec = options.effective_belt_spec();
    g.cells[1].pins.remove(0);
    g.cells[1].a.plan.branches[0].item_inputs.remove(0);
    g.nets[1].exports = Some(1.);
    for (i, c) in g.cells.iter_mut().enumerate() {
        let len = 5 + i as i32;
        c.a.plan.branches[0].beacon = None;
        c.size = (9 + i as i32, 6);
        c.pins[0].offset = 0;
        c.pins[1].offset = c.size.0 - 1;
        for y in 0..len {
            belt(&mut c.a.grid, &spec, 0, y, South).unwrap();
        }
        belt(&mut c.a.grid, &spec, c.size.0 - 1, 0, North).unwrap();
        for y in [0, 3] {
            let id =
                c.a.grid
                    .place_rect("press", 4, y, 3, 3, None, |_| {})
                    .unwrap();
            c.a.machines.push((id, 3, 3));
        }
    }
    // Inlet need not be stored before the outlets.
    g.cells[1].pins.reverse();
    g.reindex(&BTreeSet::new());
    let reject = |other: &Graph| assert!(sharing::facing_inputs(other, &parts).is_none());
    let mut split = g.clone();
    split.nets.push(split.nets[0].clone());
    split.cells[0].pins[0].net = 3;
    split.reindex(&BTreeSet::new());
    reject(&split);
    let mut paired = g.clone();
    paired.nets[0].pair = Some(1);
    reject(&paired);
    let mut busy = g.clone();
    busy.cells[0].pins[0].rate += 0.01;
    reject(&busy);
    let mut metered = g.clone();
    metered.cells[0].a.grid.entities[1].control_behavior = Some(serde_json::json!({}));
    reject(&metered);
    let mut wired = g.clone();
    wired.cells[0].wires.push([1, 1, 2, 1]);
    reject(&wired);
    let mut local = g.clone();
    local.nets[0].sources.push(0);
    reject(&local);
    let mut priority = g.clone();
    priority.nets[0].first_pick = Some(1.);
    reject(&priority);
    let joined = sharing::facing_inputs(&g, &parts).unwrap();
    assert_eq!(g.cells.len(), 2);
    assert_eq!(joined.cells.len(), 1);
    let c = &joined.cells[0];
    assert_eq!(c.size, (18, 6));
    assert_eq!(c.sources, [1, 0]);
    assert_eq!(joined.nets[0].sinks, [0]);
    assert_eq!(joined.nets[1].sources, [0]);
    assert_eq!(joined.nets[2].sources, [0]);
    assert_eq!(c.pins.len(), 3);
    let inlet = c.pins.iter().find(|p| !p.out).unwrap();
    assert_eq!((inlet.net, inlet.offset, inlet.rate), (0, 8, 2.));
    for mirror in [true, false] {
        let pose = Pose {
            mirror,
            flip: true,
            ..Default::default()
        };
        let (a, links) = joined.place(&data.plan, &[pose]).unwrap();
        assert_eq!(a.machines.len(), 4);
        assert_eq!(
            links.contacts.outlets[&0],
            Some(if mirror { 0 } else { 17 })
        );
        assert_eq!(
            links.contacts.outlets[&1],
            Some(if mirror { 17 } else { 0 })
        );
        for y in 0..6 {
            let e = a.grid.entity_at(if mirror { 9 } else { 8 }, y).unwrap();
            assert_eq!(e.name, spec.belt_name);
            assert_eq!(e.direction, Some(North.as_u8()));
        }
    }
}

#[test]
fn opposing_discharges_share_the_longer_collector_without_a_single_bank_quota() {
    let (mut g, data) = sample(3);
    let options = LayoutOptions::default();
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: 4.,
    };
    let spec = options.effective_belt_spec();
    g.cells[1].pins.remove(1);
    g.cells[1].a.plan.branches[0].item_inputs.remove(1);
    g.nets[0].imports = 1.;
    g.nets[1].imports = 1.;
    g.nets[2].exports = Some(2.);
    for (i, c) in g.cells.iter_mut().enumerate() {
        let b = &mut c.a.plan.branches[0];
        b.beacon = None;
        b.item_outputs = vec![("product".into(), 1.)];
        c.size = (9 + i as i32, 6);
        c.pins[0].offset = 0;
        c.pins[1].offset = c.size.0 - 1;
        c.pins[1].net = 2;
        belt(&mut c.a.grid, &spec, 0, 0, South).unwrap();
        for y in 0..5 + i as i32 {
            belt(&mut c.a.grid, &spec, c.size.0 - 1, y, North).unwrap();
        }
        let id =
            c.a.grid
                .place_rect("press", 4, 0, 3, 3, None, |_| {})
                .unwrap();
        c.a.machines.push((id, 3, 3));
    }
    g.cells[1].pins.reverse();
    g.reindex(&BTreeSet::new());
    let reject = |g: &Graph| assert!(sharing::facing_outputs(g, &parts).is_none());
    let mut short = g.clone();
    short.cells[0].a.grid.entities[2].direction = Some(South.as_u8());
    reject(&short);
    let mut metered = g.clone();
    metered.cells[1].a.grid.entities[3].control_behavior = Some(serde_json::json!({}));
    reject(&metered);
    let mut split = g.clone();
    split.nets.push(split.nets[2].clone());
    split.cells[0].pins[1].net = 3;
    split.reindex(&BTreeSet::new());
    reject(&split);
    let mut mixed = g.clone();
    mixed.nets[2].imports = 0.01;
    reject(&mixed);
    let mut overload = g.clone();
    overload.cells[0].pins[1].rate += 0.1;
    reject(&overload);
    let joined = sharing::facing_outputs(&g, &parts).unwrap();
    assert_eq!(joined.nets[2].sources, [0]);
    let c = &joined.cells[0];
    assert_eq!(c.sources, [1, 0]);
    assert_eq!(c.size, (18, 6));
    assert_eq!(c.pins.len(), 3);
    let pin = c.pins.iter().find(|p| p.out).unwrap();
    assert_eq!((pin.net, pin.offset, pin.rate), (2, 9, 2.));
    for mirror in [false, true] {
        let pose = Pose {
            mirror,
            flip: true,
            ..Default::default()
        };
        let (a, links) = joined.place(&data.plan, &[pose]).unwrap();
        assert_eq!(a.machines.len(), 2);
        assert_eq!(links.contacts.outlets[&0], None);
        assert_eq!(links.contacts.outlets[&1], None);
        for y in 0..6 {
            let e = a.grid.entity_at(if mirror { 8 } else { 9 }, y).unwrap();
            assert_eq!(e.name, spec.belt_name);
            assert_eq!(e.direction, Some(South.as_u8()));
        }
    }
}

#[test]
fn parallel_links_require_a_complete_matching_of_rate_and_machine_count() {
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
    let (mut g, mut data) = sample(3);
    g.cells[1].pins.remove(1);
    for (i, c) in g.cells.iter_mut().enumerate() {
        let b = &mut c.a.plan.branches[0];
        b.item_inputs.truncate(1);
        b.beacon = None;
        b.footprint = (if i == 0 { 4 } else { 2 }, 2);
        data.plan.branches[i] = b.clone();
    }
    g.cells.extend_from_within(..);
    g.nets[2].exports = Some(2.);
    g.reindex(&BTreeSet::new());
    let reject = |other: &Graph| assert!(direct::serial(other, &data, &parts).is_none());
    let mut partial = g.clone();
    partial.cells[3].a.plan.branches[0].item_inputs[0].1 = 1.01;
    reject(&partial);
    let mut counts = g.clone();
    counts.cells[1].a.plan.branches[0].machine_count = 3;
    reject(&counts);
    let mut spill = g.clone();
    spill.nets[1].exports = Some(0.);
    reject(&spill);
    let mut extra = g.clone();
    extra.nets[1].imports = 0.1;
    reject(&extra);
    let mut blocked = g.clone();
    blocked.cells[0].a.plan.branches[0].item_outputs[0].1 = 1000.;
    blocked.cells[1].a.plan.branches[0].item_inputs[0].1 = 1000.;
    blocked.cells[0].pins[1].rate = 1000.;
    blocked.cells[1].pins[0].rate = 1000.;
    reject(&blocked);
    let mut partial_pin = g.clone();
    partial_pin.cells[2].pins[1].rate *= 0.5;
    reject(&partial_pin);
    // An incompatible first sink must not hide a later exact partner.
    g.cells[2].a.plan.branches[0].item_outputs[0].1 = 0.7;
    g.cells[1].a.plan.branches[0].item_inputs[0].1 = 0.7;
    g.cells[2].pins[1].rate = 0.7;
    g.cells[1].pins[0].rate = 0.7;
    let joined = direct::serial(&g, &data, &parts).unwrap();
    assert_eq!(g.cells.len(), 4);
    assert_eq!(joined.cells.len(), 2);
    assert_eq!(joined.nets.len(), 2);
    assert_eq!(joined.nets[0].sinks, [0, 1]);
    assert_eq!(joined.nets[1].sources, [0, 1]);
    for c in &joined.cells {
        assert_eq!(c.size, (11, 4));
        assert_eq!(c.a.machines.len(), 4);
        assert_eq!(c.pins.len(), 2);
        assert_eq!((c.pins[0].offset, c.pins[1].offset), (0, 10));
        for y in [0, 2] {
            let hand = c.a.grid.entity_at(6, y).unwrap();
            assert_eq!(hand.name, "fast-inserter");
            assert_eq!(hand.direction, Some(West.as_u8()));
        }
    }
}

#[test]
fn joining_partial_columns_keeps_the_unmatched_sites_and_rejects_conflicts() {
    let (mut g, data) = sample(3);
    for (i, c) in g.cells.iter_mut().enumerate() {
        c.a.plan.branches[0]
            .beacon
            .as_mut()
            .unwrap()
            .geometry
            .as_mut()
            .unwrap()
            .dual_sided = true;
        for y in [0, 3 + 3 * i as i32] {
            let id =
                c.a.grid
                    .place_rect("field", 9, y, 3, 3, None, |_| {})
                    .unwrap();
            c.a.machines.push((id, 3, 3));
        }
        c.a.report.total_beacons = 2;
        c.a.report.branch_layouts[0].beacon_count = 2;
    }
    let options = LayoutOptions::default();
    assert!(sharing::sandwich(&g, &options).is_none());
    let joined = sharing::overlap(&g, &options).unwrap();
    let (a, _) = joined.place(&data.plan, &[Pose::default()]).unwrap();
    assert_eq!(a.machines.len(), 3);
    assert_eq!(a.report.total_beacons, 3);
    for y in [0, 3, 6] {
        assert_eq!(a.grid.entity_at(9, y).unwrap().name, "field");
    }
    // The common row cannot be credited twice for different qualities.
    g.cells[0].a.grid.entities[0].quality = Some("rare".into());
    assert!(sharing::overlap(&g, &options).is_none());
}

#[test]
fn a_shared_rear_keeps_the_opposite_outlet_and_the_return_row_ids() {
    let (mut g, data) = sample(3);
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({}));
    let options = LayoutOptions::default();
    let parts = Parts {
        ports: &ports,
        options: &options,
        speed: options.effective_belt_spec().items_per_sec,
    };
    let c = &mut g.cells[0];
    let a = &mut c.a;
    for (name, x, y) in [("field", 3, 7), ("press", 4, 0), ("press", 4, 3)] {
        let id = a.grid.place_rect(name, x, y, 3, 3, None, |_| {}).unwrap();
        a.machines.push((id, 3, 3));
    }
    a.report.branch_layouts[0].beacon_count = 1;
    a.report.total_beacons = 1;
    g.cells[1] = g.cells[0].clone();
    g.reindex(&BTreeSet::new());
    let joined = sharing::back_to_back(&g, &parts).unwrap();
    assert_eq!(joined.cells.len(), 1);
    let block = &joined.cells[0];
    assert_eq!(block.size, (12, 17));
    assert_eq!(block.sources, [0, 0]);
    assert_eq!(block.pins.iter().filter(|p| p.face == South).count(), 2);
    for flip in [false, true] {
        let pose = Pose {
            x: 3,
            y: 2,
            mirror: true,
            flip,
        };
        let (a, links) = joined.place(&data.plan, &[pose]).unwrap();
        assert_eq!(a.report.total_beacons, 1);
        assert_eq!(a.machines.len(), 5);
        let back = usize::from(!flip);
        assert_eq!(links.contacts.north, BTreeSet::from([back]));
        assert_eq!(links.contacts.outlets[&back], Some(8));
        assert_eq!(a.report.branch_layouts[back].machine_rows, Some((13, 18)));
        assert_eq!(a.grid.entity_at(8, 16).unwrap().name, "press");
    }
    let mut obstruction = g.clone();
    obstruction.cells[1]
        .a
        .grid
        .place_rect("crate", 8, 8, 1, 1, None, |_| {})
        .unwrap();
    obstruction.cells[0]
        .a
        .grid
        .place_rect("crate", 8, 8, 1, 1, None, |_| {})
        .unwrap();
    assert!(sharing::back_to_back(&obstruction, &parts).is_none());
    g.cells[1].a.grid.entities[0].quality = Some("rare".into());
    assert!(sharing::back_to_back(&g, &parts).is_none());
}
