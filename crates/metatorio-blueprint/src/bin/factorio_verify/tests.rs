use super::*;

#[cfg(feature = "highs")]
#[test]
fn solved_layout_uses_the_selected_table_access_and_surface() {
    use serde_json::json;
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1}},
        "planet":{"ice":{"entities_require_heating":true,"solar_power_in_space":250,
            "surface_properties":{"solar-power":25}}},
        "surface":{"orbit":{}}
    }))
    .unwrap();
    for surface in [None, Some("orbit")] {
        // Keep both an unrelated project and an unrelated factory first.
        let doc = serde_json::from_value(json!({"projects":[
            {"id":1,"factories":[{"id":2}]},
            {"id":8,"context_id":"survey","settings":{"all_accessible":true},
             "factories":[{"id":9},{"id":12,"strict_source":true,
                "settings":{"planet":"ice","surface":surface},
                "overrides":[{"field":"all_accessible","value":false},
                    {"field":"quality_limit","value":"normal"},
                    {"field":"ignore_productivity","value":true}],
                "external_inputs":[{"id":13,"flow":"Electricity","penalty":7.}],
                "targets":[{"id":14,"flow":"Electricity","amount":2.}]
            }]}
        ]}))
        .unwrap();
        let mut rt = Runtime::from_document(doc).unwrap();
        rt.install_context("survey".into(), store.clone()).unwrap();
        rt.install_context("other".into(), PrototypeStore::default())
            .unwrap();
        rt.set_active_context(Some("other".into()));
        let solved = SolvedFactory::run(&mut rt, ProjectId(8), FactoryId(12), false).unwrap();
        let metatorio_runtime::SolveStatus::Solved { cost, .. } = &solved.result.status else {
            panic!("{:?}", solved.result.status);
        };
        assert!((*cost - 14.).abs() < 1e-8);
        let snapshot = &solved.snapshot;
        assert_eq!(snapshot.frame().id, FactoryId(12));
        assert!(snapshot.has_cached_accessibility());
        assert_eq!(snapshot.project, ProjectId(8));
        assert_eq!(snapshot.resolved_context_id, "survey");
        assert!(snapshot.selected.settings.ignore_productivity);
        assert_eq!(solved.game.qualities, ["normal", "rare"]);
        assert_eq!(solved.game.max_quality, 0);
        assert_eq!(solved.game.entities_require_heating, surface.is_none());
        assert_eq!(solved.game.solar_continuous_daylight, surface.is_some());
        assert_eq!(
            solved.game.solar_power_multiplier,
            if surface.is_some() { 2.5 } else { 0.25 }
        );
    }
}

// Exercise the same auto-planner, prototype dump and options as the
// headless suite. No Factorio install is needed for these regressions.
#[cfg(feature = "highs")]
fn generate_case(prefix: &str) -> metatorio_blueprint::GeneratedBlueprint {
    generate_scaled(prefix, 1.)
}

#[cfg(feature = "highs")]
fn generate_scaled(prefix: &str, scale: f64) -> metatorio_blueprint::GeneratedBlueprint {
    generate_configured(prefix, scale, |_| {})
}

#[cfg(feature = "highs")]
fn data() -> &'static (PrototypeStore, FluidPortRegistry) {
    use std::sync::OnceLock;
    static DATA: OnceLock<(PrototypeStore, FluidPortRegistry)> = OnceLock::new();
    DATA.get_or_init(load_store_and_ports)
}

#[cfg(feature = "highs")]
#[test]
fn shared_coal_includes_each_burner_and_the_recipe_on_one_inlet() {
    for (slug, inferred) in [("x14_", true), ("x15_", false)] {
        let bp = generate_case(slug);
        assert_eq!(!bp.plan.inferred_fuels.is_empty(), inferred);
        let mut fuel = 0.;
        let mut ingredients = 0.;
        for b in &bp.plan.branches {
            let coal = b.item_inputs.iter().find(|p| p.0 == "coal").unwrap().1;
            if b.machine == "stone-furnace" {
                assert!((coal - b.exact_machines * 90_000. / 4_000_000.).abs() < 1e-9);
                fuel += coal;
            } else {
                ingredients += coal;
            }
        }
        assert!((fuel - 0.18).abs() < 1e-9);
        assert!((ingredients - 2.5).abs() < 1e-9);
        let intake: Vec<_> = bp
            .layout_report
            .item_ports
            .iter()
            .filter(|p| !p.output && p.resource == "coal")
            .collect();
        assert_eq!(intake.len(), 1);
        assert!((intake[0].rate - fuel - ingredients).abs() < 1e-9);
    }
}

#[cfg(feature = "highs")]
#[test]
fn site_places_mixed_intakes_at_each_selected_edge_before_sandbox_equipment() {
    use metatorio_blueprint::{InputSide, schema::Direction::*};
    let (store, ports) = data();
    let catalog = LogisticsCatalog::from_store(store, ports, None);
    let base = catalog
        .roboports
        .iter()
        .find(|r| r.name == "roboport")
        .unwrap();
    assert_eq!(base.footprint, (4, 4));
    assert_eq!(
        (base.construction_radius, base.connection_distance),
        (55., 25.)
    );
    for side in [
        InputSide::Same,
        InputSide::West,
        InputSide::East,
        InputSide::North,
        InputSide::South,
    ] {
        let (mut bp, opts) = demand_configured("fluids", "fv09_acid_and_cells", 440, |o| {
            o.roboport = Some(base.clone());
            o.input_side = side;
            o.include_port_labels = true;
            o.include_sandbox_io = true;
        });
        assert!(bp.production.entities < bp.blueprint.entities.len());
        assert_eq!(bp.layout_report.total_roboports, 1);
        let (l, t, r, b) = bp.production.bounds;
        let layout = &bp.layout_report;
        let d = layout.item_ports.iter().find(|p| !p.output).unwrap().side;
        assert!(side.directions().contains(&d));
        assert!(layout.fluid_ports.iter().any(|p| !p.output));
        for p in layout
            .item_ports
            .iter()
            .chain(&layout.fluid_ports)
            .filter(|p| !p.output)
        {
            assert_eq!(p.side, d);
            assert!(match d {
                North => p.y == t,
                East => p.x == r,
                South => p.y == b,
                West => p.x == l,
            });
        }
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, layout, &opts).is_minimal());
        let mut broken = layout.clone();
        broken
            .fluid_ports
            .iter_mut()
            .find(|p| !p.output)
            .unwrap()
            .side = d.opposite();
        let check = |art: &metatorio_blueprint::Blueprint,
                     l: &metatorio_blueprint::LayoutReport| {
            metatorio_blueprint::verify_generated(art, &opts, &bp.plan, l, store, ports)
        };
        assert!(!check(&bp.blueprint, &broken).site_errors.is_empty());
        bp.blueprint.entities.retain(|e| e.name != base.name);
        assert!(!check(&bp.blueprint, layout).site_errors.is_empty());
    }
}

#[cfg(feature = "highs")]
#[test]
fn site_uses_modded_footprints_and_rejects_disconnected_or_forged_stations() {
    use metatorio_blueprint::verify_generated;
    let store = &data().0;
    let mut dump = environment::read_json(Path::new(DEFAULT_DUMP)).unwrap();
    let station = &mut dump["roboport"]["roboport"];
    station["collision_box"] = serde_json::json!([[-1.3, -0.9], [1.3, 0.9]]);
    station["construction_radius"] = serde_json::json!(13.5);
    station["logistics_radius"] = serde_json::json!(5);
    station["logistics_connection_distance"] = serde_json::json!(10);
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let r = LogisticsCatalog::from_store(store, &ports, None)
        .roboports
        .remove(0);
    assert_eq!(r.footprint, (3, 2));
    assert_eq!(r.connection_distance, 10.);
    let (bp, mut opts) = demand_using(
        "ore-early",
        "oe02_smelt",
        0,
        |o| {
            o.roboport = Some(r.clone());
            o.include_port_labels = true;
        },
        &ports,
    );
    assert!(bp.layout_report.total_roboports >= 2);
    assert!(
        bp.production_entities(&opts)
            .filter(|(e, _)| e.name == r.name)
            .all(|(_, (_, _, w, h))| (w, h) == (3, 2))
    );
    let mut altered = bp.blueprint.clone();
    altered
        .entities
        .iter_mut()
        .find(|e| e.name == r.name)
        .unwrap()
        .position
        .x += 200.;
    let v = verify_generated(&altered, &opts, &bp.plan, &bp.layout_report, store, &ports);
    assert!(!v.passed && !v.unpowered_entities.is_empty() && !v.site_errors.is_empty());
    opts.roboport.as_mut().unwrap().construction_radius = 800.;
    let v = verify_generated(
        &bp.blueprint,
        &opts,
        &bp.plan,
        &bp.layout_report,
        store,
        &ports,
    );
    assert!(!v.passed && !v.site_errors.is_empty());
}

#[cfg(feature = "highs")]
#[test]
fn belt_outputs_and_all_intakes_choose_edges_independently() {
    use metatorio_blueprint::{InputSide::*, schema::Direction};
    let (store, ports) = data();
    for (input, output) in [
        (West, East),
        (North, North),
        (South, West),
        (Same, Same),
        (Any, South),
    ] {
        let (bp, opts) = demand_configured("delivery", "shop", 440, |o| {
            o.input_side = input;
            o.output_side = output;
            o.include_port_labels = true;
        });
        let l = &bp.layout_report;
        assert_eq!(l.item_ports.len(), 7);
        assert_eq!(l.total_machines, 11);
        assert_eq!(l.output_chests.len(), 0);
        let (x0, y0, x1, y1) = bp.production.bounds;
        for (outbound, side) in [(true, output), (false, input)] {
            if side == Any {
                continue;
            }
            let mut ports = l
                .item_ports
                .iter()
                .filter(|p| p.output == outbound)
                .peekable();
            let d = ports.peek().unwrap().side;
            assert!(side.directions().contains(&d));
            assert!(ports.all(|p| p.side == d
                && match d {
                    Direction::North => p.y == y0,
                    Direction::South => p.y == y1,
                    Direction::West => p.x == x0,
                    Direction::East => p.x == x1,
                }));
        }
        let mut wrong = l.clone();
        let p = wrong.item_ports.iter_mut().find(|p| p.output).unwrap();
        p.side = p.side.opposite();
        let bad = metatorio_blueprint::verify_generated(
            &bp.blueprint,
            &opts,
            &bp.plan,
            &wrong,
            store,
            ports,
        );
        assert!(!bad.site_errors.is_empty());
    }
}

#[cfg(feature = "highs")]
fn delivery_hand<'a>(
    bp: &'a metatorio_blueprint::GeneratedBlueprint,
    opts: &LayoutOptions,
    d: &metatorio_blueprint::OutputChest,
) -> (&'a metatorio_blueprint::schema::BlueprintEntity, f64, f64) {
    use metatorio_blueprint::schema::Direction;
    let entities = &bp.blueprint.entities;
    let bin = entities
        .iter()
        .find(|e| e.entity_number == d.entity)
        .unwrap();
    let mut unloaders = entities.iter().filter(|e| {
        let reach = if e.name == opts.inserter_name {
            1
        } else if e.name == opts.long_inserter_name {
            2
        } else {
            return false;
        };
        let (x, y) = Direction::from_u8(e.direction.unwrap_or_default())
            .unwrap()
            .delta();
        bin.position.x == e.position.x - f64::from(x * reach)
            && bin.position.y == e.position.y - f64::from(y * reach)
    });
    let arm = unloaders.next().expect("missing delivery hand");
    assert!(unloaders.next().is_none());
    (
        arm,
        2. * arm.position.x - bin.position.x,
        2. * arm.position.y - bin.position.y,
    )
}

#[cfg(feature = "highs")]
#[test]
fn shop_chests_consume_only_their_own_metered_outputs() {
    use metatorio_blueprint::{InputSide, schema::Direction, verify_generated};
    let (store, ports) = data();
    let catalog = LogisticsCatalog::from_store(store, ports, None);
    let mut wanted: std::collections::BTreeSet<String> =
        ["underground-belt", "fast-inserter", "splitter"]
            .into_iter()
            .map(str::to_string)
            .collect();
    for all in [false, true] {
        if all {
            wanted.extend([
                "transport-belt".to_string(),
                "long-handed-inserter".to_string(),
            ]);
        }
        let (bp, options) = demand_configured("delivery", "shop", 440, |o| {
            o.input_side = InputSide::West;
            o.output_side = InputSide::East;
            o.boxed_outputs = wanted.clone();
            o.roboport = catalog
                .roboports
                .iter()
                .find(|r| r.name == "roboport")
                .cloned();
            o.include_port_labels = true;
            o.include_sandbox_io = !all;
        });
        let l = &bp.layout_report;
        assert_eq!(l.total_roboports, 1);
        assert_eq!(l.total_machines, 11);
        let budget = metatorio_blueprint::boundary::measure(&bp.plan, l, &options);
        assert!(budget.is_minimal());
        assert_eq!(budget.actual_belts, 7 - wanted.len());
        assert_eq!(l.output_chests.len(), wanted.len());
        assert!(l.item_ports.iter().all(|p| if p.output {
            p.side == Direction::East && !wanted.contains(&p.resource)
        } else {
            p.side == Direction::West
        }));
        let physical = |id| {
            bp.blueprint
                .entities
                .iter()
                .find(|e| e.entity_number == id)
                .unwrap()
        };
        let q = l.export_quota.as_ref().unwrap();
        for d in &l.output_chests {
            assert!(wanted.contains(&d.resource));
            let bin = physical(d.entity);
            assert_eq!(bin.name, ports.output_container().unwrap());
            let gate = physical(q.gates[&d.resource]);
            let (hand, x, y) = delivery_hand(&bp, &options, d);
            if gate.entity_number == hand.entity_number {
                // Direct delivery counts only this arm. The same assembler
                // may have a second hand feeding another recipe.
                let mut unmetered = bp.blueprint.clone();
                unmetered
                    .entities
                    .iter_mut()
                    .find(|e| e.entity_number == gate.entity_number)
                    .unwrap()
                    .control_behavior = None;
                assert!(!verify_generated(&unmetered, &options, &bp.plan, l, store, ports).passed);
            } else {
                // A stopped belt still allows pickup. For a belt-fed
                // sink the last pickup must be downstream of the gate.
                assert_ne!((gate.position.x, gate.position.y), (x, y));
            }
            let mut broken = bp.blueprint.clone();
            let arm = broken
                .entities
                .iter_mut()
                .find(|e| e.entity_number == hand.entity_number)
                .unwrap();
            arm.direction = Some((arm.direction.unwrap_or_default() + 8) % 16);
            assert!(!verify_generated(&broken, &options, &bp.plan, l, store, ports).passed);
            let arm = broken
                .entities
                .iter_mut()
                .find(|e| e.entity_number == hand.entity_number)
                .unwrap();
            arm.direction = hand.direction;
            arm.use_filters = Some(true);
            assert!(!verify_generated(&broken, &options, &bp.plan, l, store, ports).passed);
        }
        let mut wrong = l.clone();
        wrong.output_chests[0].rate *= 0.5;
        assert!(!metatorio_blueprint::boundary::measure(&bp.plan, &wrong, &options).complete);
        assert!(!verify_generated(&bp.blueprint, &options, &bp.plan, &wrong, store, ports).passed);
        let mut missing = bp.blueprint.clone();
        missing
            .entities
            .retain(|e| e.entity_number != l.output_chests[0].entity);
        assert!(!verify_generated(&missing, &options, &bp.plan, l, store, ports).passed);
    }
}

#[cfg(feature = "highs")]
#[test]
fn boxed_targets_leave_the_machine_directly_and_keep_internal_demand() {
    use metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS as TRIALS;
    let (belt, _) = demand_with_trials("delivery", "shop", TRIALS);
    for (case, items, max_area) in [
        (
            "shop",
            &[
                "transport-belt",
                "splitter",
                "underground-belt",
                "long-handed-inserter",
                "fast-inserter",
            ][..],
            belt.layout_report.area() - 1,
        ),
        ("shopTwo", &["transport-belt", "underground-belt"][..], 60),
        (
            "joint",
            &["electronic-circuit", "iron-gear-wheel", "inserter"][..],
            80,
        ),
        ("gear", &["iron-gear-wheel"][..], 15),
    ] {
        let (bp, opts) = demand_configured("delivery", case, TRIALS, |o| {
            o.boxed_outputs.extend(items.iter().map(|k| k.to_string()));
        });
        let l = &bp.layout_report;
        assert!(l.area() <= max_area, "{case}: {:?}", l.bounding_box);
        assert!(l.item_ports.iter().all(|p| !p.output));
        assert_eq!(l.output_chests.len(), items.len());
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, l, &opts).is_minimal());
        for d in &l.output_chests {
            let (hand, x, y) = delivery_hand(&bp, &opts, d);
            let b = bp
                .plan
                .branches
                .iter()
                .zip(&l.branch_layouts)
                .find_map(|(b, row)| row.contains_machine(x, y).then_some(b))
                .expect("pickup must touch the producer");
            assert_eq!(b.item_outputs[0].0, d.resource);
            if items.len() > 1 {
                let q = l.export_quota.as_ref().unwrap();
                assert_eq!(q.gates[&d.resource], hand.entity_number);
            }
            let used: f64 = bp
                .plan
                .branches
                .iter()
                .flat_map(|b| &b.item_inputs)
                .filter(|(k, _)| k == &d.resource)
                .map(|(_, v)| v)
                .sum();
            assert!((d.rate + used - b.item_outputs[0].1).abs() < 1e-7);
            if d.resource == "transport-belt" || case == "joint" && d.resource != "inserter" {
                assert!(used > 0.);
            }
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn selective_boxing_preserves_other_belt_exports_in_the_same_space() {
    use metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS as TRIALS;
    let (ordinary, _) = demand_with_trials("delivery", "shop", TRIALS);
    for items in [
        &["fast-inserter"][..],
        &["transport-belt", "underground-belt", "fast-inserter"][..],
    ] {
        let (bp, opts) = demand_configured("delivery", "shop", TRIALS, |o| {
            o.boxed_outputs.extend(items.iter().map(|&k| k.to_owned()));
        });
        let l = &bp.layout_report;
        assert!(l.area() <= ordinary.layout_report.area());
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, l, &opts).is_minimal());
        let q = l.export_quota.as_ref().unwrap();
        for (key, _) in &bp.plan.target_outputs {
            let boxed = opts.boxed_outputs.contains(key);
            let terminals = l
                .item_ports
                .iter()
                .filter(|p| p.output && &p.resource == key)
                .count();
            assert_eq!(terminals, usize::from(!boxed));
            let bin = l.output_chests.iter().find(|d| &d.resource == key);
            assert_eq!(bin.is_some(), boxed);
            if let Some(d) = bin {
                let (arm, x, y) = delivery_hand(&bp, &opts, d);
                assert_eq!(q.gates[key], arm.entity_number);
                assert!(l.branch_layouts.iter().any(|b| b.contains_machine(x, y)));
            }
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn direct_storage_can_share_a_factory_with_a_metered_belt_and_parallel_bins() {
    let (bp, opts) = demand_configured(
        "delivery",
        "hybrid",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
        |o| {
            o.boxed_outputs
                .extend(["transport-belt".to_owned(), "iron-gear-wheel".to_owned()]);
        },
    );
    let l = &bp.layout_report;
    assert!(l.item_ports.iter().all(|p| !p.output));
    assert!(metatorio_blueprint::boundary::measure(&bp.plan, l, &opts).is_minimal());
    let q = l.export_quota.as_ref().unwrap();
    let mut direct = 0;
    let mut pooled = 0;
    for d in &l.output_chests {
        let (arm, x, y) = delivery_hand(&bp, &opts, d);
        let machine = l.branch_layouts.iter().any(|b| b.contains_machine(x, y));
        let gate = q.gates[&d.resource];
        if d.resource == "transport-belt" {
            assert!(machine);
            assert_eq!(arm.entity_number, gate);
            direct += 1;
        } else {
            assert_eq!(d.resource, "iron-gear-wheel");
            assert!(!machine);
            assert!((d.rate - 1.5).abs() < 1e-7);
            // A hand can drain a stopped belt, so never pick from the gate.
            let reader = bp
                .blueprint
                .entities
                .iter()
                .find(|e| e.entity_number == gate)
                .unwrap();
            assert_eq!(reader.name, opts.effective_belt_spec().belt_name);
            assert_ne!((reader.position.x, reader.position.y), (x, y));
            pooled += 1;
        }
    }
    assert_eq!((direct, pooled), (1, 2));
}

#[cfg(feature = "highs")]
#[test]
fn fast_outputs_require_multiple_independently_powered_chest_loaders() {
    for (case, count, rate) in [("gear", 1, 0.35), ("gearHigh", 4, 7.5)] {
        let (bp, opts) = demand_configured("delivery", case, 0, |o| {
            o.boxed_outputs.insert("iron-gear-wheel".into());
            o.output_side = metatorio_blueprint::InputSide::North;
        });
        let l = &bp.layout_report;
        assert!(l.item_ports.iter().all(|p| !p.output));
        assert_eq!(l.output_chests.len(), count);
        assert!((l.output_chests.iter().map(|d| d.rate).sum::<f64>() - rate).abs() < 1e-8);
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, l, &opts).is_minimal());
    }
}

#[cfg(feature = "highs")]
#[test]
fn store_one_quality_without_hiding_other_products_of_the_same_recipe() {
    let bp = generate_configured("x12_", 1., |o| {
        o.boxed_outputs.insert("iron-plate".into());
        o.include_port_labels = true;
    });
    assert!(
        bp.layout_report
            .item_ports
            .iter()
            .any(|p| p.output && p.resource == "iron-plate@rare")
    );
    assert!(
        !bp.layout_report
            .item_ports
            .iter()
            .any(|p| p.output && p.resource == "iron-plate")
    );
    assert_eq!(bp.layout_report.output_chests[0].resource, "iron-plate");
}

#[cfg(feature = "highs")]
#[test]
fn site_turns_a_shared_edge_without_an_extra_perimeter_line() {
    use metatorio_blueprint::{InputSide, schema::Direction};
    let (free, _) = demand_with_trials("ore-early", "oe01_smelt", 0);
    let size = free.layout_report.dimensions();
    let (bp, _) = demand_configured("ore-early", "oe01_smelt", 0, |o| {
        o.input_side = InputSide::North;
        o.search.max_width = Some(size.1);
        o.search.max_height = Some(size.0);
    });
    assert_eq!(bp.layout_report.dimensions(), (size.1, size.0));
    assert_eq!(bp.production.entities, free.production.entities);
    assert!(
        bp.layout_report
            .item_ports
            .iter()
            .filter(|p| !p.output)
            .all(|p| p.side == Direction::North && p.y == bp.production.bounds.1)
    );
}

#[cfg(feature = "highs")]
#[test]
fn independent_logistics_grades_survive_export_and_detect_a_downgrade() {
    let (store, ports) = data();
    let mut cat = LogisticsCatalog::from_store(store, ports, None);
    let mut options = LayoutOptions::default();
    let built = generate_using(
        "s01_",
        1.,
        |o| {
            o.set_pole(cat.pole_by_name("substation").unwrap());
            assert_eq!((o.supply_distance(), o.wire_reach()), (9., 18.));
            o.set_logistics_qualities(&cat, Some("rare"), Some("legendary"))
                .unwrap();
            assert_eq!((o.supply_distance(), o.wire_reach()), (14., 28.));
            options = o.clone();
        },
        Some(1),
    );
    let blueprint = metatorio_blueprint::decode_blueprint_string(&built.blueprint_string).unwrap();
    let check = |bp: &metatorio_blueprint::Blueprint, o: &LayoutOptions| {
        metatorio_blueprint::verify_generated(
            bp,
            o,
            &built.plan,
            &built.layout_report,
            store,
            ports,
        )
    };
    assert!(check(&blueprint, &options).passed);
    for (pole, grade) in [(false, "rare"), (true, "legendary")] {
        let mut broken = blueprint.clone();
        let e = broken
            .entities
            .iter_mut()
            .find(|e| {
                if pole {
                    e.name == "substation"
                } else {
                    cat.inserters.iter().any(|a| a.name == e.name)
                }
            })
            .unwrap();
        assert_eq!(e.quality.as_deref(), Some(grade));
        e.quality = None;
        let v = check(&broken, &options);
        assert!(!v.passed);
        assert!(if pole {
            !v.invalid_wires.is_empty()
        } else {
            !v.invalid_inserters.is_empty()
        });
    }
    cat.qualities.retain(|q| q.name != "legendary");
    assert!(
        options
            .set_logistics_qualities(&cat, None, Some("legendary"))
            .is_err()
    );
    assert_eq!(options.inserter_quality.as_ref().unwrap().name, "rare");
    options
        .inserter_quality
        .as_mut()
        .unwrap()
        .inserter_speed_multiplier += 0.1;
    assert!(!check(&blueprint, &options).passed);
    options
        .set_logistics_qualities(&cat, Some("normal"), None)
        .unwrap();
    assert!(options.inserter_quality.is_none() && options.pole_quality.is_none());
    assert_eq!((options.supply_distance(), options.wire_reach()), (9., 18.));
}

// A hand-built factory can solve against an unbound fuel balance. Keep the
// real solver in this test so the watts are measured before rounding machines.
#[cfg(feature = "highs")]
#[test]
fn unbound_burner_power_becomes_a_physical_item_inlet() {
    let mut cfg = ScenarioConfig::default_nauvis("burner", "burner");
    cfg.fixed_recipes.push(("iron-plate", "stone-furnace"));
    cfg.targets.push(("iron-plate", 4. / 27.));
    check_unbound_burner(cfg, 2);
}

// The old error used the position among active rows, not the mechanic ID.
// Keep all 25 independent electric rows live before the only burner.
#[cfg(feature = "highs")]
#[test]
fn implicit_fuel_for_the_twenty_sixth_active_row() {
    let mut cfg = ScenarioConfig::default_nauvis("burner-26", "burner-26");
    for item in [
        "barrel",
        "copper-cable",
        "firearm-magazine",
        "hazard-concrete",
        "iron-chest",
        "iron-gear-wheel",
        "iron-stick",
        "landfill",
        "light-armor",
        "pipe",
        "refined-hazard-concrete",
        "steel-chest",
        "stone-furnace",
        "tree-seed",
        "wooden-chest",
        "accumulator",
        "assembling-machine-3",
        "battery-equipment",
        "battery-mk3-equipment",
        "belt-immunity-equipment",
        "construction-robot",
        "display-panel",
        "distractor-capsule",
        "efficiency-module",
        "energy-shield-equipment",
    ] {
        cfg.fixed_recipes.push((item, "assembling-machine-1"));
        cfg.targets.push((item, 0.01));
    }
    cfg.fixed_recipes.push(("stone-brick", "stone-furnace"));
    cfg.targets.push(("stone-brick", 4. / 27.));
    check_unbound_burner(cfg, 17);
}

#[cfg(feature = "highs")]
fn check_unbound_burner(cfg: ScenarioConfig<'_>, inlets: usize) {
    let (store, ports) = data();
    let mut doc = build_doc(&cfg);
    doc.projects[0].factories[0].strict_source = false;
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("demo".into(), store.clone()).unwrap();
    let solved = solve_case(&mut rt, &cfg).unwrap();
    let metatorio_runtime::solve::SolveStatus::Solved { flows, .. } = &solved.result.status else {
        panic!("{:?}", solved.result.status);
    };
    let watts = -flows
        .iter()
        .find(|b| matches!(&b.flow, DualVar::ItemFuel { .. }))
        .unwrap()
        .amount;
    assert!((watts - 128_000. / 3.).abs() < 1e-5, "{flows:?}");
    let options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
    let bp = solved.build(ports, &options).unwrap();
    assert!(bp.verification.passed);
    let inputs = &bp.plan.external_items;
    assert_eq!(bp.plan.inferred_fuels.len(), 1);
    assert!(inputs.contains(&bp.plan.inferred_fuels[0]));
    assert_eq!(inputs.len(), inlets, "{inputs:?}");
    assert_eq!(bp.plan.target_outputs.len(), cfg.targets.len());
    assert!(
        inputs
            .iter()
            .any(|(name, rate)| name == "coal" && (rate - watts / 4_000_000.).abs() < 1e-9)
    );
    assert!(
        metatorio_blueprint::boundary::measure(&bp.plan, &bp.layout_report, &options).is_minimal()
    );
}

#[cfg(feature = "highs")]
fn generate_configured(
    prefix: &str,
    scale: f64,
    settings: impl FnOnce(&mut LayoutOptions),
) -> metatorio_blueprint::GeneratedBlueprint {
    generate_using(prefix, scale, settings, None)
}
#[cfg(feature = "highs")]
fn generate_using(
    prefix: &str,
    scale: f64,
    settings: impl FnOnce(&mut LayoutOptions),
    dense_trials: Option<usize>,
) -> metatorio_blueprint::GeneratedBlueprint {
    let (store, ports) = data();
    let cfg = scale_scenario(
        build_scenarios()
            .into_iter()
            .chain(throughput::scenarios())
            .chain(recovery::scenarios())
            .chain(recovery::renewal())
            .find(|s| s.slug.starts_with(prefix))
            .unwrap(),
        scale,
    );
    let mut rt = Runtime::from_document(build_doc(&cfg)).unwrap();
    rt.install_context("demo".into(), store.clone()).unwrap();
    let solved = solve_case(&mut rt, &cfg).unwrap();
    let mut options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
    settings(&mut options);
    if let Some(n) = dense_trials {
        options.search.placement_trials = n;
    }
    let out = solved.build(ports, &options).unwrap();
    assert!(out.verification.passed, "{:?}", out.verification);
    assert_eq!(out.plan.target_outputs.len(), cfg.targets.len());
    for (target, rate) in &cfg.targets {
        assert!(
            out.plan
                .target_outputs
                .iter()
                .any(|(key, amount)| key == target && (amount - rate).abs() < 1e-8)
        );
    }
    out
}

#[cfg(feature = "highs")]
#[test]
fn only_real_catalyst_inputs_can_seed_a_measured_product() {
    let mut bp = generate_case("x08_");

    let mut seed = bp.plan.cold_start_loops[0].seeds[0].clone();
    assert_eq!((seed.machines, seed.per_machine), (4, 1));
    assert!(recovery::internal_seed(&seed, &bp.plan));
    seed.fuel = true;
    assert!(!recovery::internal_seed(&seed, &bp.plan));
    seed.fuel = false;
    bp.plan.external_items.push((seed.item.clone(), 1.));
    assert!(!recovery::internal_seed(&seed, &bp.plan));
}

#[cfg(feature = "highs")]
#[test]
fn scrap_needs_a_physical_route_for_every_byproduct() {
    let mut bp = generate_case("x02_");

    assert_eq!(bp.plan.overflow_items.len(), 11);
    let (store, ports) = data();
    let spec = recovery::scenarios()
        .into_iter()
        .find(|c| c.slug.starts_with("x02_"))
        .unwrap();
    let options = layout_options(&spec, &LogisticsCatalog::from_store(store, ports, None));
    let splitter = bp
        .blueprint
        .entities
        .iter_mut()
        .find(|e| e.filter.is_some())
        .unwrap();
    splitter.filter = None;
    let check = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(!check.passed);
}

#[cfg(feature = "highs")]
#[test]
fn repeated_groups_have_one_global_boundary_and_preserve_installed_counts() {
    for (slug, machines, belts, fluid_count, max_area) in [
        ("r01_", 13, 4, 1, 550),
        ("r08_", 64, 5, 1, 2200),
        ("r09_", 13, 1, 2, 500),
        ("r10_", 16, 3, 1, 525),
        ("r12_", 24, 3, 1, 925),
        ("r14_", 43, 4, 1, 1250),
        ("r16_", 49, 5, 1, 2500),
        ("r20_", 128, 8, 1, 4800),
    ] {
        let mut options = LayoutOptions::default();
        let bp = generate_configured(slug, 1., |o| options = o.clone());
        let r = &bp.layout_report;

        let (x, y, right, bottom) = r.bounding_box;
        assert!((right - x + 1) * (bottom - y + 1) <= max_area, "{slug}");
        assert_eq!(
            (r.total_machines, r.additional_machines),
            (machines, 0),
            "{slug}"
        );
        assert_eq!(r.fluid_ports.len(), fluid_count, "{slug}");
        let ports = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(ports.is_minimal(), "{slug}: {ports:?}");
        assert_eq!(ports.actual_belts, belts, "{slug}");
        for (fluid, total) in &bp.plan.external_fluids {
            let sum: f64 = bp
                .plan
                .branches
                .iter()
                .flat_map(|b| &b.fluid_inputs)
                .filter(|(k, _)| k == fluid)
                .map(|(_, r)| *r)
                .sum();
            assert!((sum - total).abs() < 1e-8, "{slug} {fluid}");
        }
        if slug == "r14_" {
            for (recipe, count) in [
                ("iron-gear-wheel", 1),
                ("pipe", 2),
                ("engine-unit", 20),
                ("electric-engine-unit", 20),
            ] {
                let installed: usize = bp
                    .plan
                    .branches
                    .iter()
                    .filter(|b| b.recipe == recipe)
                    .map(|b| b.machine_count)
                    .sum();
                assert_eq!(installed, count, "{recipe}");
            }
            assert!(bp.plan.external_items.iter().all(|(k, _)| matches!(
                k.as_str(),
                "iron-plate" | "steel-plate" | "electronic-circuit"
            )));
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn faces_red_pair_makes_cable_instead_of_recycling_green_circuits() {
    let bp = generate_case("f15_");
    let mut recipes: Vec<_> = bp
        .plan
        .branches
        .iter()
        .map(|b| {
            assert_eq!(b.machine, "assembling-machine-3");
            b.recipe.as_str()
        })
        .collect();
    recipes.sort_unstable();
    assert_eq!(recipes, ["advanced-circuit", "copper-cable"]);
    // 0.2 circuits/s need 0.8 wire/s made from 0.4 copper plates/s.
    for key in ["copper-plate", "electronic-circuit", "plastic-bar"] {
        let (_, rate) = bp
            .plan
            .external_items
            .iter()
            .find(|(k, _)| k == key)
            .unwrap();
        assert!((*rate - 0.4).abs() < 1e-8, "{key}: {rate}");
    }
}

#[cfg(feature = "highs")]
#[test]
fn compact_face_search_preserves_rate_and_minimal_ports_with_external_fluids() {
    for (slug, machines, fluid_count, upper_bound) in [
        ("f03_", 6, 1, 180),
        ("f07_", 2, 2, 48),
        ("f08_", 5, 2, 120),
        ("f12_", 4, 1, 128),
        ("f13_", 4, 1, 120),
        ("f16_", 5, 1, 175),
        ("f21_", 3, 1, 70),
        ("f22_", 4, 1, 90),
        ("f23_", 3, 1, 75),
        ("d17_", 4, 0, 75),
        ("d18_", 3, 0, 65),
        ("s14_", 1, 1, 80),
    ] {
        let mut options = LayoutOptions::default();
        let bp = generate_configured(slug, 1., |o| options = o.clone());
        let r = &bp.layout_report;

        let (x, y, right, bottom) = r.bounding_box;
        assert!(
            (right - x + 1) * (bottom - y + 1) <= upper_bound,
            "{slug}: {:?}",
            r.bounding_box
        );
        assert_eq!(
            (r.total_machines, r.additional_machines),
            (machines, 0),
            "{slug}"
        );
        let ports = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(ports.is_minimal(), "{slug}: {ports:?}");
        // None of the intermediates in these cases needs a boundary belt.
        assert_eq!(
            ports.actual_belts,
            bp.plan.external_items.len() + 1,
            "{slug}"
        );
        if slug.starts_with('d') {
            assert!(!ports.items.iter().any(|b| b.item == "iron-gear-wheel"));
            assert_eq!(ports.actual_belts, if slug == "d17_" { 3 } else { 2 });
        }
        assert_eq!(r.fluid_ports.len(), fluid_count, "{slug}");
        for (fluid, rate) in &bp.plan.external_fluids {
            let sum: f64 = bp
                .plan
                .branches
                .iter()
                .flat_map(|b| &b.fluid_inputs)
                .filter(|(name, _)| name == fluid)
                .map(|(_, r)| r)
                .sum();
            assert!((rate - sum).abs() < 1e-8, "{slug} {fluid}");
            let lane = r.fluid_ports.iter().find(|l| &l.resource == fluid).unwrap();
            assert!((lane.rate - rate).abs() < 1e-8);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn orthogonal_engine_transfers_are_physical_and_individually_necessary() {
    use metatorio_blueprint::schema::Direction;
    let (store, meta) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("f22_", 1., |o| options = o.clone());
    let entities = &bp.blueprint.entities;
    let center = &entities
        .iter()
        .find(|e| e.recipe.as_deref() == Some("engine-unit"))
        .unwrap()
        .position;
    let mut transfers = std::collections::BTreeSet::new();
    let mut directions = std::collections::BTreeSet::new();
    // Every direct hand has two 3x3 machine endpoints, including the
    // engine assembler. None can be bypassed by any of the external belts.
    for arm in entities.iter().filter(|e| e.name == options.inserter_name) {
        let side = Direction::from_u8(arm.direction.unwrap_or_default()).unwrap();
        let (dx, dy) = side.delta();
        let machine = |sign: f64| {
            entities.iter().find(|e| {
                e.recipe.is_some()
                    && (e.position.x - arm.position.x - sign * f64::from(dx)).abs() <= 1.
                    && (e.position.y - arm.position.y - sign * f64::from(dy)).abs() <= 1.
            })
        };
        let (Some(from), Some(to)) = (machine(1.), machine(-1.)) else {
            continue;
        };
        transfers.insert((
            from.recipe.as_deref().unwrap(),
            to.recipe.as_deref().unwrap(),
        ));
        let dx = (arm.position.x - center.x) as i32;
        let dy = (arm.position.y - center.y) as i32;
        directions.insert(if dx.abs() == 2 { (dx, 0) } else { (0, dy) });
        let mut cut = bp.blueprint.clone();
        cut.entities
            .retain(|e| e.entity_number != arm.entity_number);
        let v = metatorio_blueprint::verify_generated(
            &cut,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            meta,
        );
        assert!(!v.passed && !v.item_transport_errors.is_empty());
    }
    assert_eq!(
        transfers,
        std::collections::BTreeSet::from([
            ("pipe", "engine-unit"),
            ("iron-gear-wheel", "engine-unit"),
            ("engine-unit", "electric-engine-unit"),
        ])
    );
    assert!(directions.iter().any(|p| p.0 != 0) && directions.iter().any(|p| p.1 != 0));
    assert_eq!(bp.blueprint_string, generate_case("f22_").blueprint_string);
}

#[cfg(feature = "highs")]
#[test]
fn dual_fluid_labels_and_sandbox_keep_the_same_machine_ports() {
    let clean = generate_case("f07_");
    let bp = generate_configured("f07_", 1., |o| {
        o.include_sandbox_io = true;
        o.include_port_labels = true;
    });
    assert!(bp.verification.passed);
    assert_eq!(clean.plan.external_fluids, bp.plan.external_fluids);
    assert_eq!(bp.layout_report.fluid_ports.len(), 2);
    assert_eq!(clean.plan.fluid_temperatures, bp.plan.fluid_temperatures);
    assert!(bp.blueprint.entities.len() > clean.blueprint.entities.len());
}

#[cfg(feature = "highs")]
#[test]
fn distributed_wet_columns_preserve_one_global_delivery_and_pipeline_extent() {
    let (store, ports) = data();
    for (prefix, scale) in [("s05_", 2.5), ("s19_", 1.5), ("s24_", 1.5), ("s24_", 1.75)] {
        let mut options = LayoutOptions::default();
        let bp = generate_using(prefix, scale, |o| options = o.clone(), Some(1));
        let layout = &bp.layout_report;
        assert!(
            bp.verification.max_pipe_extent > 0
                && bp.verification.max_pipe_extent <= ports.pipeline_extent()
        );
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, layout, &options).is_minimal());
        let exported = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
        let checked = metatorio_blueprint::verify_generated(
            &exported, &options, &bp.plan, layout, store, ports,
        );
        assert!(checked.passed, "{prefix} x {scale} {checked:?}");
        if prefix == "s24_" {
            let mut contacts = std::collections::BTreeSet::new();
            let meters: Vec<_> = layout
                .metered_inputs
                .iter()
                .filter(|m| m.item == "biter-egg")
                .collect();
            assert!(meters.iter().any(|m| m.terminal));
            assert!(meters.iter().any(|m| !m.terminal));
            assert!(meters.iter().all(|m| contacts.insert(m.gate)));
        }
        if prefix == "s19_" {
            assert!(
                layout
                    .fluid_controls
                    .iter()
                    .any(|c| c.reserve_input && c.fluid == "heavy-oil")
            );
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn tall_wet_banks_can_use_the_space_above_shorter_neighbours() {
    for (prefix, max) in [
        ("s11_", 6400),
        ("s19_", 9100),
        ("s20_", 15800),
        ("s24_", 43500),
        ("s25_", 55000),
    ] {
        let out = generate_using(prefix, 1., |_| {}, Some(1));

        let (l, t, r, b) = out.layout_report.bounding_box;
        assert!(
            (r - l + 1) * (b - t + 1) <= max,
            "{prefix} {:?}",
            out.layout_report.bounding_box
        );
        assert!(out.layout_report.unmetered_inputs.is_empty());
    }
}

#[cfg(feature = "highs")]
#[test]
fn fuel_recirculation_keeps_its_own_burners_and_private_seed_returns() {
    for cfg in recovery::renewal() {
        let bp = generate_using(cfg.slug, 1., |_| {}, Some(5));
        let layout = &bp.layout_report;
        assert!(layout.cleanup_chests > 0);
        assert_eq!(layout.item_ports.len(), 4 + cfg.targets.len());
        let mut inventory = BTreeMap::new();
        for seed in bp.plan.cold_start_loops.iter().flat_map(|c| &c.seeds) {
            assert!(!bp.plan.external_items.iter().any(|(k, _)| k == &seed.item));
            let installed: usize = bp
                .plan
                .branches
                .iter()
                .filter(|b| b.recipe == seed.recipe && b.machine == seed.machine)
                .map(|b| b.machine_count)
                .sum();
            assert_eq!(seed.machines, installed);
            *inventory
                .entry((seed.item.as_str(), seed.fuel))
                .or_insert(0usize) += seed.per_machine as usize * installed;
        }
        let returns = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| {
                e.input_priority.as_deref() == Some("right")
                    && e.output_priority.as_deref() == Some("right")
            })
            .count();
        assert!(returns > 0);
        assert_eq!(inventory[&("pentapod-egg", false)], returns);
        assert!(inventory[&("nutrients", true)] > 0);
        assert!(
            layout
                .metered_inputs
                .iter()
                .any(|feed| feed.item == "pentapod-egg" && feed.terminal && feed.limit == 1)
        );
        assert_eq!(
            layout.cleanup_chests,
            bp.blueprint
                .entities
                .iter()
                .filter(|e| e.name == "steel-chest")
                .count()
        );
        if cfg.targets.len() == 2 {
            let quota = layout.export_quota.as_ref().unwrap();
            assert_eq!(quota.gates.len(), 1);
            let id = quota.gates["nutrients"];
            let arm = bp
                .blueprint
                .entities
                .iter()
                .find(|e| e.entity_number == id)
                .unwrap();
            assert!(arm.name.ends_with("inserter") && arm.control_behavior.is_some());
        } else {
            assert!(layout.export_quota.is_none());
        }
        if cfg.slug == "g11_full" {
            let quota = layout
                .bank_quotas
                .iter()
                .find(|q| q.counter.supplies.contains("nutrients"))
                .unwrap();
            let branch = &bp.plan.branches[quota.branch];
            assert_eq!(branch.recipe, "pentapod-egg");
            assert!((branch.exact_machines - 2. / 3.).abs() < 1e-6);
            let id = quota.counter.gates["nutrients"];
            let mut changed = bp.blueprint.clone();
            changed
                .entities
                .iter_mut()
                .find(|e| e.entity_number == id)
                .unwrap()
                .control_behavior = None;
            let (store, ports) = data();
            let options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
            let checked = metatorio_blueprint::verify_generated(
                &changed, &options, &bp.plan, layout, store, ports,
            );
            assert!(!checked.invalid_wires.is_empty());
        }
        if cfg.slug == "g04_standard" {
            assert_eq!(inventory[&("nutrients", true)], 30);
            assert_eq!(inventory[&("pentapod-egg", false)], 4);
            assert_eq!(
                layout
                    .metered_inputs
                    .iter()
                    .filter(|m| m.terminal && m.item == "nutrients")
                    .count(),
                3
            );
            let (x, y, x2, y2) = layout.bounding_box;
            assert!((x2 - x + 1) * (y2 - y + 1) <= 700);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn fuel_gate_and_egg_priority_are_independently_protected() {
    let bp = generate_case("s07_");

    let (store, ports) = data();
    let cfg = recovery::renewal().remove(3);
    let options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
    let rejects = |blueprint: &metatorio_blueprint::schema::Blueprint| {
        let v = metatorio_blueprint::verify_generated(
            blueprint,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(!v.passed);
    };
    let mut damaged = bp.blueprint.clone();
    let relay = damaged
        .entities
        .iter()
        .position(|e| {
            e.name == options.long_inserter_name
                && e.direction == Some(12)
                && [-2., 2.].into_iter().all(|dx| {
                    damaged.entities.iter().any(|belt| {
                        belt.name == options.effective_belt_spec().belt_name
                            && belt.position.x == e.position.x + dx
                            && belt.position.y == e.position.y
                    })
                })
        })
        .expect("two belts joined across the bins");
    damaged.entities.remove(relay);
    rejects(&damaged);
    let gate = bp.layout_report.export_quota.as_ref().unwrap().gates["nutrients"];
    let mut damaged = bp.blueprint.clone();
    damaged
        .entities
        .iter_mut()
        .find(|e| e.entity_number == gate)
        .unwrap()
        .control_behavior = None;
    rejects(&damaged);
    let mut damaged = bp.blueprint.clone();
    damaged
        .entities
        .iter_mut()
        .find(|e| e.output_priority.is_some())
        .unwrap()
        .output_priority = None;
    rejects(&damaged);
    let mut damaged = bp.blueprint.clone();
    let terminal = bp
        .layout_report
        .metered_inputs
        .iter()
        .find(|m| m.item == "pentapod-egg")
        .unwrap();
    damaged
        .entities
        .iter_mut()
        .find(|e| e.entity_number == terminal.readers[0])
        .unwrap()
        .control_behavior = None;
    rejects(&damaged);
    for (i, e) in bp.blueprint.entities.iter().enumerate() {
        if e.filters.iter().any(|f| f.name == "spoilage") {
            let mut damaged = bp.blueprint.clone();
            damaged.entities[i].filters[0].name = "pentapod-egg".into();
            rejects(&damaged);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_capacity_cuts_cover_parallel_imports_and_large_chains() {
    for (slug, ports, ceiling) in [
        ("s12_", 14, 900),
        ("s13_", 9, 650),
        ("s10_", 6, 3500),
        ("s16_", 4, 3300),
    ] {
        let mut options = LayoutOptions::default();
        let bp = generate_configured(slug, 1., |o| options = o.clone());
        let r = &bp.layout_report;
        let (l, t, x, y) = r.bounding_box;
        assert!(
            (x - l + 1) * (y - t + 1) <= ceiling,
            "{slug} {:?}",
            r.bounding_box
        );
        let check = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(check.is_minimal());
        assert_eq!(check.actual_belts, ports);
        assert_eq!(
            bp.plan
                .branches
                .iter()
                .map(|b| b.machine_count)
                .sum::<usize>(),
            r.total_machines
        );
        if slug == "s12_" || slug == "s13_" {
            assert!(
                (bp.plan
                    .branches
                    .iter()
                    .map(|b| b.exact_machines)
                    .sum::<f64>()
                    - 4.8)
                    .abs()
                    < 1e-7
            );
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn long_transfer_requires_a_correctly_oriented_relay() {
    // The default multi-row floor fits within a single fluid segment.
    // Constrain the site to a shallow rectangle to keep exercising pumps.
    let (store, ports) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_using(
        "s25_",
        1.,
        |o| {
            o.search.max_height = Some(64);
            options = o.clone();
        },
        Some(1),
    );
    let r = &bp.layout_report;
    assert!(r.dimensions().1 <= 64);
    assert!(r.dimensions().0 > ports.pipeline_extent() as u32);
    assert!(bp.verification.passed);
    let mut broken = bp.blueprint.clone();
    let pump = broken
        .entities
        .iter_mut()
        .find(|e| e.name == "pump")
        .unwrap();
    pump.direction = Some((pump.direction.unwrap_or(0) + 8) % 16);
    let invalid =
        metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, ports);
    assert!(
        !invalid.passed,
        "inverted pressure should invalidate the link"
    );
}

#[cfg(feature = "highs")]
#[test]
fn dense_fluid_networks_cover_competing_consumers_and_long_transfers() {
    use metatorio_blueprint::schema::Direction;
    let (store, ports) = data();
    for slug in ["s19_", "s20_", "s24_", "s25_"] {
        let mut options = LayoutOptions::default();
        let bp = generate_using(slug, 1., |o| options = o.clone(), Some(1));
        let r = &bp.layout_report;
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        assert!((1..=ports.pipeline_extent()).contains(&bp.verification.max_pipe_extent));
        let mut broken = bp.blueprint.clone();
        let check = |test: &metatorio_blueprint::Blueprint| {
            metatorio_blueprint::verify_generated(test, &options, &bp.plan, r, store, ports)
        };
        match slug {
            "s19_" => {
                let priority = r
                    .fluid_controls
                    .iter()
                    .find(|g| g.reserve_input && g.fluid == "heavy-oil")
                    .unwrap();
                broken
                    .wires
                    .retain(|w| w[0] != priority.gate && w[2] != priority.gate);
                assert!(!check(&broken).invalid_wires.is_empty());
            }
            "s20_" => {
                let mut moved = r.clone();
                let inlet = moved.fluid_ports.iter_mut().find(|l| !l.output).unwrap();
                inlet.side = inlet.side.opposite();
                assert!(
                    !metatorio_blueprint::verify_generated(
                        &broken, &options, &bp.plan, &moved, store, ports
                    )
                    .passed
                );
            }
            "s24_" => {
                let inlet = r
                    .item_ports
                    .iter()
                    .find(|l| l.resource == "biter-egg")
                    .unwrap();
                assert!(!inlet.output);
                let meter = r
                    .metered_inputs
                    .iter()
                    .find(|g| g.item == "biter-egg" && !g.terminal)
                    .unwrap();
                assert!(meter.limit > 1 && !meter.readers.is_empty());
                let gate = bp
                    .blueprint
                    .entities
                    .iter()
                    .find(|e| e.entity_number == meter.gate)
                    .unwrap();
                assert_eq!(
                    (
                        gate.position.x.floor() as i32,
                        gate.position.y.floor() as i32
                    ),
                    inlet.tile()
                );
                assert_eq!(
                    gate.direction.unwrap_or(Direction::North.as_u8()),
                    inlet.travel().as_u8()
                );
                let tail = r
                    .metered_inputs
                    .iter()
                    .find(|g| g.item == "biter-egg" && g.terminal)
                    .unwrap();
                assert_eq!((tail.limit, tail.readers.len()), (1, 1));
                let mut wrong = bp.blueprint.clone();
                let sensor = wrong
                    .entities
                    .iter_mut()
                    .find(|e| e.entity_number == tail.readers[0])
                    .unwrap();
                let mode =
                    &mut sensor.control_behavior.as_mut().unwrap()["circuit_contents_read_mode"];
                assert_eq!(*mode, 1);
                *mode = serde_json::json!(2);
                assert!(
                    !check(&wrong).passed,
                    "an entire-line reader would lock its own upstream gate"
                );
                let (x, y, l, t) = r.bounding_box;
                assert!((l - x + 1) * (t - y + 1) < 70000);
                broken
                    .wires
                    .retain(|w| w[0] != meter.gate && w[2] != meter.gate);
                assert!(!check(&broken).passed);
            }
            _ => {
                let mut cut = bp.blueprint.clone();
                let (x, y, l, t) = r.bounding_box;
                assert!((l - x + 1) * (t - y + 1) < 45_000);
                assert!(
                    r.bank_quotas
                        .iter()
                        .any(|q| q.splitter.is_none() && q.counter.gates.contains_key("sulfur"))
                );
                // A second bank may produce exactly the same item. The
                // sensor must trace back to its own physical producer even
                // if the nominal rate and all circuit signals match.
                let mut moved = r.clone();
                let (gate, other) = moved
                    .bank_quotas
                    .iter_mut()
                    .find_map(|q| {
                        if q.splitter.is_some() || !q.counter.supplies.is_empty() {
                            return None;
                        }
                        let key = q.counter.gates.keys().next()?;
                        let other = bp.plan.branches.iter().position(|b| {
                            b.index != q.branch && b.item_outputs.iter().any(|(k, _)| k == key)
                        })?;
                        Some((q, other))
                    })
                    .unwrap();
                gate.branch = other;
                let miswired = metatorio_blueprint::verify_generated(
                    &bp.blueprint,
                    &options,
                    &bp.plan,
                    &moved,
                    store,
                    ports,
                );
                assert!(
                    miswired
                        .item_transport_errors
                        .iter()
                        .any(|s| s.contains("not exclusive to bank"))
                );
                let quota = r
                    .bank_quotas
                    .iter()
                    .find(|q| q.splitter.is_some() && q.counter.gates.contains_key("engine-unit"))
                    .unwrap();
                let meter = &quota.counter;
                let mut fork = bp.blueprint.clone();
                let contact = fork
                    .entities
                    .iter_mut()
                    .find(|e| Some(e.entity_number) == quota.splitter)
                    .unwrap();
                contact.output_priority = None;
                assert!(!check(&fork).passed);
                cut.wires
                    .retain(|w| w[0] != meter.balance && w[2] != meter.balance);
                assert!(!check(&cut).invalid_wires.is_empty());
            }
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_beacons_keep_the_full_receiver_loadout() {
    let (store, ports) = data();
    for (slug, ceiling) in [("s04_", 1500), ("s18_", 1550)] {
        let mut options = LayoutOptions::default();
        let bp = generate_configured(slug, 1., |o| options = o.clone());
        let r = &bp.layout_report;
        let (l, t, x, y) = r.bounding_box;
        assert!((x - l + 1) * (y - t + 1) <= ceiling, "{slug}");
        let towers = bp
            .blueprint
            .entities
            .iter()
            .filter(|e| e.name == "beacon")
            .count();
        assert!(towers > 0 && towers == r.total_beacons);
        assert_eq!(
            r.total_machines,
            bp.plan
                .branches
                .iter()
                .map(|b| b.machine_count)
                .sum::<usize>()
        );
        assert_eq!(
            towers,
            r.branch_layouts
                .iter()
                .map(|b| b.beacon_count)
                .sum::<usize>()
        );
        let mut broken = bp.blueprint.clone();
        let tower = broken
            .entities
            .iter_mut()
            .find(|e| e.name == "beacon")
            .unwrap();
        tower.items.clear();
        let check =
            metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, ports);
        assert!(!check.passed);
        assert!(
            check
                .beacon_count_mismatches
                .iter()
                .any(|m| m.contains("loadout"))
        );
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_parallel_frame_banks_share_supply_at_twice_the_default_rate() {
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s19_", 2., |o| options = o.clone());
    let r = &bp.layout_report;
    let (x, y, right, bottom) = r.bounding_box;
    assert!((right - x + 1) * (bottom - y + 1) < 20880);
    let check = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
    assert!(check.is_minimal() && check.actual_belts == 5);
    let banks: Vec<_> = bp
        .plan
        .branches
        .iter()
        .filter(|b| b.recipe == "flying-robot-frame")
        .map(|b| b.machine_count)
        .collect();
    assert_eq!(banks.iter().sum::<usize>(), 32);
    assert!(banks.len() <= 3);
    assert!(banks.iter().max().unwrap() - banks.iter().min().unwrap() <= 1);
}

#[cfg(feature = "highs")]
#[test]
fn dense_export_uses_both_sides_and_powers_flush_rows() {
    let mut options = LayoutOptions::default();
    let bp = generate_configured("d02_", 1., |o| options = o.clone());
    let r = &bp.layout_report;

    assert_eq!((r.total_machines, r.additional_machines), (6, 0));
    let (x, y, right, bottom) = r.bounding_box;
    assert!((right - x + 1) * (bottom - y + 1) <= 99);
    let ports = &r.item_ports;
    assert_eq!(ports.len(), 2);
    let exit = ports.iter().find(|p| p.output).unwrap();
    assert_eq!(exit.resource, "copper-cable");
    assert!((exit.rate - 30.).abs() < 1e-8);
    assert!(exit.rate > options.effective_belt_spec().items_per_sec / 2.);
    for row in &r.branch_layouts {
        assert_eq!(row.x_end - row.x_start + 1, 3 * row.machine_count as i32);
    }
    let (store, meta) = data();
    let mut broken = bp.blueprint.clone();
    broken
        .entities
        .retain(|e| e.name != options.long_inserter_name);
    let v = metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, meta);
    assert!(!v.passed && !v.item_transport_errors.is_empty());
}

#[cfg(feature = "highs")]
#[test]
fn dense_stacked_factory_contains_all_distribution_and_collection() {
    let (store, meta) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s17_", 1., |o| options = o.clone());
    let r = &bp.layout_report;
    let spec = options.effective_belt_spec();

    assert_eq!(spec.items_per_sec, 240.);
    let budget = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
    assert!(budget.is_minimal(), "{budget:?}");
    assert_eq!((budget.input_ports, budget.output_ports), (2, 2));
    assert_eq!(r.total_machines, 230);
    let (x0, y0, x1, y1) = r.bounding_box;
    assert!((x1 - x0 + 1) * (y1 - y0 + 1) <= 4400);
    let ports = &r.item_ports;
    for port in ports {
        assert_eq!(port.x, if port.output { x1 } else { x0 });
        assert!(port.rate > 0. && port.rate <= spec.items_per_sec);
    }
    for e in &bp.blueprint.entities {
        assert!(e.position.x >= x0 as f64 && e.position.x < (x1 + 1) as f64);
        assert!(e.position.y >= y0 as f64 && e.position.y < (y1 + 1) as f64);
    }
    // Leave the declared ports and production rows intact. The verifier
    // must still detect a cut to either side of the production rectangle.
    let middle = f64::from(x0 + x1 + 1) / 2.;
    for inlet in [true, false] {
        let mut broken = bp.blueprint.clone();
        let i = broken
            .entities
            .iter()
            .position(|e| e.name == spec.splitter_name && (e.position.x < middle) == inlet)
            .unwrap();
        broken.entities.remove(i);
        let v = metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, meta);
        assert!(!v.passed && !v.item_transport_errors.is_empty());
    }
}

#[cfg(feature = "highs")]
#[test]
fn interleaved_strips_preserve_disjoint_recipe_regions_at_an_odd_lane_split() {
    let (store, meta) = data();
    for (key, machines, belts, area) in [("d06_", 15, 4, 450), ("d13_", 8, 2, 154)] {
        let mut opts = LayoutOptions::default();
        let bp = generate_using(key, 1., |o| opts = o.clone(), Some(0));
        let r = &bp.layout_report;
        let (x, y, right, bottom) = r.bounding_box;
        assert!((right - x + 1) * (bottom - y + 1) <= area);
        assert_eq!(r.total_machines, machines);
        let budget = metatorio_blueprint::boundary::measure(&bp.plan, r, &opts);
        assert!(budget.is_minimal() && budget.actual_belts == belts);
        for (i, a) in r.branch_layouts.iter().enumerate() {
            for b in &r.branch_layouts[..i] {
                if a.machine_rows == b.machine_rows {
                    assert!(a.x_end < b.x_start || b.x_end < a.x_start);
                }
            }
        }
        let mut broken = bp.blueprint.clone();
        let hand = broken
            .entities
            .iter()
            .position(|e| e.name == opts.inserter_name && matches!(e.direction, Some(4 | 12)))
            .unwrap();
        broken.entities.remove(hand);
        let bad = metatorio_blueprint::verify_generated(&broken, &opts, &bp.plan, r, store, meta);
        assert!(!bad.passed && !bad.item_transport_errors.is_empty());
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_direct_cable_survives_labels_and_rejects_missing_handoffs() {
    let (store, meta) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s15_", 1., |o| {
        o.include_port_labels = true;
        options = o.clone();
    });
    let r = &bp.layout_report;

    assert_eq!(r.total_machines, 35);
    let budget = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
    assert!(budget.is_minimal(), "{budget:?}");
    assert_eq!((budget.input_ports, budget.output_ports), (7, 3));
    assert!(!r.item_ports.iter().any(|l| l.resource == "copper-cable"));
    let connections = &r.item_ports;
    assert_eq!(
        connections.len(),
        bp.blueprint
            .entities
            .iter()
            .filter(|e| e.name == "constant-combinator")
            .count()
    );
    for (key, rate) in [
        ("iron-plate", 35.),
        ("copper-plate", 52.5),
        ("electronic-circuit", 35.),
    ] {
        let sum: f64 = connections
            .iter()
            .filter(|p| p.resource == key)
            .map(|p| p.rate)
            .sum();
        assert!((sum - rate).abs() < 1e-8);
    }
    let mut broken = bp.blueprint.clone();
    let arms: Vec<_> = broken
        .entities
        .iter()
        .filter(|e| {
            let y = e.position.y.floor() as i32;
            e.name == options.inserter_name
                && r.branch_layouts
                    .iter()
                    .any(|b| b.machine_rows.unwrap().1 == y - 1)
                && r.branch_layouts
                    .iter()
                    .any(|b| b.machine_rows.unwrap().0 == y + 1)
        })
        .map(|e| e.entity_number)
        .collect();
    assert!(arms.len() >= 28);
    broken.entities.retain(|e| e.entity_number != arms[0]);
    let v = metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, meta);
    assert!(!v.passed && v.item_transport_errors.iter().any(|e| e.contains("dense:")));
}

#[cfg(feature = "highs")]
#[test]
fn dense_offsets_keep_direct_transfers_together_and_tunnel_below_machines() {
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s15_", 1., |o| options = o.clone());
    let r = &bp.layout_report;
    let (x, y, right, bottom) = r.bounding_box;
    assert!((right - x + 1) * (bottom - y + 1) <= 900);
    let cables: Vec<_> = r
        .branch_layouts
        .iter()
        .filter(|b| b.recipe == "copper-cable")
        .collect();
    assert!(cables.iter().any(|b| b.x_start != cables[0].x_start));
    let spec = options.effective_belt_spec();
    // The two mouths of a vertical tunnel bracket an occupied machine span.
    let mouths: Vec<_> = bp
        .blueprint
        .entities
        .iter()
        .filter(|e| e.name == spec.underground_name)
        .map(|e| (e.position.x.floor() as i32, e.position.y.floor() as i32))
        .collect();
    assert!(cables.iter().any(|b| {
        let (top, bottom) = b.machine_rows.unwrap();
        (b.x_start..=b.x_end)
            .any(|x| mouths.contains(&(x, top - 1)) && mouths.contains(&(x, bottom + 1)))
    }));
    assert_eq!(bp.blueprint_string, generate_case("s15_").blueprint_string);
}

#[cfg(feature = "highs")]
#[test]
fn dense_serial_routes_keep_intermediates_internal_and_share_only_disjoint_tracks() {
    let (store, meta) = data();
    for (slug, machines, ports, max_area) in [("d14_", 11, 3, 264), ("d19_", 4, 4, 108)] {
        let mut options = LayoutOptions::default();
        // Exercise the serial packer even if a free placement is smaller.
        let bp = generate_using(slug, 1., |o| options = o.clone(), Some(0));
        let r = &bp.layout_report;
        let (x, y, right, bottom) = r.bounding_box;
        assert!((right - x + 1) * (bottom - y + 1) <= max_area, "{slug}");
        assert_eq!(r.total_machines, machines, "{slug}");
        let budget = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(
            budget.is_minimal() && budget.actual_belts == ports,
            "{slug} {budget:?}"
        );
        assert!(!budget.items.iter().any(|b| b.item == "iron-gear-wheel"));
        for pair in r.branch_layouts.windows(2) {
            assert_eq!(pair[0].machine_rows, pair[1].machine_rows);
            assert_eq!(pair[0].x_end + 1, pair[1].x_start);
        }
        if slug == "d14_" {
            let lanes = &r.item_ports;
            assert!(
                lanes
                    .iter()
                    .any(|p| p.output && lanes.iter().any(|q| !q.output && p.y == q.y))
            );
            let mut broken = bp.blueprint.clone();
            let belt = options.effective_belt_spec().belt_name;
            // Cut only the local gear belt, leaving every external tile intact.
            let local_y = broken
                .entities
                .iter()
                .filter(|e| e.name == belt)
                .map(|e| e.position.y.floor() as i32)
                .find(|&v| !lanes.iter().any(|p| p.y == v))
                .unwrap();
            let before = broken.entities.len();
            broken
                .entities
                .retain(|e| e.name != belt || e.position.y.floor() as i32 != local_y);
            assert!(broken.entities.len() < before);
            assert!(
                !metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, meta)
                    .passed
            );
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_rounded_furnaces_do_not_take_the_last_assembler_share() {
    let bp = generate_case("d11_");
    let r = &bp.layout_report;
    let rows = &r.branch_layouts;
    assert!(rows.len() == 3);
    let furnace = rows.iter().find(|b| b.recipe == "steel-plate").unwrap();
    assert!(furnace.exact_machines < furnace.machine_count as f64);
    for b in rows.iter().filter(|b| b.recipe != "steel-plate") {
        assert_eq!(b.machine_rows, furnace.machine_rows);
        assert!(b.x_end < furnace.x_start);
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_full_side_uses_a_spare_drop_site_at_the_end_of_the_row() {
    use metatorio_blueprint::schema::Direction;
    let bp = generate_case("d16_");
    let r = &bp.layout_report;
    let (left, top, right, bottom) = r.bounding_box;
    assert!((right - left + 1) * (bottom - top + 1) <= 198);
    let mut drops = 0;
    let output = r.item_ports.iter().find(|p| p.output).unwrap();
    assert!((output.rate - 60.).abs() < 1e-8);
    for e in &bp.blueprint.entities {
        if e.name.ends_with("inserter") && e.position.x >= (right - 2) as f64 {
            let dy = if e.name == "long-handed-inserter" {
                2
            } else {
                1
            };
            let y = e.position.y.floor() as i32;
            if e.direction == Some(Direction::North.as_u8()) && y + dy == output.y
                || e.direction == Some(Direction::South.as_u8()) && y - dy == output.y
            {
                drops += 1;
            }
        }
    }
    assert!(drops >= 4);
}

#[cfg(feature = "highs")]
#[test]
fn dense_results_are_repeatable_and_respect_area_ordering() {
    for slug in ["d01_", "d03_", "d04_", "d05_"] {
        let bp = generate_case(slug);
        let structured = generate_configured(slug, 1., |o| o.search.placement_trials = 0);
        assert!(bp.layout_report.area() <= structured.layout_report.area());
        assert_eq!(bp.blueprint_string, generate_case(slug).blueprint_string);
    }
}

#[cfg(feature = "highs")]
#[test]
fn blue_science_keeps_both_fluid_feeds_with_substations() {
    // An early substation between the gas and water rows used to
    // displace two water pipes at each booster. Every sulfur plant
    // was unreachable, even after the compactor moved the substation.
    let bp = generate_scaled("s23_", 6.);
    assert!(bp.blueprint.entities.iter().any(|e| e.name == "substation"));
    assert!(bp.plan.branches.iter().any(|b| b.recipe == "sulfur"));
    assert!(
        bp.verification.max_pipe_extent > 0
            && bp.verification.max_pipe_extent <= data().1.pipeline_extent()
    );
}

#[cfg(feature = "highs")]
#[test]
fn export_uses_the_reduced_grid_and_checks_the_last_connection() {
    use metatorio_blueprint::schema::WIRE_CONNECTOR_POLE_COPPER as COPPER;
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s01_", 1., |opt| options = opt.clone());
    let mut decoded = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
    assert_eq!(decoded, bp.blueprint);
    let poles = decoded
        .entities
        .iter()
        .filter(|e| e.name == options.pole_name)
        .count();
    // This small line used to need 24 poles for five machines.
    assert!((2..=10).contains(&poles), "{poles}");
    let r = &bp.layout_report;
    assert_eq!(poles, r.total_poles);
    assert_eq!(r.total_entities, decoded.entities.len());
    assert_eq!(r.total_wires, decoded.wires.len());
    assert_eq!(
        decoded
            .wires
            .iter()
            .filter(|w| w[1] == COPPER && w[3] == COPPER)
            .count(),
        poles - 1
    );
    let i = decoded
        .wires
        .iter()
        .position(|w| w[1] == COPPER && w[3] == COPPER)
        .unwrap();
    decoded.wires.remove(i);
    let (store, ports) = data();
    let result =
        metatorio_blueprint::verify_generated(&decoded, &options, &bp.plan, r, store, ports);
    assert!(!result.passed);
    assert_eq!(result.power_grid_components, 2);
}

#[cfg(feature = "highs")]
#[test]
fn dense_equipment_includes_the_substations_and_output_control() {
    for slug in ["s22_", "s23_"] {
        let mut options = LayoutOptions::default();
        let bp = generate_using(slug, 1., |opt| options = opt.clone(), Some(440));
        let r = &bp.layout_report;
        let (left, top, right, bottom) = r.bounding_box;
        assert!(
            (right - left + 1) * (bottom - top + 1) <= 159 * 29,
            "{slug} {:?}",
            r.bounding_box
        );
        assert_eq!(bp.verification.power_grid_components, 1);
        assert!(bp.verification.unpowered_entities.is_empty());
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        assert_eq!(
            bp.blueprint,
            metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap()
        );
    }
}

#[cfg(feature = "highs")]
#[test]
fn sandbox_loaders_and_filters_are_part_of_the_verified_path() {
    let (store, ports) = data();
    let mut opts = LayoutOptions::default();
    let bp = generate_configured("s01_", 1., |o| {
        o.include_sandbox_io = true;
        opts = o.clone();
    });
    assert_eq!(
        bp.layout_report.total_poles,
        bp.blueprint
            .entities
            .iter()
            .filter(|e| e.name == opts.pole_name)
            .count()
    );
    let mut detached = bp.blueprint.clone();
    let source = detached
        .entities
        .iter_mut()
        .find(|e| e.name == "electric-energy-interface")
        .unwrap();
    source.position.x -= 1000.;
    let check = metatorio_blueprint::verify_generated(
        &detached,
        &opts,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(
        !check.passed
            && check
                .unpowered_entities
                .iter()
                .any(|s| s.contains("electric-energy-interface"))
    );
    let rejected = |bad: &metatorio_blueprint::schema::Blueprint| {
        let result = metatorio_blueprint::verify_generated(
            bad,
            &opts,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(!result.passed && !result.item_transport_errors.is_empty());
    };
    for mode in ["input", "output"] {
        let mut bad = bp.blueprint.clone();
        let e = bad
            .entities
            .iter_mut()
            .find(|e| e.io_type.as_deref() == Some(mode) && e.name.ends_with("loader"))
            .unwrap();
        e.direction = Some((e.direction.unwrap_or(0) + 8) % 16);
        rejected(&bad);
    }
    let mut bad = bp.blueprint.clone();
    let filter = bad
        .entities
        .iter_mut()
        .filter_map(|e| e.infinity_settings.as_mut())
        .find(|s| s.get("filters").is_some())
        .unwrap();
    filter["filters"][0]["quality"] = serde_json::json!("rare");
    rejected(&bad);
}

#[cfg(feature = "highs")]
#[test]
fn all_fluid_inputs_skip_the_belt_hold() {
    let bp = generate_case("s05_");
    assert!(bp.plan.external_items.is_empty());
    assert!(!bp.plan.external_fluids.is_empty());
    assert!(prefill::inlets(&bp).unwrap().is_empty());
}

// Trace only uninterrupted belts, stopping *before* the first sorter. A
// shared export downstream of a splitter does not count as a shared drop.
#[cfg(feature = "highs")]
fn recycler_collectors(
    bp: &metatorio_blueprint::GeneratedBlueprint,
    opposed: bool,
) -> (Vec<usize>, BTreeMap<&str, u32>) {
    use metatorio_blueprint::schema::{BlueprintEntity, Direction};
    use std::collections::HashSet;

    let entities = &bp.blueprint.entities;
    let direction = |e: &BlueprintEntity| Direction::from_u8(e.direction.unwrap_or(0)).unwrap();
    let tile = |e: &BlueprintEntity| (e.position.x.floor() as i32, e.position.y.floor() as i32);
    let recycler = |x, y| {
        bp.layout_report
            .branch_layouts
            .iter()
            .find(|r| r.machine == "recycler" && r.contains_machine(x, y))
    };
    let belts: BTreeMap<_, _> = entities
        .iter()
        .filter(|e| e.name.ends_with("transport-belt"))
        .map(|e| (tile(e), direction(e).delta()))
        .collect();
    let offset = metatorio_blueprint::catalog::direct_drop_vector(&data().0, "recycler").unwrap();
    let mut feeds = BTreeMap::<_, HashSet<_>>::new();
    let mut groups = BTreeMap::<_, usize>::new();
    for e in entities.iter().filter(|e| e.name == "recycler") {
        let (x, y) = (e.position.x, e.position.y);
        let primary = recycler(x, y).unwrap().recipe == "scrap-recycling";
        let dir = direction(e);
        let (dx, dy) = metatorio_blueprint::fluid_ports::rotate_offset(offset, dir);
        let mut p = ((x + dx).floor() as i32, (y + dy).floor() as i32);
        for _ in 0..belts.len() {
            let (dx, dy) = belts[&p];
            if primary {
                feeds.entry(p).or_default().insert(dir);
            }
            let next = (p.0 + dx, p.1 + dy);
            if !belts.contains_key(&next) {
                break;
            }
            p = next;
        }
        if !primary {
            *groups.entry(p).or_default() += 1;
        }
    }
    let mut taps = BTreeMap::new();
    for arm in entities
        .iter()
        .filter(|e| e.use_filters == Some(true) && e.name.ends_with("inserter"))
    {
        let (x, y) = tile(arm);
        let (dx, dy) = direction(arm).delta();
        let Some(sources) = feeds.get(&(x + dx, y + dy)) else {
            continue;
        };
        let row = recycler(f64::from(x - dx) + 0.5, f64::from(y - dy) + 0.5).unwrap();
        let item = row.recipe.strip_suffix("-recycling").unwrap();
        assert_eq!(arm.filters.len(), 1);
        assert_eq!(arm.filters[0].name, item);
        if opposed {
            assert!(
                sources.iter().any(|d| sources.contains(&d.opposite())),
                "{item}"
            );
        }
        taps.insert(item, arm.entity_number);
    }
    let mut sizes: Vec<_> = groups.into_values().collect();
    sizes.sort_unstable();
    (sizes, taps)
}

#[cfg(feature = "highs")]
#[test]
fn dense_mixed_tap_cannot_bypass_local_demand() {
    use metatorio_blueprint::schema::Direction;
    let (store, ports) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s06_", 1., |o| options = o.clone());
    let spec = options.effective_belt_spec();
    let splitters: BTreeMap<_, _> = bp
        .blueprint
        .entities
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.name == spec.splitter_name && e.direction == Some(Direction::East.as_u8())
        })
        .map(|(i, e)| {
            (
                (e.position.x.floor() as i32, e.position.y.floor() as i32),
                i,
            )
        })
        .collect();
    let pickups: Vec<_> = splitters
        .iter()
        .filter_map(|(&(x, y), &i)| {
            bp.blueprint.entities[i].filter.as_ref()?;
            Some([
                i,
                *splitters.get(&(x + 1, y + 1))?,
                *splitters.get(&(x + 2, y))?,
            ])
        })
        .collect();
    // Two consumers must be able to draw the same item from the stream.
    let mut stops = BTreeMap::new();
    for &[i, _, _] in &pickups {
        let item = &bp.blueprint.entities[i].filter.as_ref().unwrap().name;
        *stops.entry(item.as_str()).or_insert(0) += 1;
    }
    assert_eq!(stops.get("battery"), Some(&2));
    assert_eq!(stops.get("stone"), Some(&2));
    let [sort, branch, merge] = pickups[0];
    for (i, priority) in [
        (sort, Some("left")),
        (branch, Some("left")),
        (branch, None),
        (merge, Some("right")),
    ] {
        let mut broken = bp.blueprint.clone();
        broken.entities[i].output_priority = priority.map(str::to_owned);
        let check = metatorio_blueprint::verify_generated(
            &broken,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(
            !check.passed
                && check
                    .item_transport_errors
                    .iter()
                    .any(|s| s.contains("mixed tap")),
            "{i} {priority:?}: {:?}",
            check.item_transport_errors
        );
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_scrap_factories_route_the_full_chain_including_relief_and_internal_fluids() {
    for (prefix, feeds, limit) in [("s06_", 2, 7_448), ("s06b_", 1, 7_182), ("s21_", 3, 11_544)] {
        let bp = generate_case(prefix);
        let report = &bp.layout_report;
        let (l, t, r, b) = report.bounding_box;
        assert!((r - l + 1) * (b - t + 1) < limit, "{prefix}");
        let (_, taps) = recycler_collectors(&bp, true);
        assert_eq!(
            taps.into_keys().collect::<Vec<_>>(),
            [
                "advanced-circuit",
                "iron-gear-wheel",
                "low-density-structure",
                "processing-unit"
            ],
            "{prefix}"
        );
        let ports = &report.item_ports;
        assert_eq!(
            ports
                .iter()
                .filter(|p| !p.output && p.resource == "scrap")
                .count(),
            feeds
        );
        assert_eq!(
            report
                .fluid_ports
                .iter()
                .map(|p| p.resource.as_str())
                .collect::<Vec<_>>(),
            ["heavy-oil"]
        );
        for key in [
            "copper-plate",
            "electronic-circuit",
            "plastic-bar",
            "holmium-ore",
        ] {
            assert!(
                ports
                    .iter()
                    .any(|p| p.resource == key && p.output && p.rate == 0.),
                "{prefix} {key}"
            );
        }
        for key in ["iron-plate", "supercapacitor", "accumulator"] {
            assert!(!ports.iter().any(|p| p.resource == key), "{prefix} {key}");
        }
        assert_eq!(
            ports
                .iter()
                .filter(|p| p.output && p.resource == "iron-gear-wheel")
                .count(),
            1
        );
        assert!(report.unmetered_inputs.is_empty());
        for item in ["holmium-plate", "superconductor", "supercapacitor"] {
            let meter = report
                .metered_inputs
                .iter()
                .find(|m| m.item == item)
                .unwrap();
            let entity = |id| {
                bp.blueprint
                    .entities
                    .iter()
                    .find(|e| e.entity_number == id)
                    .unwrap()
            };
            let arm = entity(meter.gate);
            let reader = entity(meter.readers[0]);
            let reach = if item == "holmium-plate" { 1. } else { 2. };
            assert_eq!(reader.position.x - arm.position.x, reach, "{prefix} {item}");
            assert_eq!(reader.position.y, arm.position.y);
        }
    }
}

#[cfg(feature = "highs")]
fn dense_demand(
    matrix: &str,
    slug: &str,
) -> (metatorio_blueprint::GeneratedBlueprint, LayoutOptions) {
    // These regressions exercise the structured fallback, including its
    // individual feedback clocks and the shape of the sorter diamonds.
    demand_with_trials(matrix, slug, 0)
}

#[cfg(feature = "highs")]
fn demand_with_trials(
    matrix: &str,
    slug: &str,
    trials: usize,
) -> (metatorio_blueprint::GeneratedBlueprint, LayoutOptions) {
    demand_configured(matrix, slug, trials, |_| {})
}

#[cfg(feature = "highs")]
fn demand_configured(
    matrix: &str,
    slug: &str,
    trials: usize,
    configure: impl FnOnce(&mut LayoutOptions),
) -> (metatorio_blueprint::GeneratedBlueprint, LayoutOptions) {
    demand_using(matrix, slug, trials, configure, &data().1)
}

#[cfg(feature = "highs")]
fn demand_using(
    matrix: &str,
    slug: &str,
    trials: usize,
    configure: impl FnOnce(&mut LayoutOptions),
    ports: &FluidPortRegistry,
) -> (metatorio_blueprint::GeneratedBlueprint, LayoutOptions) {
    let store = &data().0;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../docs/blueprint-vanilla-{matrix}-matrix.json"));
    let spec = matrix::Matrix::load(&path).unwrap();
    let cases = spec.auto_plan.as_ref().unwrap().scenarios(store).unwrap();
    let mut options = spec
        .logistics(&LogisticsCatalog::from_store(store, ports, None))
        .unwrap();
    configure(&mut options);
    let cfg = cases.iter().find(|c| c.slug == slug).unwrap();
    let mut rt = Runtime::from_document(build_doc(cfg)).unwrap();
    rt.install_context("demo".into(), store.clone()).unwrap();
    let solved = solve_case(&mut rt, cfg).unwrap();
    let bp = metatorio_blueprint::dense::build_with_budget(
        solved.snapshot.frame(),
        &solved.result.status,
        &solved.snapshot.store,
        ports,
        &solved.game,
        &options,
        trials,
    )
    .unwrap();
    assert!(bp.verification.passed, "{slug}");
    (bp, options)
}

#[cfg(feature = "highs")]
#[test]
fn free_floorplans_pack_dry_wet_and_larger_chains_reproducibly() {
    use metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS as TRIALS;
    // Absolute envelopes include every contact, counter and pole. For
    // comparison the old dry layouts used 1045, 2340 and 3312 tiles.
    for (slug, ceiling, machines) in [
        ("fp02_junctions", 260, 7),
        ("fp22_trains", 640, 13),
        ("fp23_logistics", 620, 16),
        ("fp28_drive", 470, 10),
    ] {
        let (bp, options) = demand_with_trials("floorplan", slug, TRIALS);
        let r = &bp.layout_report;
        let (l, t, x, y) = r.bounding_box;
        assert!(
            (x - l + 1) * (y - t + 1) <= ceiling,
            "{slug}: {:?}",
            r.bounding_box
        );
        assert_eq!(
            bp.plan
                .branches
                .iter()
                .map(|b| b.machine_count)
                .sum::<usize>(),
            machines
        );
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        if slug == "fp02_junctions" {
            let (again, _) = demand_with_trials("floorplan", slug, TRIALS);
            assert_eq!(bp.blueprint_string, again.blueprint_string);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn one_shared_counter_requires_each_pulse_path_and_isolated_feedback() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "floorplan",
        "fp02_junctions",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    let report = &bp.layout_report;
    let counter = report.export_quota.as_ref().unwrap();
    assert_eq!(counter.gates.len(), 2);
    assert!(counter.diversions.is_empty());
    let verify = |test: &metatorio_blueprint::Blueprint| {
        metatorio_blueprint::verify_generated(test, &options, &bp.plan, report, store, ports)
    };
    let original = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
    assert!(verify(&original).passed);
    let a = counter.gates["splitter"];
    for id in [
        counter.balance,
        counter.multiply,
        counter.rates,
        a,
        counter.gates["underground-belt"],
    ] {
        let mut missing = original.clone();
        missing.wires.retain(|w| w[0] != id && w[2] != id);
        assert!(!verify(&missing).invalid_wires.is_empty());
        let mut stale = original.clone();
        stale
            .entities
            .iter_mut()
            .find(|e| e.entity_number == id)
            .unwrap()
            .control_behavior = None;
        assert!(!verify(&stale).invalid_wires.is_empty());
    }
    let mut crossed = original.clone();
    crossed
        .wires
        .push([counter.balance, 4, counter.multiply, 2]);
    assert!(!verify(&crossed).invalid_wires.is_empty());
    let mut altered = original.clone();
    let c = altered
        .entities
        .iter_mut()
        .find(|e| e.entity_number == counter.rates)
        .unwrap()
        .control_behavior
        .as_mut()
        .unwrap();
    c["sections"]["sections"][0]["filters"][0]["count"] = serde_json::json!(-1);
    assert!(!verify(&altered).invalid_wires.is_empty());
}

#[cfg(feature = "highs")]
#[test]
fn transmitters_are_shared_across_recipes_and_receiver_counts() {
    use metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS as TRIALS;
    for (slug, machines, max_towers, max_area, expected) in [
        ("vt09_logistics", 10, 24, 750, vec![4; 10]),
        ("vt13_belts", 2, 12, 240, vec![8, 8]),
        ("vt14_drills", 5, 18, 500, vec![4, 4, 8, 8, 8]),
    ] {
        let (bp, options) =
            demand_configured("tower", slug, TRIALS, |o| o.search.fixed_beacons = true);
        let layout = &bp.layout_report;
        assert_eq!(layout.total_machines, machines);
        assert!(layout.total_beacons <= max_towers, "{slug}: {layout:?}");
        assert!(layout.area() <= max_area, "{slug}: {layout:?}");
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, layout, &options).is_minimal());
        let mut loads = bp
            .plan
            .branches
            .iter()
            .flat_map(|b| {
                std::iter::repeat_n(
                    b.beacon.as_ref().unwrap().count_per_machine,
                    b.machine_count,
                )
            })
            .collect::<Vec<_>>();
        loads.sort_unstable();
        assert_eq!(loads, expected);
    }
}

#[cfg(feature = "highs")]
#[test]
fn reducing_transmission_and_adding_a_receiver_preserves_gross_flows() {
    use metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS as TRIALS;
    let (fixed, _) = demand_configured("tower", "vt16_green", TRIALS, |o| {
        o.search.fixed_beacons = true
    });
    let (adapted, options) = demand_with_trials("tower", "vt16_green", TRIALS);
    let (capped, _) = demand_configured("tower", "vt16_green", TRIALS, |o| {
        o.search.max_extra_machines = Some(0)
    });
    assert_eq!(fixed.layout_report.total_machines, 7);
    assert!(fixed.layout_report.beacon_adjustments.is_empty());
    assert_eq!(capped.layout_report.total_machines, 7);
    assert_eq!(capped.layout_report.additional_machines, 0);
    assert!(adapted.layout_report.area() < fixed.layout_report.area());
    assert!(adapted.layout_report.total_beacons < fixed.layout_report.total_beacons);
    assert!(
        metatorio_blueprint::boundary::measure(&adapted.plan, &adapted.layout_report, &options)
            .is_minimal()
    );
    let witness = adapted
        .layout_report
        .beacon_adjustments
        .iter()
        .find(|row| row.recipe == "logistic-science-pack")
        .unwrap();
    assert!(witness.receivers.len() > witness.required.ceil() as usize);
    assert!(
        witness
            .receivers
            .iter()
            .any(|r| r.coverage != witness.receivers[0].coverage)
    );
    for row in &adapted.layout_report.beacon_adjustments {
        let mut used = 0.;
        for load in &row.receivers {
            let b = &adapted.plan.branches[load.branch];
            assert_eq!(row.recipe, b.recipe);
            assert!((0.0..=1.0 + 1e-9).contains(&load.utilization));
            assert_eq!(
                load.coverage,
                b.beacon.as_ref().map_or(0, |bc| bc.count_per_machine)
            );
            assert!(load.coverage <= row.planned_coverage);
            used += load.relative_capacity * load.utilization;
        }
        assert!((used - row.required).abs() < 1e-8);
        assert!(row.installed + 1e-8 >= used);
    }

    fn gross(
        bp: &metatorio_blueprint::GeneratedBlueprint,
    ) -> std::collections::BTreeMap<(String, usize, String), f64> {
        let mut ports = std::collections::BTreeMap::new();
        for b in &bp.plan.branches {
            for (side, items) in [
                &b.item_inputs,
                &b.item_outputs,
                &b.fluid_inputs,
                &b.fluid_outputs,
            ]
            .into_iter()
            .enumerate()
            {
                for (key, rate) in items {
                    *ports
                        .entry((b.recipe.clone(), side, key.clone()))
                        .or_default() += rate;
                }
            }
        }
        ports
    }
    let (store, ports) = data();
    let verify = |bp: &metatorio_blueprint::Blueprint,
                  l: &metatorio_blueprint::layout::LayoutReport| {
        metatorio_blueprint::verify_generated(bp, &options, &adapted.plan, l, store, ports)
    };
    let report = &adapted.layout_report;
    assert!(verify(&adapted.blueprint, report).passed);
    let mut altered = report.clone();
    altered.beacon_adjustments[0].receivers[0].utilization *= 0.9;
    assert!(
        !verify(&adapted.blueprint, &altered)
            .beacon_count_mismatches
            .is_empty()
    );
    let mut damaged = adapted.blueprint.clone();
    let receiver = damaged
        .entities
        .iter_mut()
        .find(|e| e.recipe.as_deref() == Some("logistic-science-pack"))
        .unwrap();
    receiver.quality = Some("legendary".into());
    assert!(!verify(&damaged, report).beacon_count_mismatches.is_empty());

    let original = gross(&fixed);
    for candidate in [&adapted, &capped] {
        let got = gross(candidate);
        assert_eq!(original.len(), got.len());
        for (port, rate) in &original {
            assert!((got[port] - rate).abs() < 1e-8, "{port:?}");
        }
        assert_eq!(candidate.plan.target_outputs, fixed.plan.target_outputs);
        assert_eq!(candidate.plan.external_items, fixed.plan.external_items);
    }
}

#[cfg(feature = "highs")]
#[test]
fn dual_lane_smelting_still_fills_a_yellow_belt_when_long_arms_are_unavailable() {
    for (slug, n, limit, splits) in [
        ("sf04_iron", 4, 54, 0),
        ("sf24_iron", 24, 286, 0),
        ("sf48_iron", 48, 561, 2),
        ("sf24_bricks", 24, 297, 2),
    ] {
        let (bp, options) = demand_configured("smelting", slug, 0, |o| {
            o.long_inserter_name.clear();
        });
        let r = &bp.layout_report;
        assert!(r.area() <= limit, "{slug} {:?}", r.bounding_box);
        assert_eq!((r.total_machines, r.additional_machines), (n, 0));
        let count = |name: &str| {
            bp.blueprint
                .entities
                .iter()
                .filter(|e| e.name == name)
                .count()
        };
        assert_eq!(count("stone-furnace"), n);
        assert_eq!(count("inserter"), 2 * n);
        assert_eq!(count("long-handed-inserter"), 0);
        assert_eq!(count("splitter"), splits);
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        assert_eq!(r.item_ports.len(), 3);
        assert!(
            r.item_ports
                .iter()
                .any(|p| !p.output && p.resource == "coal")
        );
        if n == 48 {
            assert!(r.total_poles <= 24);
            assert!(
                r.item_ports
                    .iter()
                    .any(|p| p.output && p.resource == "iron-plate" && (p.rate - 15.).abs() < 1e-9)
            );
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn facing_rows_share_the_pickup_and_discharge_mouths_in_both_directions() {
    for (slug, n, limit, splits) in [
        ("sf24_iron", 24, 208, 0),
        ("sf48_iron", 48, 448, 2),
        ("sf48_copper", 48, 448, 2),
        ("sf24_bricks", 24, 256, 2),
    ] {
        let (bp, options) = demand_with_trials("smelting", slug, 0);
        let r = &bp.layout_report;
        assert!(r.area() <= limit, "{slug} {:?}", r.bounding_box);
        assert_eq!((r.total_machines, r.additional_machines), (n, 0));
        assert_eq!(r.item_ports.len(), 3);
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        let count = |name: &str| {
            bp.blueprint
                .entities
                .iter()
                .filter(|e| e.name == name)
                .count()
        };
        assert_eq!(count("stone-furnace"), n);
        assert_eq!(count("inserter"), n);
        assert_eq!(count("long-handed-inserter"), n);
        assert_eq!(count("splitter"), splits);
        assert!(count("underground-belt") >= n / 2);
        assert!(r.total_poles <= n.div_ceil(2));
        if n == 48 {
            assert_eq!(r.item_ports.iter().find(|p| p.output).unwrap().rate, 15.);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn shared_ingredient_keeps_separate_two_sided_collectors() {
    use metatorio_blueprint::{InputSide, schema::Direction};
    for (slug, machines, area, outputs) in [
        ("l03_pair", 48, 416, 2),
        ("l04_pair", 72, 736, 2),
        ("l05_short", 60, 624, 3),
        ("l06_mixed", 72, 696, 2),
        ("l07_join", 96, 1248, 3),
        ("l08_many", 120, 1392, 3),
    ] {
        let (bp, opts) = demand_configured("site", slug, 0, |o| {
            o.input_side = InputSide::North;
            o.inserter_name = "fast-inserter".into();
        });
        let r = &bp.layout_report;
        assert!(r.area() <= area, "{slug} {:?}", r.bounding_box);
        assert_eq!((r.total_machines, r.additional_machines), (machines, 0));
        assert_eq!(r.item_ports.iter().filter(|p| p.output).count(), outputs);
        assert!(
            r.item_ports
                .iter()
                .filter(|p| !p.output)
                .all(|p| p.side == Direction::North)
        );
        let mut coal = r.item_ports.iter().filter(|p| p.resource == "coal");
        assert!((coal.next().unwrap().rate - 0.0225 * machines as f64).abs() < 1e-8);
        assert!(coal.next().is_none());
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &opts).is_minimal());
    }
}

#[cfg(feature = "highs")]
#[test]
fn short_arms_collect_from_both_directions_without_an_external_balancer() {
    use metatorio_blueprint::schema::Direction;
    for (matrix, slug, n) in [
        ("smelting", "sf04_iron", 4),
        ("smelting", "sf12_iron", 12),
        ("smelting", "sf24_iron", 24),
        ("site", "l03_pair", 48),
        ("site", "l04_pair", 72),
        ("site", "l05_short", 60),
    ] {
        let (bp, opts) = demand_configured(matrix, slug, 0, |o| {
            o.long_inserter_name.clear();
            o.tech_bonuses = Default::default();
        });
        let r = &bp.layout_report;
        assert_eq!(r.total_machines, n);
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &opts).is_minimal());
        assert!(
            !bp.blueprint
                .entities
                .iter()
                .any(|e| e.name == "long-handed-inserter")
        );
        for p in r.item_ports.iter().filter(|p| p.output) {
            if n > 48 {
                // Two mirrored rows share one collector between them.
                assert!(
                    r.branch_layouts
                        .iter()
                        .filter(|b| b.recipe == p.resource)
                        .count()
                        >= 2
                );
                continue;
            }
            // Verify the actual incoming tiles and their travel directions.
            let incoming = [Direction::East, Direction::West, Direction::South]
                .into_iter()
                .filter(|&d| {
                    let (dx, dy) = d.delta();
                    bp.blueprint.entities.iter().any(|e| {
                        e.name == "transport-belt"
                            && e.position.x == (p.x - dx) as f64 + 0.5
                            && e.position.y == (p.y - dy) as f64 + 0.5
                            && e.direction.unwrap_or_default() == d.as_u8()
                    })
                })
                .count();
            assert_eq!(incoming, 2, "{slug} {p:?}");
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn station_sites_survive_shortlisting_and_unequal_rows() {
    use metatorio_blueprint::InputSide;
    let (store, ports) = data();
    let station = LogisticsCatalog::from_store(store, ports, None)
        .roboports
        .into_iter()
        .find(|r| r.name == "roboport")
        .unwrap();
    // The smallest bare candidate is often a strip. A corner discharge
    // or staggered lower row leaves more useful space after coverage.
    for (slug, width, height, n) in [
        ("sf01_iron", 8, 4, 1),
        ("sf03_iron", 7, 8, 3),
        ("sf05_iron", 9, 8, 5),
        ("sf28_iron", 35, 8, 28),
    ] {
        let (bp, options) = demand_configured("smelting", slug, 0, |o| {
            o.input_side = InputSide::North;
            o.roboport = Some(station.clone());
            o.search.max_width = Some(width);
            o.search.max_height = Some(height);
        });
        let r = &bp.layout_report;
        let (w, h) = r.dimensions();
        assert!(w <= width && h <= height);
        assert_eq!(
            (r.total_machines, r.additional_machines, r.total_roboports),
            (n, 0, 1)
        );
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
    }
}

#[cfg(feature = "highs")]
#[test]
fn small_mixed_feeds_only_pay_for_the_station_footprint() {
    use metatorio_blueprint::{InputSide, verify_generated};
    let (store, ports) = data();
    let station = LogisticsCatalog::from_store(store, ports, None)
        .roboports
        .into_iter()
        .find(|r| r.name == "roboport")
        .unwrap();
    for (slug, size) in [("sf04_iron", 48), ("sf06_iron", 64), ("sf24_copper", 208)] {
        let (free, _) = demand_with_trials("smelting", slug, 0);
        let (bp, opts) = demand_configured("smelting", slug, 0, |o| {
            o.input_side = InputSide::Same;
            o.roboport = Some(station.clone());
        });
        let r = &bp.layout_report;
        assert!(free.layout_report.area() <= size);
        assert!(
            r.area() <= free.layout_report.area() + 16,
            "{slug} {:?}",
            r.bounding_box
        );
        assert_eq!((r.total_roboports, r.item_ports.len()), (1, 3));
        assert_eq!(r.total_machines, free.layout_report.total_machines);
        if slug == "sf06_iron" {
            let port = r.item_ports.iter().find(|p| p.output).unwrap();
            let mut broken = bp.blueprint.clone();
            let hood = broken
                .entities
                .iter_mut()
                .find(|e| {
                    e.position.x == f64::from(port.x) + 0.5
                        && e.position.y == f64::from(port.y) + 0.5
                })
                .unwrap();
            assert_eq!(hood.name, opts.effective_belt_spec().underground_name);
            assert_eq!(hood.io_type.as_deref(), Some("output"));
            hood.io_type = Some("input".into());
            let check = verify_generated(&broken, &opts, &bp.plan, r, store, ports);
            assert!(!check.passed && !check.unpaired_undergrounds.is_empty());
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn central_splitter_inlets_share_the_full_belt_without_expanding_for_a_station() {
    use metatorio_blueprint::{InputSide, schema::Direction::*, verify_generated};
    let (store, ports) = data();
    let station = LogisticsCatalog::from_store(store, ports, None)
        .roboports
        .into_iter()
        .find(|r| r.name == "roboport")
        .unwrap();
    for (side, face, width, height) in [
        (InputSide::North, North, 55, 8),
        (InputSide::East, East, 8, 55),
        (InputSide::South, South, 55, 8),
        (InputSide::West, West, 8, 55),
    ] {
        let (bp, opts) = demand_configured("smelting", "sf48_iron", 0, |o| {
            o.input_side = side;
            o.roboport = Some(station.clone());
            o.search.max_width = Some(width);
            o.search.max_height = Some(height);
            o.include_sandbox_io = true;
        });
        let r = &bp.layout_report;
        assert_eq!(
            (r.total_machines, r.additional_machines, r.total_roboports),
            (48, 0, 1)
        );
        assert_eq!(r.item_ports.len(), 3);
        let inputs: Vec<_> = r.item_ports.iter().filter(|p| !p.output).collect();
        assert_eq!(inputs.len(), 2);
        assert!(inputs.iter().all(|p| p.side == face));
        let split = opts.effective_belt_spec().splitter_name;
        for p in inputs {
            assert!(
                bp.production_entities(&opts)
                    .any(|(e, (x, y, w, h))| e.name == split
                        && (x..x + w).contains(&p.x)
                        && (y..y + h).contains(&p.y))
            );
        }
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &opts).is_minimal());
        let mut broken = bp.blueprint.clone();
        let inlet = broken
            .entities
            .iter_mut()
            .find(|e| e.name == split)
            .unwrap();
        inlet.output_priority = Some("left".into());
        let check = verify_generated(&broken, &opts, &bp.plan, r, store, ports);
        assert!(
            !check.passed
                && check
                    .item_transport_errors
                    .iter()
                    .any(|e| e.contains("terminal belt"))
        );
    }
}

#[cfg(feature = "highs")]
#[test]
fn shared_second_feed_leaves_room_for_a_station_inside_a_full_array() {
    use metatorio_blueprint::{InputSide, schema::Direction};
    let (store, ports) = data();
    let station = LogisticsCatalog::from_store(store, ports, None)
        .roboports
        .into_iter()
        .find(|r| r.name == "roboport")
        .unwrap();
    for (matrix, slug, n, width, height, streams, material) in [
        ("site", "l01_line", 72, 23, 32, 2, "iron-ore"),
        ("site", "l02_line", 96, 29, 32, 2, "iron-ore"),
        ("smelting", "sf48_bricks", 48, 18, 32, 2, "stone"),
        ("smelting", "sf120_copper", 120, 25, 48, 3, "copper-ore"),
    ] {
        let (free, _) = demand_with_trials(matrix, slug, 0);
        assert!(free.layout_report.area() <= i64::from(width * height));
        let (bp, options) = demand_configured(matrix, slug, 0, |o| {
            o.input_side = InputSide::North;
            o.search.max_width = Some(height);
            o.search.max_height = Some(width);
            o.roboport = Some(station.clone());
        });
        let r = &bp.layout_report;
        assert!(
            r.area() <= free.layout_report.area(),
            "{slug} {:?}",
            r.bounding_box
        );
        assert_eq!((r.total_machines, r.additional_machines), (n, 0));
        assert_eq!(r.total_roboports, 1);
        let exits = if slug == "sf48_bricks" { 1 } else { streams };
        assert_eq!(r.item_ports.len(), streams + 1 + exits);
        let inputs: Vec<_> = r.item_ports.iter().filter(|p| !p.output).collect();
        assert!(
            inputs
                .iter()
                .all(|p| p.side == Direction::North && p.y == bp.production.bounds.1)
        );
        assert_eq!(
            inputs.iter().filter(|p| p.resource == material).count(),
            streams
        );
        assert_eq!(inputs.iter().filter(|p| p.resource == "coal").count(), 1);
        assert!(r.item_ports.iter().all(|p| p.rate <= 15. + 1e-9));
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
    }
}

#[cfg(feature = "highs")]
#[test]
fn alternating_suppliers_feed_both_inputs_of_every_receiver() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials("interlock", "w08_production-science-pack", 0);
    let r = &bp.layout_report;
    assert!(r.area() <= 518, "{:?}", r.bounding_box);
    assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
    assert_eq!((r.item_ports.len(), r.additional_machines), (7, 4));
    let (finish, suppliers) = bp.plan.branches.split_last().unwrap();
    assert_eq!(finish.machine_count, 10);
    assert_eq!(suppliers.len(), finish.machine_count + 1);
    for pair in suppliers.windows(2) {
        assert_ne!(pair[0].recipe, pair[1].recipe);
    }
    for (i, source) in suppliers.iter().enumerate() {
        let receivers = if i == 0 || i + 1 == suppliers.len() {
            1.
        } else {
            2.
        };
        let (item, sent) = &source.item_outputs[0];
        let (_, required) = finish.item_inputs.iter().find(|(k, _)| k == item).unwrap();
        assert!((*sent - receivers * required / finish.machine_count as f64).abs() < 1e-8);
        assert!(source.exact_machines <= 1. + 1e-8);
    }
    let y = r.branch_layouts.last().unwrap().machine_rows.unwrap().0;
    let mut broken = bp.blueprint.clone();
    let direct: Vec<_> = broken
        .entities
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            (e.name == options.inserter_name && e.position.y == f64::from(y) - 0.5).then_some(i)
        })
        .collect();
    assert_eq!(direct.len(), 20);
    broken.entities.remove(direct[0]);
    let v = metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, r, store, ports);
    assert!(!v.passed && !v.item_transport_errors.is_empty(), "{v:?}");
}

#[cfg(feature = "highs")]
#[test]
fn extra_machine_limit_still_allows_the_ordinary_route() {
    let (bp, _) = demand_configured("interlock", "w08_production-science-pack", 0, |o| {
        o.search.max_extra_machines = Some(0);
    });
    assert_eq!(bp.layout_report.additional_machines, 0);
    assert_eq!(bp.layout_report.total_machines, 17);
    assert_eq!(bp.layout_report.item_ports.len(), 7);
}

#[cfg(feature = "highs")]
#[test]
fn independent_tracks_use_both_mouths_without_an_external_mixer() {
    let (bp, options) = demand_with_trials("crossfeed", "m12_rocket-turret_8", 0);
    let r = &bp.layout_report;
    assert!(r.area() <= 243, "{:?}", r.bounding_box);
    assert_eq!((r.total_machines, r.additional_machines), (8, 0));
    assert_eq!(r.item_ports.len(), 6);
    assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
    let spec = options.effective_belt_spec();
    let count = |name: &str| {
        bp.blueprint
            .entities
            .iter()
            .filter(|e| e.name == name)
            .count()
    };
    assert!(count(&spec.underground_name) >= 2);
    assert!(count(&options.long_inserter_name) >= 8);
    assert!(
        r.item_ports
            .iter()
            .any(|p| !p.output && p.x == r.bounding_box.0)
    );
    assert!(
        r.item_ports
            .iter()
            .any(|p| !p.output && p.x == r.bounding_box.2)
    );
}

#[cfg(feature = "highs")]
#[test]
fn full_ore_belt_supports_internal_processing_and_a_separate_plate_export() {
    for (slug, machines, ports, area, plates, gears) in [
        ("or21_gears", 56, 3, 845, 0., 7.5),
        ("or23_half", 52, 4, 819, 7.5, 3.75),
    ] {
        let (bp, options) = demand_with_trials("ore", slug, 0);
        let r = &bp.layout_report;
        assert!(r.area() <= area, "{slug} {:?}", r.bounding_box);
        assert_eq!((r.total_machines, r.additional_machines), (machines, 0));
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        assert_eq!(r.item_ports.len(), ports);
        let rate = |output, item| {
            r.item_ports
                .iter()
                .filter(|p| p.output == output && p.resource == item)
                .map(|p| p.rate)
                .sum::<f64>()
        };
        assert!((rate(false, "iron-ore") - 15.).abs() < 1e-8);
        assert!(rate(false, "coal") > 0.);
        assert!((rate(true, "iron-plate") - plates).abs() < 1e-8);
        assert!((rate(true, "iron-gear-wheel") - gears).abs() < 1e-8);
    }
}

#[cfg(feature = "highs")]
#[test]
fn direct_handoffs_cross_the_dual_feed_and_filter_the_secondary_pickups() {
    let (store, ports) = data();
    for (matrix, slug, pairs, area) in [
        ("ore-early", "oe09_steel", 8, 162),
        ("ore", "or24_steel", 44, 816),
    ] {
        let (mut bp, options) = demand_with_trials(matrix, slug, 0);
        let r = &bp.layout_report;
        assert!(r.area() <= area, "{slug} {:?}", r.bounding_box);
        assert_eq!((r.total_machines, r.additional_machines), (2 * pairs, 0));
        assert_eq!(r.item_ports.len(), 3);
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        assert!(r.item_ports.iter().all(|p| p.resource != "iron-plate"));
        if matrix == "ore-early" {
            assert_eq!(options.tech_bonuses.inserter_stack_size_bonus, 0);
            let ore = r
                .item_ports
                .iter()
                .find(|p| p.resource == "iron-ore")
                .unwrap();
            assert!((ore.rate - 2.5).abs() < 1e-9);
        }
        let entities = &mut bp.blueprint.entities;
        assert_eq!(
            entities
                .iter()
                .filter(|e| e.name == options.long_inserter_name)
                .count(),
            pairs
        );
        let mut filtered = entities.iter_mut().filter(|e| {
            e.use_filters == Some(true) && e.filters.len() == 1 && e.filters[0].name == "coal"
        });
        let hand = filtered.next().unwrap();
        assert_eq!(filtered.count() + 1, pairs);
        // Without this filter, a furnace can start smelting raw ore
        // instead of the plates delivered by the long inserter.
        hand.use_filters = None;
        hand.filters.clear();
        let v = metatorio_blueprint::verify_generated(
            &bp.blueprint,
            &options,
            &bp.plan,
            r,
            store,
            ports,
        );
        assert!(
            v.item_transport_errors
                .iter()
                .any(|e| e.contains("unexpected iron-ore")),
            "{v:?}"
        );
    }
}

#[cfg(feature = "highs")]
#[test]
fn unresearched_hands_add_only_the_consumer_needed_for_the_missing_contacts() {
    let (bp, options) = demand_with_trials("ore-early", "oe08_walls", 0);
    assert_eq!(options.tech_bonuses.inserter_stack_size_bonus, 0);
    let r = &bp.layout_report;
    assert_eq!((r.total_machines, r.additional_machines), (10, 1));
    assert_eq!(
        bp.blueprint
            .entities
            .iter()
            .filter(|e| e.name == "assembling-machine-1")
            .count(),
        2
    );
    assert!(r.area() <= 161);
    assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
}

#[cfg(feature = "highs")]
#[test]
fn shared_inlet_forks_once_between_independent_raw_materials() {
    // Two roots, an odd direct-insertion chain, then a second ingredient
    // which also serves as fuel. No individual-machine search is needed.
    for (matrix, slug, count, area, products) in [
        ("ore-copper", "oc17_two_metals", 48, 572, 2),
        ("ore-copper", "oc18_three_metals", 44, 528, 3),
        ("ore", "or29_uneven", 26, 363, 3),
        ("ore", "or30_fuel", 30, 533, 3),
    ] {
        let (bp, options) = demand_with_trials(matrix, slug, 0);
        let r = &bp.layout_report;
        assert_eq!((r.total_machines, r.additional_machines), (count, 0));
        assert!(r.area() <= area, "{slug} {:?}", r.bounding_box);
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
        assert_eq!(r.item_ports.len(), 3 + products);
        assert_eq!(
            r.item_ports
                .iter()
                .filter(|p| !p.output && p.resource == "coal")
                .count(),
            1
        );
        let splitter = options.effective_belt_spec().splitter_name;
        assert_eq!(
            bp.blueprint
                .entities
                .iter()
                .filter(|e| e.name == splitter)
                .count(),
            1
        );
        assert!(
            bp.plan
                .branches
                .iter()
                .all(|b| b.exact_machines <= b.machine_count as f64 + 1e-9)
        );
    }
}

#[test]
fn lab_games_preserve_the_map_control_table_for_se_orbits() {
    let ordinary = lab_map_settings(false);
    assert_eq!(ordinary, serde_json::json!({"width":50,"height":50}));
    let orbital = lab_map_settings(true);
    assert_eq!(orbital["width"], ordinary["width"]);
    assert_eq!(orbital["height"], ordinary["height"]);
    assert!(
        !orbital["autoplace_controls"]
            .as_object()
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "highs")]
#[test]
fn routed_beacon_fields_cover_droppers_and_fluid_machines_exactly() {
    use metatorio_blueprint::{boundary::measure, dense::DEFAULT_PLACEMENT_TRIALS};
    let (store, ports) = data();
    for (matrix, slug) in [
        ("wide", "bvw02_artillery-wagon"),
        ("wide", "bvw15_stack-inserter"),
        ("wet-assembly", "bvaw21_overgrowth-yumako-soil"),
    ] {
        let (bp, options) = demand_with_trials(matrix, slug, DEFAULT_PLACEMENT_TRIALS);
        let layout = &bp.layout_report;
        assert!(measure(&bp.plan, layout, &options).is_minimal());
        assert!(layout.total_beacons > 0, "{slug}");
        assert!(bp.plan.branches.iter().all(|b| {
            b.beacon
                .as_ref()
                .is_some_and(|bc| bc.count_per_machine == 1)
        }));
        if matrix == "wide" {
            assert!(bp.plan.branches.iter().any(|b| b.is_direct_drop));
        } else {
            assert!(!layout.fluid_ports.is_empty());
            assert!(layout.unmetered_inputs.is_empty());
            assert!(layout.total_beacons < layout.total_machines);
        }
        let mut cut = bp.blueprint.clone();
        let i = cut
            .entities
            .iter()
            .position(|e| e.name == "beacon")
            .unwrap();
        cut.entities.remove(i);
        let broken =
            metatorio_blueprint::verify_generated(&cut, &options, &bp.plan, layout, store, ports);
        assert!(!broken.beacon_count_mismatches.is_empty(), "{slug}");
    }
}

#[cfg(feature = "highs")]
#[test]
fn quota_must_feed_its_own_bank_even_when_another_uses_the_same_item() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials("beacon-scale", "tm16_engine-unit", 0);
    let mut report = bp.layout_report.clone();
    let mut taps = report
        .bank_quotas
        .iter_mut()
        .filter(|q| q.splitter.is_some() && q.counter.gates.contains_key("iron-gear-wheel"));
    let first = taps.next().unwrap();
    let next = taps.find(|q| q.branch != first.branch).unwrap();
    // Preserve the entire circuit including its priority splitter. Only
    // change the claim about which machine bank it is supposed to serve.
    first.branch = next.branch;
    let invalid = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &report,
        store,
        ports,
    );
    assert!(
        invalid
            .item_transport_errors
            .iter()
            .any(|message| message.contains("iron-gear-wheel at gate")),
        "{invalid:?}"
    );
}

#[cfg(feature = "highs")]
#[test]
fn crowded_intermediates_share_recovered_items_without_extra_ports() {
    use metatorio_blueprint::{boundary::measure, dense::DEFAULT_PLACEMENT_TRIALS};
    for (slug, key, gross, consumed, external) in [
        ("vw12_rocket-silo", "steel-plate", 20. / 3., 50., 130. / 3.),
        ("vw14_centrifuge", "steel-plate", 25., 12.5, 0.),
        ("vw15_stack-inserter", "carbon-fiber", 24., 3., 0.),
    ] {
        let (bp, options) = demand_with_trials("wide", slug, DEFAULT_PLACEMENT_TRIALS);
        let budget = measure(&bp.plan, &bp.layout_report, &options);
        assert!(budget.is_minimal(), "{slug}: {budget:?}");
        let rate = |flows: &[(String, f64)]| {
            flows
                .iter()
                .filter(|(k, _)| k == key)
                .map(|p| p.1)
                .sum::<f64>()
        };
        let sum = |output| {
            bp.plan
                .branches
                .iter()
                .map(|b| {
                    rate(if output {
                        &b.item_outputs
                    } else {
                        &b.item_inputs
                    })
                })
                .sum::<f64>()
        };
        assert!((sum(true) - gross).abs() < 1e-7, "{slug}");
        assert!((sum(false) - consumed).abs() < 1e-7, "{slug}");
        assert!(
            (rate(&bp.plan.external_items) - external).abs() < 1e-7,
            "{slug}"
        );
        assert!(
            (rate(&bp.plan.overflow_items) - (gross + external - consumed)).abs() < 1e-7,
            "{slug}"
        );
    }
}

#[cfg(feature = "highs")]
#[test]
fn fluid_ports_and_high_rate_inlets_leave_space_for_perishable_pickups() {
    use metatorio_blueprint::{boundary::measure, dense::DEFAULT_PLACEMENT_TRIALS};
    // Both recipes require the same inputs by volume. Lexical order
    // would put spoilage on the short arm in just one of them.
    for (slug, machines) in [
        ("vaw12_overgrowth-jellynut-soil", 3),
        ("vaw13_overgrowth-yumako-soil", 3),
        ("vaw20_overgrowth-jellynut-soil", 10),
        ("vaw21_overgrowth-yumako-soil", 10),
    ] {
        let (bp, options) = demand_with_trials("wet-assembly", slug, DEFAULT_PLACEMENT_TRIALS);
        let layout = &bp.layout_report;
        assert_eq!(layout.total_machines, machines, "{slug}");
        assert_eq!(layout.additional_machines, 0);
        assert!(layout.unmetered_inputs.is_empty());
        assert!(layout.fluid_ports.iter().any(|p| !p.output));
        assert!(measure(&bp.plan, layout, &options).is_minimal());
    }
}

#[cfg(feature = "highs")]
#[test]
fn constrained_biological_recipe_is_planned_on_its_own_planet() {
    use metatorio_blueprint::{boundary::measure, dense::DEFAULT_PLACEMENT_TRIALS};
    let (bp, options) = demand_with_trials("wide", "vw05_biochamber", DEFAULT_PLACEMENT_TRIALS);
    assert!(bp.plan.branches.iter().any(|b| b.recipe == "biochamber"));
    assert!(measure(&bp.plan, &bp.layout_report, &options).is_minimal());
}

#[cfg(feature = "highs")]
#[test]
fn saturated_circuit_bank_keeps_the_four_external_ports_above_96_machines() {
    use metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS;
    let (bp, options) =
        demand_with_trials("circuit-scale", "vag1000_circuit", DEFAULT_PLACEMENT_TRIALS);
    let layout = &bp.layout_report;
    assert_eq!(
        (layout.total_machines, layout.additional_machines),
        (105, 0)
    );
    assert!(bp.verification.passed);
    let ports = metatorio_blueprint::boundary::measure(&bp.plan, layout, &options);
    assert!(ports.is_minimal());
    assert_eq!(ports.actual_belts, 4);
    let (left, top, right, bottom) = bp.production.bounds;
    let mut poles = 0;
    for (entity, (x, y, w, h)) in bp.production_entities(&options) {
        poles += usize::from(entity.name == options.pole_name);
        assert!(
            x >= left && y >= top && x + w <= right + 1 && y + h <= bottom + 1,
            "{entity:?}"
        );
    }
    assert_eq!(poles, bp.production.poles);
}

#[cfg(feature = "highs")]
#[test]
fn raw_ore_chains_keep_minimal_imports_and_count_after_converging_drops() {
    use metatorio_blueprint::{dense::DEFAULT_PLACEMENT_TRIALS, schema::Direction};
    for (matrix, slug, outputs) in [
        ("ore", "or18_defense", 3),
        ("ore", "or20_smelting", 3),
        ("ore", "or22_logistics", 3),
        ("ore-copper", "oc02_green-circuit", 1),
        ("ore-copper", "oc14_radar", 1),
        ("ore-advanced", "oa13_blue", 1),
    ] {
        let (bp, options) = demand_with_trials(matrix, slug, DEFAULT_PLACEMENT_TRIALS);
        let r = &bp.layout_report;
        assert!(
            metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal(),
            "{slug}"
        );
        assert_eq!(bp.plan.target_outputs.len(), outputs);
        assert!(!bp.plan.external_items.is_empty());
        for (key, _) in &bp.plan.external_items {
            assert!(
                matches!(key.as_str(), "iron-ore" | "coal" | "stone")
                    || matrix != "ore" && key == "copper-ore",
                "{slug}: {key}"
            );
        }
        if slug == "oc02_green-circuit" {
            // A 9x74 layout left large stretches of empty floor between
            // the two furnace banks and the cable and circuit assemblers.
            assert!(r.area() <= 440, "{:?}", r.bounding_box);
            assert_eq!((r.total_machines, r.additional_machines), (22, 0));
        }
        if slug == "oc14_radar" {
            // This fixture used to need 46x24 when every end reserved
            // the next tile. Let future routes improve on the 26x27 fit.
            assert!(r.area() <= 702, "{:?}", r.bounding_box);
        }
        if slug == "or20_smelting" {
            assert!(r.area() <= 396);
            assert_eq!((r.total_machines, r.additional_machines), (32, 0));
            let made = bp
                .plan
                .branches
                .iter()
                .flat_map(|b| &b.item_outputs)
                .filter(|(k, _)| k == "iron-plate")
                .map(|p| p.1)
                .sum::<f64>();
            let used = bp
                .plan
                .branches
                .iter()
                .flat_map(|b| &b.item_inputs)
                .filter(|(k, _)| k == "iron-plate")
                .map(|p| p.1)
                .sum::<f64>();
            assert!(used > 0. && (made - used - 3.75).abs() < 1e-8);
        }
        if slug == "oa13_blue" {
            assert!(r.total_beacons > 0 && !r.beacon_adjustments.is_empty());
            assert_eq!(bp.plan.external_fluids.len(), 2);
        }
        if slug == "or18_defense" {
            let gate = r.export_quota.as_ref().unwrap().gates["grenade"];
            let sensor = bp
                .blueprint
                .entities
                .iter()
                .find(|e| e.entity_number == gate)
                .unwrap();
            assert_eq!(sensor.name, options.effective_belt_spec().belt_name);
            let tile = (
                sensor.position.x.floor() as i32,
                sensor.position.y.floor() as i32,
            );
            for (e, (x, y, _, _)) in bp.production_entities(&options) {
                let reach = if e.name == options.inserter_name {
                    1
                } else if e.name == options.long_inserter_name {
                    2
                } else {
                    continue;
                };
                let (dx, dy) = Direction::from_u8(e.direction.unwrap_or_default())
                    .unwrap()
                    .delta();
                assert_ne!(
                    (x - reach * dx, y - reach * dy),
                    tile,
                    "drop bypasses the counter"
                );
            }
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn two_ingredients_on_one_pickup_cannot_spend_the_same_arm_time_twice() {
    for long_arms in [false, true] {
        check_shared_arm_capacity(long_arms);
    }
}

#[cfg(feature = "highs")]
fn check_shared_arm_capacity(long_arms: bool) {
    let (store, ports) = data();
    let (mut bp, options) = demand_configured("smelting", "sf04_iron", 0, |o| {
        if !long_arms {
            o.long_inserter_name.clear();
        }
    });
    let spec = options.effective_belt_spec();
    let mut changed = 0;
    for e in &mut bp.blueprint.entities {
        if e.name == options.inserter_name || e.name == options.long_inserter_name {
            e.override_stack_size = Some(1);
            changed += 1;
        }
    }
    assert_eq!(changed, 8);
    // One ordinary inserter can serve either 0.6/s stream with a hand
    // size of one. Together they need 1.2 pickups/s, beyond its limit.
    let demand = 0.6 * bp.layout_report.total_machines as f64;
    assert!(demand < spec.items_per_sec / 2.);
    for row in &mut bp.plan.branches {
        for (_, r) in &mut row.item_inputs {
            *r = 0.6 * row.machine_count as f64;
        }
    }
    for (_, r) in &mut bp.plan.external_items {
        *r = demand;
    }
    for p in bp.layout_report.item_ports.iter_mut().filter(|p| !p.output) {
        p.rate = demand;
    }
    let v = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(
        !v.passed
            && v.item_transport_errors
                .iter()
                .any(|e| e.contains("shared input arm")),
        "{v:?}"
    );
}

#[cfg(feature = "highs")]
#[test]
fn a_fourth_ingredient_can_join_a_second_mixed_belt_inside_a_tower_bank() {
    let (bp, options) = demand_with_trials("beacon-scale", "tm24_flying-robot-frame", 0);
    let r = &bp.layout_report;
    assert!(
        bp.plan
            .branches
            .iter()
            .any(|b| b.item_inputs.len() == 4 && b.machine_count > 1 && b.beacon.is_some())
    );
    assert!(r.area() < 8_000, "{:?}", r.bounding_box);
    assert!(metatorio_blueprint::boundary::measure(&bp.plan, r, &options).is_minimal());
}

#[cfg(feature = "highs")]
#[test]
fn split_beacon_banks_account_for_each_receiver_once() {
    let matrix = "beacon-scale";
    let slug = "tm16_engine-unit";
    let (fixed, _) = demand_configured(matrix, slug, 0, |o| o.search.fixed_beacons = true);
    let (bp, options) = demand_with_trials(matrix, slug, 0);
    assert!(fixed.layout_report.beacon_adjustments.is_empty());
    assert_eq!(fixed.plan.target_outputs, bp.plan.target_outputs);
    assert!(bp.layout_report.area() < fixed.layout_report.area());
    assert!(bp.layout_report.total_beacons < fixed.layout_report.total_beacons);
    let mut layout = bp.layout_report.clone();
    let adjusted = layout
        .beacon_adjustments
        .iter()
        .flat_map(|r| &r.receivers)
        .count();
    assert_eq!(receivers::targets(&bp).unwrap().len(), adjusted);
    // Two receivers with the same recipe can have different coverage,
    // but one cannot silently take over the work of another. Preserve
    // both totals while corrupting just their individual service shares.
    let mut unbalanced = layout.clone();
    let row = unbalanced
        .beacon_adjustments
        .iter_mut()
        .find(|a| a.receivers.windows(2).any(|w| w[0].branch == w[1].branch))
        .unwrap();
    let pair = row
        .receivers
        .windows(2)
        .position(|w| w[0].branch == w[1].branch)
        .unwrap();
    let (left, right) = row.receivers.split_at_mut(pair + 1);
    let a = &mut left[pair];
    let b = &mut right[0];
    let delta = a.relative_capacity * 0.01;
    a.relative_capacity -= delta;
    b.relative_capacity += delta;
    let (store, ports) = data();
    let corrupt = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &unbalanced,
        store,
        ports,
    );
    assert!(
        corrupt
            .beacon_count_mismatches
            .iter()
            .any(|s| s.contains("inconsistent"))
    );
    let second = layout
        .beacon_adjustments
        .iter_mut()
        .flat_map(|r| &mut r.receivers)
        .find(|u| u.ordinal == 1)
        .expect("a bank should contain several physical receivers");
    second.ordinal = 0;
    let result = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &layout,
        store,
        ports,
    );
    assert!(!result.beacon_count_mismatches.is_empty());
}

#[cfg(feature = "highs")]
#[test]
fn refinery_can_use_an_unboosted_operating_point_without_losing_a_coproduct() {
    let matrix = "beacon-fluids";
    let slug = "tw05_fractionation";
    let trials = metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS;
    let (fixed, _) = demand_configured(matrix, slug, trials, |o| o.search.fixed_beacons = true);
    let (bp, _) = demand_with_trials(matrix, slug, trials);
    assert!(fixed.layout_report.total_beacons > 0);
    assert_eq!(bp.layout_report.total_beacons, 0);
    let row = &bp.layout_report.beacon_adjustments[0];
    assert_eq!(row.receivers.len(), 1);
    assert_eq!(row.receivers[0].coverage, 0);
    assert!((row.installed - row.required).abs() < 1e-8);
    let old = &fixed.plan.branches[0];
    let new = &bp.plan.branches[0];
    assert!(new.fluid_outputs.len() > 1);
    assert_eq!(old.fluid_inputs, new.fluid_inputs);
    assert_eq!(old.fluid_outputs, new.fluid_outputs);
}

#[cfg(feature = "highs")]
#[test]
fn one_sparse_beacon_serves_five_distinct_operations_in_a_powered_sandbox() {
    let (store, ports) = data();
    let (mut bp, mut options) = demand_with_trials(
        "tower",
        "vt03_lab",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    assert_eq!(bp.layout_report.total_machines, 5);
    assert_eq!(bp.layout_report.total_beacons, 1);
    assert!(bp.layout_report.area() <= 120);
    if !bp.layout_report.underground_terminals.is_empty() {
        let mut undeclared = bp.layout_report.clone();
        undeclared.underground_terminals.clear();
        let check = metatorio_blueprint::verify_generated(
            &bp.blueprint,
            &options,
            &bp.plan,
            &undeclared,
            store,
            ports,
        );
        assert!(!check.passed && !check.unpaired_undergrounds.is_empty());
    }
    assert!(bp.plan.branches.iter().all(|b| {
        b.beacon
            .as_ref()
            .is_some_and(|bc| bc.count_per_machine == 1)
    }));
    let mut broken = bp.blueprint.clone();
    broken.entities.retain(|e| e.name != "beacon");
    let result = metatorio_blueprint::verify_generated(
        &broken,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert_eq!(result.beacon_count_mismatches.len(), 5);

    let catalog = LogisticsCatalog::from_store(store, ports, None);
    options.include_sandbox_io = true;
    metatorio_blueprint::sandbox_io::attach_port_helpers(
        &mut bp.blueprint,
        &mut bp.layout_report,
        &bp.plan,
        store,
        Some(&catalog),
        &options,
    );
    let result = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(result.unpowered_entities.is_empty());
    assert!(result.passed);
}

#[cfg(feature = "highs")]
#[test]
fn slow_batch_pulses_are_bound_to_the_unique_arm_and_secondary_drop() {
    use metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS as TRIALS;
    let (store, ports) = data();
    for (slug, key, arm) in [
        ("vn02_power_hub", "copper-cable", true),
        ("vn04_track", "rail-ramp", true),
        ("vn23_em", "low-density-structure", false),
    ] {
        let (bp, options) = demand_with_trials("network", slug, TRIALS);
        let q = bp.layout_report.export_quota.as_ref().unwrap();
        assert_eq!(q.diversions.contains(key), !arm);
        let mut edited = bp.blueprint.clone();
        let e = edited
            .entities
            .iter_mut()
            .find(|e| e.entity_number == q.gates[key])
            .unwrap();
        assert_eq!(
            e.name == options.inserter_name || e.name == options.long_inserter_name,
            arm
        );
        if arm {
            e.control_behavior.as_mut().unwrap()["circuit_hand_read_mode"] = serde_json::json!(1);
        } else {
            e.control_behavior = None;
        }
        let check = metatorio_blueprint::verify_generated(
            &edited,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(!check.passed && !check.invalid_wires.is_empty(), "{slug}");
    }
}

#[cfg(feature = "highs")]
#[test]
fn mixed_target_rations_its_consumer_without_stopping_the_collector() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "cluster",
        "vk30_recycle",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    let report = &bp.layout_report;
    let q = report.export_quota.as_ref().unwrap();
    let key = "low-density-structure";
    assert!(q.diversions.contains(key));
    let gate = q.gates[key];
    let e = bp
        .blueprint
        .entities
        .iter()
        .find(|e| e.entity_number == gate)
        .unwrap();
    let lane = report
        .item_ports
        .iter()
        .find(|l| l.resource == key)
        .unwrap();
    assert!((lane.rate - 0.06).abs() < 1e-8);
    assert_ne!(
        (e.position.x.floor() as i32, e.position.y.floor() as i32),
        lane.tile()
    );
    let mut flipped = bp.blueprint.clone();
    let priority = flipped
        .entities
        .iter_mut()
        .find(|e| {
            e.name == options.effective_belt_spec().splitter_name
                && e.filter.is_none()
                && e.output_priority.is_some()
        })
        .unwrap();
    priority.output_priority = None;
    let check =
        metatorio_blueprint::verify_generated(&flipped, &options, &bp.plan, report, store, ports);
    assert!(
        !check.passed
            && check
                .item_transport_errors
                .iter()
                .any(|err| err.contains(key))
    );
}

#[cfg(feature = "highs")]
#[test]
fn a_shortfall_inlet_must_yield_to_local_production() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "network",
        "vn14_landfill",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    assert!(bp.plan.external_items.iter().any(|p| p.0 == "stone"));
    assert!(
        metatorio_blueprint::boundary::measure(&bp.plan, &bp.layout_report, &options).is_minimal()
    );
    let mut broken = bp.blueprint.clone();
    let merger = broken
        .entities
        .iter_mut()
        .find(|e| e.input_priority.is_some())
        .unwrap();
    merger.input_priority = None;
    let check = metatorio_blueprint::verify_generated(
        &broken,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(
        !check.passed
            && check
                .item_transport_errors
                .iter()
                .any(|s| s.contains("stone"))
    );
}

#[cfg(feature = "highs")]
#[test]
fn direct_drops_can_share_a_belt_but_still_need_filtered_pickups() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "local",
        "vl06_four_feeds",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    let report = &bp.layout_report;
    let (l, t, r, b) = report.bounding_box;
    assert!((r - l + 1) * (b - t + 1) < 600);
    let mut broken = bp.blueprint.clone();
    let arm = broken
        .entities
        .iter_mut()
        .find(|e| !e.filters.is_empty())
        .unwrap();
    arm.filters[0].name = "scrap".into();
    let check =
        metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, report, store, ports);
    assert!(!check.passed && !check.item_transport_errors.is_empty());
}

#[cfg(feature = "highs")]
#[test]
fn dense_secondary_recyclers_share_drops_and_require_their_pickup_filters() {
    // Pairing every possible drop can lose to shorter independent outlets.
    for (slug, count, paired_area) in [
        ("vl06_four_feeds", 4, 1050),
        ("vl10_five_feeds", 5, 1170),
        ("vl11_six_feeds", 6, 1500),
    ] {
        let (bp, _) = dense_demand("local", slug);
        let (l, t, r, b) = bp.layout_report.bounding_box;
        assert!((r - l + 1) * (b - t + 1) < paired_area, "{slug}");
        let (sizes, _) = recycler_collectors(&bp, false);
        assert_eq!(sizes.iter().sum::<usize>(), count, "{slug}");
    }

    let (store, ports) = data();
    let (bp, options) = dense_demand("local", "vl19_capacitor");
    let pace = bp.layout_report.paced_output.as_ref().unwrap();
    assert_eq!(pace.item, "battery");
    assert!((pace.rate_per_sec - 4. / 75.).abs() < 1e-7);
    let (sizes, taps) = recycler_collectors(&bp, false);
    assert_eq!(sizes, [4]);
    assert_eq!(taps.len(), 4);
    for (item, id) in taps {
        let mut broken = bp.blueprint.clone();
        let arm = broken
            .entities
            .iter_mut()
            .find(|e| e.entity_number == id)
            .unwrap();
        arm.filters[0].name = "scrap".into();
        let check = metatorio_blueprint::verify_generated(
            &broken,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(
            !check.passed && check.item_transport_errors.iter().any(|s| s.contains(item)),
            "{item}: {:?}",
            check.item_transport_errors
        );
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_shared_supplies_pace_the_export_or_the_recovery_feed() {
    use metatorio_blueprint::schema::Direction;
    let (store, ports) = data();
    for (slug, item, rate, period) in [
        ("vk26_water", "offshore-pump", 0.1, 450),
        ("vk30_recycle", "low-density-structure", 0.03, 1500),
    ] {
        let (bp, options) = dense_demand("cluster", slug);
        let report = &bp.layout_report;
        let clock = report.paced_output.as_ref().unwrap();
        assert_eq!(clock.item, item);
        assert!((clock.rate_per_sec - rate).abs() < 1e-8);
        assert_eq!((clock.open_ticks, clock.cycle_ticks), (2, period));
        let verify = |test: &metatorio_blueprint::Blueprint| {
            metatorio_blueprint::verify_generated(test, &options, &bp.plan, report, store, ports)
        };
        let original = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
        assert!(verify(&original).passed);
        let mut broken = original.clone();
        broken
            .wires
            .retain(|w| w[0] != clock.gate && w[2] != clock.gate);
        assert!(!verify(&broken).invalid_wires.is_empty(), "{slug}");

        let lane = report
            .item_ports
            .iter()
            .find(|l| l.resource == item && !l.relief())
            .unwrap();
        let gate = original
            .entities
            .iter()
            .find(|e| e.entity_number == clock.gate)
            .unwrap();
        let tile = (
            gate.position.x.floor() as i32,
            gate.position.y.floor() as i32,
        );
        if slug == "vk26_water" {
            // Both products need pipe. Pace the lighter consumer at its outlet.
            assert_eq!(tile, lane.tile());
            assert!((clock.rate_per_sec - lane.rate).abs() < 1e-8);
        } else {
            // The target itself is also an ingredient. Keep the export open
            // and pace only the internal share after the sorting splitter.
            assert!((lane.rate - 0.06).abs() < 1e-8);
            assert_eq!(gate.direction, Some(Direction::South.as_u8()));
            assert_eq!(tile.1, lane.y + 2);
            let outlet = original
                .entities
                .iter()
                .find(|e| (e.position.x.floor() as i32, e.position.y.floor() as i32) == lane.tile())
                .unwrap();
            assert!(outlet.control_behavior.is_none());
            let mut reversed = original.clone();
            let tap = reversed
                .entities
                .iter_mut()
                .find(|e| {
                    e.name == options.effective_belt_spec().splitter_name
                        && e.position.x == gate.position.x - 1.
                        && e.position.y == f64::from(lane.y + 1)
                })
                .unwrap();
            assert_eq!(tap.output_priority.as_deref(), Some("right"));
            tap.output_priority = Some("left".into());
            assert!(!verify(&reversed).invalid_wires.is_empty());
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_shared_products_only_meter_the_competing_pickup() {
    use metatorio_blueprint::schema::Direction;
    let (bp, _) = dense_demand("network", "vn06_tanker");
    let report = &bp.layout_report;
    let gate = report.paced_output.as_ref().unwrap();
    assert_eq!(gate.item, "storage-tank");
    assert!((gate.rate_per_sec - 0.02).abs() < 1e-8);
    let wagon = report
        .branch_layouts
        .iter()
        .find(|r| r.recipe == "fluid-wagon")
        .unwrap();
    let belt = bp
        .blueprint
        .entities
        .iter()
        .find(|e| e.entity_number == gate.gate)
        .unwrap();
    assert_eq!(belt.direction, Some(Direction::South.as_u8()));
    assert_eq!(belt.position.x.floor() as i32, wagon.x_end + 2);

    // Even a fully busy lab feed cannot exhaust the gear surplus.
    let (bp, _) = dense_demand("local", "vl17_science");
    assert!(bp.layout_report.paced_output.is_none());
    assert!(bp.layout_report.branch_clocks.is_empty());
}

#[cfg(feature = "highs")]
#[test]
fn dense_independent_clocks_each_require_a_feedback_path() {
    let (store, ports) = data();
    let (bp, options) = dense_demand("network", "vn03_station");
    let report = &bp.layout_report;
    let primary = report.paced_output.as_ref().unwrap();
    let [extra] = report.branch_clocks.as_slice() else {
        panic!("expected two competing products to have independent gates");
    };
    assert_ne!(primary.item, extra.item);
    assert_ne!(primary.gate, extra.gate);
    for clock in [primary, extra] {
        let mut broken = bp.blueprint.clone();
        broken
            .wires
            .retain(|w| w[0] != clock.remainder && w[2] != clock.remainder);
        let check = metatorio_blueprint::verify_generated(
            &broken, &options, &bp.plan, report, store, ports,
        );
        assert!(check.invalid_wires.iter().any(|s| s.contains(&clock.item)));
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_relief_cannot_steal_copper_from_the_last_internal_consumer() {
    let (store, ports) = data();
    let mut options = LayoutOptions::default();
    let mut bp = generate_configured("s06_", 1., |o| options = o.clone());

    let lane = bp
        .layout_report
        .item_ports
        .iter()
        .find(|lane| lane.resource == "copper-plate" && lane.relief())
        .unwrap();
    use metatorio_blueprint::schema::Direction;
    assert_eq!(Some(lane.travel()), Some(Direction::North));
    let tap = bp
        .blueprint
        .entities
        .iter_mut()
        .find(|e| {
            e.filter.is_none()
                && e.output_priority.as_deref() == Some("right")
                && e.direction == Some(Direction::East.as_u8())
                && e.position.x.floor() as i32 == lane.x - 2
        })
        .unwrap();
    tap.output_priority = Some("left".into());
    let check = metatorio_blueprint::verify_generated(
        &bp.blueprint,
        &options,
        &bp.plan,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(!check.passed);
}

#[cfg(feature = "highs")]
#[test]
fn cracking_uses_the_right_pipe_and_rejects_a_damaged_control() {
    let (store, ports) = data();
    let mut options = LayoutOptions::default();
    let bp = generate_configured("s19_", 3.5, |o| options = o.clone());
    let controls = &bp.layout_report.fluid_controls;
    let count = bp
        .plan
        .branches
        .iter()
        .filter(|b| b.recipe == "heavy-oil-cracking")
        .map(|b| b.machine_count)
        .sum::<usize>();
    assert!(count > 0);
    assert_eq!(controls.len(), count);
    let verify = |test: &metatorio_blueprint::Blueprint| {
        metatorio_blueprint::verify_generated(
            test,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        )
    };
    let original = metatorio_blueprint::decode_blueprint_string(&bp.blueprint_string).unwrap();
    assert!(verify(&original).passed);
    let mut incomplete = bp.layout_report.clone();
    incomplete.fluid_controls.pop();
    let result = metatorio_blueprint::verify_generated(
        &original,
        &options,
        &bp.plan,
        &incomplete,
        store,
        ports,
    );
    assert!(!result.invalid_wires.is_empty());
    let c = &controls[0];
    assert!(c.reserve_input && c.fluid == "heavy-oil" && c.limit > 0 && c.limit < 100);
    let mut broken = original.clone();
    broken.wires.retain(|w| w[0] != c.gate && w[2] != c.gate);
    assert!(!verify(&broken).invalid_wires.is_empty());
    let mut wrong = original.clone();
    let gate = wrong
        .entities
        .iter_mut()
        .find(|e| e.entity_number == c.gate)
        .unwrap();
    gate.control_behavior.as_mut().unwrap()["circuit_condition"]["comparator"] =
        serde_json::json!("<");
    assert!(!verify(&wrong).invalid_wires.is_empty());
    let mut silent = original;
    let reader = silent
        .entities
        .iter_mut()
        .find(|e| e.entity_number == c.reader)
        .unwrap();
    reader.control_behavior = None;
    assert!(!verify(&silent).invalid_wires.is_empty());
}

#[test]
fn scaling_preserves_the_input_boundary_and_all_target_proportions() {
    for config in build_scenarios() {
        let before = config.targets.clone();
        let items = config.external_items.clone();
        let fluids = config.external_fluids.clone();
        let scaled = scale_scenario(config, 1.5);
        assert_eq!(scaled.targets.len(), before.len());
        assert_eq!(items, scaled.external_items);
        assert_eq!(fluids, scaled.external_fluids);
        for (target, (name, rate)) in scaled.targets.iter().zip(before) {
            assert_eq!(*target, (name, rate * 1.5));
        }
    }
}

fn test_case() -> ScenarioMetrics {
    ScenarioMetrics {
        slug: "test".into(),
        planet: "nauvis".into(),
        static_verify_passed: true,
        ..Default::default()
    }
}

#[test]
fn comparison_only_scores_active_matching_cases() {
    let mut baseline = test_case();
    baseline.clean_area = 100;
    let mut current = baseline.clone();
    current.clean_area = 75;
    let mut decoy = current.clone();
    decoy.slug = "other".to_owned();
    let old = std::slice::from_ref(&baseline);
    let run = std::slice::from_ref(&current);
    assert_eq!(comparison::print(old, run), Ok((100, 75)));
    assert!(comparison::print(old, std::slice::from_ref(&decoy)).is_err());
    assert!(comparison::print(&[baseline.clone(), baseline.clone()], run).is_err());
    let mut skipped = baseline.clone();
    skipped.skipped_cold_start = true;
    assert!(comparison::print(std::slice::from_ref(&skipped), run).is_err());
    assert!(comparison::print(old, &[skipped]).is_err());
    current.clean_area = 0;
    assert!(comparison::print(old, &[current]).is_err());
}

#[test]
fn capped_sources_must_match_the_solved_boundary_and_real_tiles() {
    let key = "item:plate@rare".to_string();
    let plan = vec![(key.clone(), 6.)];
    let mut ports = Vec::new();
    let mut readings = Vec::new();
    for (x, rate) in [(0, 4.), (2, 2.)] {
        ports.push(sandbox_io::SandboxSource {
            x,
            y: 0,
            resource: key.clone(),
            temperature: None,
            rate,
        });
        readings.push(SupplySample {
            x,
            y: 0,
            resource: key.clone(),
            rate_limit: rate * 0.75,
            supplied: rate * 45.,
        });
    }
    let check = |samples: &[SupplySample]| supply_matches(&plan, &ports, samples, 0.75, 60.);
    assert!(check(&readings));
    assert!(!check(&readings[..1]));
    readings[1].supplied += 1.;
    assert!(!check(&readings));
    readings[1].supplied = 0.;
    readings[1].x = 0;
    assert!(!check(&readings));
    readings[1].x = 2;
    readings[0].resource = "item:plate".into();
    assert!(!check(&readings));
}

#[test]
fn incomplete_suites_do_not_go_green() {
    let mut cases = [test_case()];
    assert!(suite_errors(&cases, true).is_empty());
    assert!(!suite_errors(&cases, false).is_empty());
    cases[0].static_verify_passed = false;
    assert!(!suite_errors(&cases, true).is_empty());
    cases[0].skipped_cold_start = true;
    assert!(!suite_errors(&cases, true).is_empty());
    assert!(!suite_errors(&[], false).is_empty());
    assert!(suite_errors(&[cases[0].clone(), test_case()], true).is_empty());
}

#[test]
fn a_passing_mean_can_hide_a_stall_and_the_short_tail_is_not_a_full_window() {
    let mut opt = SuiteOptions {
        window_ticks: 60,
        sustain_ticks: 270,
        ..Default::default()
    };
    let key = "plate@normal";
    let mut samples =
        [(60, 25), (120, 25), (180, 31), (240, 50), (270, 51)].map(|(ticks, n)| DeliverySample {
            ticks,
            cumulative: BTreeMap::from([(key.into(), n as f64)]),
        });
    let w = sustained_windows(key, 10., &samples, 51., &opt)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            w.full_windows,
            w.windows_below_min,
            w.longest_shortfall_windows
        ),
        (4, 2, 2)
    );
    assert_eq!((w.worst_ratio, w.worst_end_tick), (0., 120));
    assert_eq!(w.first_shortfall_end_tick, Some(120));
    assert_eq!(w.last_shortfall_end_tick, Some(180));
    assert_eq!(w.periods.len(), 1);
    let p = &w.periods[0];
    assert_eq!(
        (p.delivered, p.full_windows, p.windows_below_min),
        (51., 4, 2)
    );
    assert_eq!(p.end_active_tick - p.start_active_tick, 270);
    assert!((p.delivered_rate - 51. * 60. / 270.).abs() < 1e-8);
    assert!(sustained_windows(key, 10., &samples, 52., &opt).is_err());
    assert!(sustained_windows("plate@rare", 10., &samples, 51., &opt).is_err());
    assert!(sustained_windows(key, 10., &samples[..4], 50., &opt).is_err());
    samples[2].cumulative.insert(key.into(), 13.);
    assert!(sustained_windows(key, 10., &samples, 51., &opt).is_err());
    samples[0].ticks = 30;
    opt.sustain_ticks = 30;
    assert!(
        sustained_windows(key, 10., &samples[..1], 25., &opt)
            .unwrap()
            .is_none()
    );
}

#[test]
fn machine_diagnostics_visit_every_phase_once_and_never_count_release() {
    let cycle = STATUS_PERIOD * STATUS_PERIOD;
    assert!(!regular_status_tick(0));
    let mut seen = vec![false; STATUS_PERIOD as usize];
    for block in 0..STATUS_PERIOD {
        let mut times =
            (1..=STATUS_PERIOD).filter(|t| regular_status_tick(block * STATUS_PERIOD + t));
        let t = times.next().unwrap();
        assert!(times.next().is_none());
        assert!(!std::mem::replace(&mut seen[(t - 1) as usize], true));
        assert!(regular_status_tick(block * STATUS_PERIOD + t + cycle));
    }
    assert!(seen.into_iter().all(std::convert::identity));
}

#[test]
fn status_times_are_sampled_after_release_and_can_bracket_separate_stalls() {
    let opt = SuiteOptions {
        warmup_ticks: 30,
        window_ticks: 200,
        sustain_ticks: 311,
        ..Default::default()
    };
    // After warmup: rotating samples at 120, 373, 446, 699. Extra samples
    // at 230 and 430 for the two gates and at the partial tail at 741.
    let legacy = serde_json::json!({
        "machine": "assembler", "recipe": "part", "x": 1., "y": 2.,
        "observed": 7, "crafted": 1, "shortages": {},
        "statuses": {"working": 4, "full_output": 2, "no_ingredients": 1}
    });
    let mut m: MachineSample = serde_json::from_value(legacy).unwrap();
    assert!(m.status_ticks.is_empty()); // Archived reports still load.
    m.status_ticks = BTreeMap::from([
        ("working".into(), [120, 699]),
        ("full_output".into(), [230, 741]),
        ("no_ingredients".into(), [430, 430]),
    ]);
    assert!(m.valid_statuses(&opt));
    // No extra end-of-run sample when finish coincides with the second gate.
    let short = SuiteOptions {
        sustain_ticks: 0,
        ..opt.clone()
    };
    let mut early = m.clone();
    early.observed = 4;
    early.statuses.insert("working".into(), 2);
    early.status_ticks.insert("working".into(), [120, 373]);
    early.statuses.insert("full_output".into(), 1);
    early.status_ticks.insert("full_output".into(), [230, 230]);
    assert!(early.valid_statuses(&short));
    assert!(!early.valid_statuses(&opt));
    // The first gate is exactly the first rotating sample, the second is
    // inside the same block. A partial third block can contribute no sample.
    let overlap = SuiteOptions {
        window_ticks: 90,
        sustain_ticks: 182,
        ..opt.clone()
    };
    early.status_ticks.insert("full_output".into(), [210, 210]);
    early
        .status_ticks
        .insert("no_ingredients".into(), [392, 392]);
    assert!(early.valid_statuses(&overlap));
    for invalid in [
        [210, 741],
        [30, 741],
        [220, 741],
        [230, 742],
        [430, 230],
        [230, 230],
    ] {
        m.status_ticks.insert("full_output".into(), invalid);
        assert!(!m.valid_statuses(&opt));
    }
    m.status_ticks.remove("full_output");
    assert!(!m.valid_statuses(&opt));
}

#[test]
fn operating_hours_retain_both_a_long_dip_and_the_recovery() {
    const MINUTE: u32 = 3600;
    let opt = SuiteOptions {
        warmup_ticks: 18 * MINUTE,
        window_ticks: 2 * MINUTE,
        sustain_ticks: (300 - 22) * MINUTE,
        ..Default::default()
    };
    let mut n = 0;
    let samples: Vec<_> = (24..=300)
        .step_by(2)
        .map(|minute| {
            // Deliberately underdeliver for one hour. Extending the run
            // recovers the overall mean, but cannot erase this period.
            n += if (62..=120).contains(&minute) {
                212
            } else {
                240
            };
            DeliverySample {
                ticks: (minute - 22) * MINUTE,
                cumulative: BTreeMap::from([("x".into(), n as f64)]),
            }
        })
        .collect();
    let w = sustained_windows("x", 2., &samples, n as f64, &opt)
        .unwrap()
        .unwrap();
    assert!(n as f64 * 60. / f64::from(opt.sustain_ticks) > 2. * opt.min_ratio);
    assert_eq!(w.first_shortfall_end_tick, Some(40 * MINUTE));
    assert_eq!(w.last_shortfall_end_tick, Some(98 * MINUTE));
    assert_eq!(w.periods.len(), 5);
    assert_eq!(w.periods.iter().map(|p| p.delivered).sum::<f64>(), n as f64);
    for (i, p) in w.periods.iter().enumerate() {
        assert_eq!(p.start_active_tick, (i as u32 * 60).max(22) * MINUTE);
        assert_eq!(p.end_active_tick, (i as u32 + 1) * 60 * MINUTE);
        assert_eq!(p.full_windows, if i == 0 { 19 } else { 30 });
        assert_eq!(p.windows_below_min, if i == 1 { 30 } else { 0 });
        assert_eq!(
            p.delivered,
            match i {
                0 => 4560.,
                1 => 6360.,
                _ => 7200.,
            }
        );
        assert_eq!(p.ratio < opt.min_ratio, i == 1);
    }
}

#[test]
fn an_unobserved_hour_boundary_never_splits_a_delivery() {
    let opt = SuiteOptions {
        warmup_ticks: 216_000 - 150,
        window_ticks: 60,
        sustain_ticks: 90,
        ..Default::default()
    };
    let samples = [(60, 12), (90, 17)].map(|(ticks, n)| DeliverySample {
        ticks,
        cumulative: BTreeMap::from([("x".into(), n as f64)]),
    });
    let w = sustained_windows("x", 10., &samples, 17., &opt)
        .unwrap()
        .unwrap();
    assert_eq!(w.periods.len(), 2);
    assert_eq!(
        (w.first_shortfall_end_tick, w.last_shortfall_end_tick),
        (None, None)
    );
    let a = &w.periods[0];
    let b = &w.periods[1];
    assert_eq!(
        (a.start_active_tick, a.end_active_tick, a.delivered),
        (215_970, 216_030, 12.)
    );
    assert_eq!(
        (b.start_active_tick, b.end_active_tick, b.delivered),
        (216_030, 216_060, 5.)
    );
    assert_eq!((b.full_windows, b.windows_below_min), (0, 0));
    // Older reports have neither periods nor shortfall start/end ticks.
    let old:SustainedWindows=serde_json::from_str(r#"{"full_windows":1,"windows_below_min":0,"longest_shortfall_windows":0,"worst_ratio":1.2,"worst_end_tick":60}"#).unwrap();
    assert!(old.periods.is_empty());
}

#[test]
fn invalid_measurement_parameters_cannot_bypass_the_threshold() {
    let mut options = SuiteOptions {
        warmup_ticks: 10,
        window_ticks: 10,
        min_ratio: 0.95,
        ..Default::default()
    };
    assert!(options.validate().is_ok());
    for factor in [0., -1., f64::NAN, f64::INFINITY] {
        options.rate_scale = unit_scale();
        options.input_scale = Some(factor);
        assert!(options.validate().is_err());
        options.input_scale = None;
        options.rate_scale = factor;
        assert!(options.validate().is_err());
    }
    options.rate_scale = unit_scale();
    options.sustain_ticks = u32::MAX;
    assert!(options.validate().is_err());
    options.sustain_ticks = 0;
    options.window_ticks = u32::MAX;
    assert!(options.validate().is_err());
    options.window_ticks = 0;
    assert!(options.validate().is_err());
    options.window_ticks = 600;
    for threshold in [f64::NAN, f64::INFINITY, 0.0, -0.05] {
        options.min_ratio = threshold;
        assert!(options.validate().is_err());
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_stacked_banks_meet_each_materials_minimum_from_ore_to_six_targets() {
    use metatorio_blueprint::schema::Direction;
    let (store, ports) = data();
    for (slug, belts, area) in [
        ("h01_", 4, 2000),
        ("h02_", 4, 4200),
        ("h03_", 11, 8500),
        ("h04_", 5, 7200),
        ("h05_", 12, 22000),
        ("h06_", 7, 15000),
        ("h07_", 27, 60000),
    ] {
        let mut options = LayoutOptions::default();
        let mut bp = generate_using(slug, 1., |o| options = o.clone(), Some(1));
        let r = &bp.layout_report;
        let check = metatorio_blueprint::boundary::measure(&bp.plan, r, &options);
        assert!(check.is_minimal(), "{slug}: {check:?}");
        assert_eq!(check.actual_belts, belts);
        let (x, y, w, h) = r.bounding_box;
        assert!(
            (w - x + 1) * (h - y + 1) < area,
            "{slug}: {:?}",
            r.bounding_box
        );
        assert!(
            bp.verification.arm_rate_gaps.is_empty(),
            "{slug}: {:?}",
            bp.verification.arm_rate_gaps
        );
        assert!(r.total_beacons > 0);
        if slug != "h07_" {
            continue;
        }
        assert_eq!(check.items.iter().filter(|i| i.output).count(), 6);
        assert_eq!(check.input_ports, 23);
        assert_eq!(check.output_ports, 6);
        assert!(r.total_machines < 550);
        // Probe an actual supply on each occupied face. A free placement
        // is allowed to reserve an entire side for finished goods.
        let mut supplies = vec![];
        for side in [
            Direction::North,
            Direction::East,
            Direction::South,
            Direction::West,
        ] {
            if let Some(port) = r.item_ports.iter().find(|p| !p.output && p.side == side) {
                let (dx, dy) = side.delta();
                supplies.push((port.x + dx, port.y + dy));
            }
        }
        assert!(!supplies.is_empty());
        let catalog = LogisticsCatalog::from_store(store, ports, None);
        options.include_sandbox_io = true;
        options.include_port_labels = true;
        let drains = metatorio_blueprint::sandbox_io::attach_port_helpers(
            &mut bp.blueprint,
            &mut bp.layout_report,
            &bp.plan,
            store,
            Some(&catalog),
            &options,
        );
        assert_eq!(drains.iter().filter(|d| d.target).count(), 6);
        let verify = |blueprint: &metatorio_blueprint::Blueprint| {
            metatorio_blueprint::verify_generated(
                blueprint,
                &options,
                &bp.plan,
                &bp.layout_report,
                store,
                ports,
            )
        };
        let check = verify(&bp.blueprint);
        assert!(check.passed, "{check:?}");
        for (x, y) in supplies {
            let index = bp
                .blueprint
                .entities
                .iter()
                .position(|e| {
                    e.position.x == f64::from(x) + 0.5 && e.position.y == f64::from(y) + 0.5
                })
                .expect("each inlet needs a connecting belt in the sandbox");
            let belt = bp.blueprint.entities.remove(index);
            assert_eq!(belt.name, options.effective_belt_spec().belt_name);
            assert!(
                !verify(&bp.blueprint).passed,
                "disconnected input at {x},{y}"
            );
            bp.blueprint.entities.insert(index, belt);
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn dense_stack_height_accounts_for_hand_override_and_research() {
    // Even one item per swing is fast enough for a slow science machine.
    // Its output still cannot supply a four-high belt stack in one swing.
    let mut options = LayoutOptions::default();
    let mut bp = generate_configured("d04_", 1., |o| {
        o.belt_stack_size = 4;
        o.output_inserter_name = Some("stack-inserter".into());
        o.belt_spec = Some(BeltSpec::from_tier(o.belt_tier).with_stack_size(4));
        options = o.clone();
    });

    let (store, ports) = data();
    let verify = |blueprint: &metatorio_blueprint::Blueprint, options: &LayoutOptions| {
        metatorio_blueprint::verify_generated(
            blueprint,
            options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        )
    };
    let mut unresearched = options.clone();
    unresearched.tech_bonuses.belt_stack_size_bonus = 0;
    let result = verify(&bp.blueprint, &unresearched);
    assert!(
        !result.passed
            && result
                .item_transport_errors
                .iter()
                .any(|e| e.contains("exceeds researched maximum")),
        "{result:?}"
    );

    let arm = bp
        .blueprint
        .entities
        .iter_mut()
        .find(|e| e.name == "stack-inserter")
        .unwrap();
    arm.override_stack_size = Some(1);
    let result = verify(&bp.blueprint, &options);
    assert!(result.arm_rate_gaps.is_empty());
    assert!(
        !result.passed
            && result
                .item_transport_errors
                .iter()
                .any(|e| e.contains("at most 1 per stack")),
        "{result:?}"
    );
}

#[test]
#[ignore = "requires a standalone Lua interpreter on PATH"]
fn dense_trace_direct_handoff_counts_each_endpoint_at_its_own_tick() {
    use std::io::Write;
    use std::process::Stdio;

    // Exercise the actual game script with just the LuaEntity properties
    // it observes. Keep Factorio and its global event hooks out of the test.
    let script = include_str!("control.lua");
    let start = script.find("local function trace_inserters(").unwrap();
    let end = script.find("local function finalize_run(").unwrap();
    let fixture = r#"
        local a, b = {valid=true, unit_number=1}, {valid=true, unit_number=2}
        local hand = {valid_for_read=false, name="wire", quality={name="epic"}}
        local arm = {pickup_target=a, drop_target=b, held_stack=hand}
        game = {surfaces={lab={find_entities_filtered=function() return {arm} end}}}
        local run = {surface_name="lab", monitored={a,b}, diagnostics={{},{}}}
        trace_inserters(run, true, false)
        local src, dst = run.diagnostics[1].arm_flow, run.diagnostics[2].arm_flow
        assert(#run.arms==1 and src.inputs==0 and src.outputs==1)
        assert(dst.inputs==1 and dst.outputs==0)
        hand.valid_for_read, hand.count = true, 4
        trace_inserters(run, false, false)
        trace_inserters(run, false, false)
        hand.count = 2
        trace_inserters(run, false, true)
        hand.valid_for_read = false
        trace_inserters(run, false, true)
        assert(src.out_w1["wire@epic"]==4 and next(src.out_w2)==nil)
        assert(dst.in_w2["wire@epic"]==4 and next(dst.in_w1)==nil)
    "#;
    let mut lua = std::process::Command::new("lua")
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = lua.stdin.take().unwrap();
    input.write_all(script[start..end].as_bytes()).unwrap();
    input.write_all(fixture.as_bytes()).unwrap();
    drop(input);
    assert!(lua.wait().unwrap().success());
}

#[cfg(feature = "highs")]
#[test]
fn stacked_discharge_needs_a_real_inventory_and_exclusive_full_hand_filters() {
    let (store, ports) = data();
    // Same recipe and logistics. With an unreadable machine inventory
    // the full-hand filters must read an independent buffer instead.
    let unreadable = {
        let mut dump = environment::read_json(Path::new(DEFAULT_DUMP)).unwrap();
        dump["furnace"]["recycler"]["circuit_connector"] = serde_json::Value::Null;
        FluidPortRegistry::from_raw_dump(&dump)
    };
    for (kind, ports, buffered) in [
        ("gear", ports, false),
        ("bulk", &unreadable, true),
        ("bulk", ports, false),
    ] {
        let (bp, options) = demand_using(
            &format!("sort-{kind}"),
            &format!("stacked-{kind}"),
            0,
            |_| {},
            ports,
        );
        let layout = &bp.layout_report;
        let b = &bp.blueprint;
        let receivers = layout.total_machines;
        let arms = b
            .entities
            .iter()
            .filter(|e| {
                e.control_behavior
                    .as_ref()
                    .is_some_and(|v| v["circuit_set_filters"] == true)
            })
            .collect::<Vec<_>>();
        assert_eq!(arms.len(), if buffered { 3 * receivers } else { receivers });
        assert!(
            arms.iter()
                .all(|arm| arm.use_filters == Some(true) && arm.override_stack_size == Some(16))
        );
        assert!(metatorio_blueprint::boundary::measure(&bp.plan, layout, &options).is_minimal());
        let containers = b
            .entities
            .iter()
            .filter(|e| e.name.ends_with("-chest"))
            .count();
        assert_eq!(containers, if buffered { receivers } else { 0 });
        if buffered {
            // The straight hand drops on the perpendicular collector,
            // the two outboard hands side-load its other lane.
            let landings = arms
                .iter()
                .filter(|a| a.direction == Some(12))
                .filter(|a| {
                    b.entities.iter().any(|e| {
                        e.position.x == a.position.x + 1.
                            && e.position.y == a.position.y
                            && matches!(e.direction, Some(0 | 8))
                            && e.name == "turbo-transport-belt"
                    })
                })
                .count();
            assert_eq!(landings, receivers);
        } else if kind == "bulk" {
            let (l, t, r, b) = layout.bounding_box;
            assert!((r - l + 1) * (b - t + 1) <= 6500);
            // Reject even a single missing result-inventory connection.
            let v = metatorio_blueprint::verify_generated(
                &bp.blueprint,
                &options,
                &bp.plan,
                layout,
                store,
                &unreadable,
            );
            assert!(!v.passed);
        }
        if kind == "bulk" {
            assert!(receivers >= 300);
            assert_eq!(layout.item_ports.iter().filter(|p| !p.output).count(), 4);
            assert_eq!(layout.item_ports.iter().filter(|p| p.output).count(), 12);
        }
        let arm = arms[0].entity_number;
        let check = |broken: &metatorio_blueprint::Blueprint| {
            let v = metatorio_blueprint::verify_generated(
                broken, &options, &bp.plan, layout, store, ports,
            );
            assert!(
                !v.passed
                    && v.item_transport_errors
                        .iter()
                        .any(|e| e.contains("controlled discharge")),
                "{kind} {v:?}"
            );
        };
        for pin in [1, 2] {
            let mut cut = b.clone();
            cut.wires.retain(|w| w[0] != arm || w[1] != pin);
            check(&cut);
        }
        let mut early = b.clone();
        let bias = b.wires.iter().find(|w| w[0] == arm && w[1] == 2).unwrap()[2];
        let logic = early
            .entities
            .iter_mut()
            .find(|e| e.entity_number == bias)
            .unwrap()
            .control_behavior
            .as_mut()
            .unwrap();
        let filters = logic["sections"]["sections"][0]["filters"]
            .as_array_mut()
            .unwrap();
        let own = filters.iter_mut().find(|f| f["count"] == -15).unwrap();
        own["count"] = serde_json::json!(-14);
        check(&early);
    }
}

#[cfg(feature = "highs")]
#[test]
fn partial_recovery_yields_to_closed_channels_in_a_stacked_scrap_plant() {
    let (bp, options) = demand_with_trials("sort-science", "pink10k-4", 0);
    let layout = &bp.layout_report;
    assert_eq!(bp.plan.target_outputs.len(), 1);
    assert!((bp.plan.target_outputs[0].1 * 60. - 10000.).abs() < 1e-6);
    assert!(metatorio_blueprint::boundary::measure(&bp.plan, layout, &options).is_minimal());
    // Four zero-demand reliefs still need real, drainable exits.
    assert_eq!(layout.item_ports.iter().filter(|p| p.rate > 0.).count(), 20);
    assert_eq!(layout.item_ports.iter().filter(|p| p.rate == 0.).count(), 4);
    // The partial gear-recovery bank can accept almost five times
    // its allocation. If it wins the iron merge, the preceding mixed
    // collectors cannot drain their gear lanes at the design rate.
    assert!(bp.blueprint.entities.iter().any(|e| {
        e.name.ends_with("splitter")
            && e.input_priority.as_deref() == Some("left")
            && e.output_priority.as_deref() == Some("left")
    }));
}

#[cfg(feature = "highs")]
#[test]
fn quality_discharge_distinguishes_normal_from_any_quality() {
    let (store, ports) = data();
    for prefix in ["x12_", "x13_"] {
        let cfg = recovery::scenarios()
            .into_iter()
            .find(|c| c.slug.starts_with(prefix))
            .unwrap();
        let options = layout_options(&cfg, &LogisticsCatalog::from_store(store, ports, None));
        let mut bp = generate_case(prefix);
        let targets = bp
            .layout_report
            .item_ports
            .iter()
            .filter(|p| p.output)
            .map(|p| p.resource.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            targets,
            std::collections::BTreeSet::from([
                "iron-plate",
                "iron-plate@uncommon",
                "iron-plate@rare",
                "iron-plate@epic",
                "iron-plate@legendary",
            ])
        );
        let b = &mut bp.blueprint;
        let mut filters = 0;
        for e in &b.entities {
            if e.filter.is_some() {
                let v = serde_json::to_value(e).unwrap();
                assert!(v["filter"]["quality"].is_string());
                assert_eq!(v["filter"]["comparator"], "=");
                filters += 1;
            }
        }
        assert_eq!(filters, 4);
        if prefix == "x13_" {
            let receivers = bp.layout_report.total_machines;
            assert!(receivers > 1);
            assert_eq!(
                b.entities
                    .iter()
                    .filter(|e| e.name == "steel-chest")
                    .count(),
                receivers
            );
            assert_eq!(
                b.entities
                    .iter()
                    .filter(|e| e
                        .control_behavior
                        .as_ref()
                        .is_some_and(|v| v["circuit_set_filters"] == true))
                    .count(),
                3 * receivers
            );
        }
        // One grade leaves via the unsorted tail. The direct drop
        // filters normal first, the buffered bank filters it last by
        // exclusion. A wildcard on the first splitter breaks both.
        let first = b
            .entities
            .iter_mut()
            .find_map(|e| e.filter.as_mut())
            .unwrap();
        if prefix == "x12_" {
            assert_eq!(first.quality.as_deref(), Some("normal"));
        }
        first.quality = None;
        let v = metatorio_blueprint::verify_generated(
            b,
            &options,
            &bp.plan,
            &bp.layout_report,
            store,
            ports,
        );
        assert!(!v.passed, "{prefix} a wildcard accepts other grades");
    }
}

#[cfg(feature = "highs")]
#[test]
fn stacked_collectors_share_full_hands_without_changing_signal_ownership() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "sort-bulk",
        "stacked-bulk",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    let l = &bp.layout_report;
    assert!(metatorio_blueprint::boundary::measure(&bp.plan, l, &options).is_minimal());
    assert!(l.area() < 30_000, "{:?}", l.bounding_box);
    let hands: Vec<_> = bp
        .blueprint
        .entities
        .iter()
        .filter(|e| {
            e.control_behavior
                .as_ref()
                .is_some_and(|c| c["circuit_set_filters"] == true)
        })
        .collect();
    assert_eq!(hands.len(), l.total_machines);
    assert!(
        hands
            .iter()
            .all(|h| h.use_filters == Some(true) && h.override_stack_size == Some(16))
    );
    let hand = hands[0].entity_number;
    let selector = bp
        .blueprint
        .wires
        .iter()
        .find(|w| w[0] == hand && w[1] == 2)
        .unwrap()[2];
    let mut cut = bp.blueprint.clone();
    cut.wires.retain(|w| w[0] != hand || w[1] != 1);
    let mut mixed = bp.blueprint.clone();
    let control = mixed
        .entities
        .iter_mut()
        .find(|e| e.entity_number == selector)
        .unwrap()
        .control_behavior
        .as_mut()
        .unwrap();
    let owned = control["sections"]["sections"][0]["filters"]
        .as_array_mut()
        .unwrap();
    assert!(owned.iter().filter(|f| f["count"] == -15).count() > 1);
    owned.pop();
    for broken in [cut, mixed] {
        let check =
            metatorio_blueprint::verify_generated(&broken, &options, &bp.plan, l, store, ports);
        assert!(!check.passed && !check.item_transport_errors.is_empty());
    }
}

#[cfg(feature = "highs")]
#[test]
fn strict_recovery_keeps_real_closed_receivers_and_no_surplus_outlet() {
    let (store, ports) = data();
    let (bp, options) = demand_with_trials(
        "sort-closed",
        "pink10k-4",
        metatorio_blueprint::dense::DEFAULT_PLACEMENT_TRIALS,
    );
    let l = &bp.layout_report;
    assert!(bp.plan.overflow_items.is_empty() && bp.plan.overflow_fluids.is_empty());
    assert!(metatorio_blueprint::boundary::measure(&bp.plan, l, &options).is_minimal());
    assert_eq!(l.item_ports.len(), 8);
    assert_eq!(l.item_ports.iter().filter(|p| p.output).count(), 1);
    assert!(
        l.item_ports
            .iter()
            .all(|p| !p.relief() && (!p.output || p.resource == "electromagnetic-science-pack"))
    );
    // Include the disposal pairs, fluid production and both rows of
    // collectors. Keeping all dry consumers on one side used >64k tiles.
    assert!(l.area() < 60_000, "{:?}", l.bounding_box);
    assert!(!l.recovery_loops.is_empty());
    assert_eq!(
        l.total_machines,
        bp.plan
            .branches
            .iter()
            .map(|b| b.machine_count)
            .sum::<usize>()
            + 2 * l.recovery_loops.len()
    );
    let q = &l.recovery_loops[0];
    let reject = |b: &metatorio_blueprint::schema::Blueprint,
                  layout: &metatorio_blueprint::LayoutReport| {
        let v = metatorio_blueprint::verify_generated(b, &options, &bp.plan, layout, store, ports);
        assert!(!v.passed);
    };
    let mut cut = bp.blueprint.clone();
    cut.wires.retain(|w| w[0] != q.feed && w[2] != q.feed);
    reject(&cut, l);
    let mut wrong = bp.blueprint.clone();
    wrong
        .entities
        .iter_mut()
        .find(|z| z.entity_number == q.units[0])
        .unwrap()
        .direction = Some(0);
    reject(&wrong, l);
    let mut wrong = l.clone();
    wrong.recovery_loops[0].item = bp.plan.target_outputs[0].0.clone();
    reject(&bp.blueprint, &wrong);
    let mut early = bp.blueprint.clone();
    early
        .entities
        .iter_mut()
        .find(|z| z.entity_number == q.feed)
        .unwrap()
        .control_behavior = None;
    reject(&early, l);
    let mut reversed = bp.blueprint.clone();
    for e in &mut reversed.entities {
        if e.name.ends_with("splitter") && e.filter.is_none() {
            e.output_priority = None;
        }
    }
    reject(&reversed, l);
}
