//! Negative controls as well as happy paths: a disconnected or misclassified
//! factory can still be a perfectly good Factorio blueprint string.
use std::sync::OnceLock;

use metatorio_core::{DualVar, GameState, IdWithQuality, Mechanic, RecipeMechanic};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    document::{FactoryDocument, FlowTarget, MechanicEntry, TargetExpression, TargetTerm},
    solve::{FlowBalance, MechanicSolution, SolveStatus},
};

use crate::{FluidPortRegistry, LayoutOptions, build_factory_blueprint};

fn data() -> &'static (PrototypeStore, FluidPortRegistry) {
    static DATA: OnceLock<(PrototypeStore, FluidPortRegistry)> = OnceLock::new();
    DATA.get_or_init(super::load_test_dump_store_and_ports)
}

fn item(name: &str) -> DualVar {
    DualVar::Item(IdWithQuality::new(name, "normal"))
}

fn solved(recipes: &[(&str, &str, f64)]) -> (FactoryDocument, SolveStatus) {
    let mut doc = FactoryDocument::default();
    let mut mechanics = Vec::new();
    for (i, &(recipe, machine, amount)) in recipes.iter().enumerate() {
        let mut entry = MechanicEntry::default();
        entry.id.0 = i as u64 + 1;
        entry.mechanic = Mechanic::Recipe(RecipeMechanic {
            machine: IdWithQuality::new(machine, "normal"),
            recipe: IdWithQuality::new(recipe, "normal"),
            ..Default::default()
        });
        mechanics.push(MechanicSolution {
            mechanic: entry.id,
            amount,
            rate: amount,
            cost: 0.0,
            scale: 1.0,
            is_virtual: false,
        });
        doc.mechanics.push(entry);
    }
    (
        doc,
        SolveStatus::Solved {
            cost: 0.0,
            flows: vec![],
            mechanics,
        },
    )
}

fn expression(terms: &[(&str, f64)], constant: f64) -> TargetExpression {
    TargetExpression {
        constant,
        terms: terms
            .iter()
            .map(|&(name, coefficient)| TargetTerm {
                flow: item(name),
                coefficient,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn equivalent_goals_use_the_same_export_even_in_strict_mode() {
    let (store, ports) = data();
    let (mut factory, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.0)]);
    let opts = LayoutOptions::default();
    let build = |doc: &FactoryDocument| {
        build_factory_blueprint(doc, &status, store, ports, &GameState::default(), &opts).unwrap()
    };
    for strict in [false, true] {
        factory.strict_sink = strict;
        factory.target_expressions.clear();
        factory.targets = vec![FlowTarget {
            flow: item("iron-gear-wheel"),
            amount: 2.5,
            ..Default::default()
        }];
        let plain = build(&factory);
        assert!(plain.verification.passed);
        factory.targets.clear();
        factory.target_expressions = vec![expression(&[("iron-gear-wheel", 1.0)], 2.5)];
        let expr = build(&factory);
        assert_eq!(expr.plan.target_outputs, plain.plan.target_outputs);
        assert!(expr.plan.overflow_items.is_empty());
        assert!(expr.verification.passed, "{:?}", expr.verification);
    }
}

#[test]
fn expression_exports_are_realized_net_flows_not_rhs_or_ruiz_rates() {
    let (store, ports) = data();
    let (mut factory, mut status) = solved(&[
        ("iron-gear-wheel", "assembling-machine-3", 1.0),
        ("automation-science-pack", "assembling-machine-3", 2.0),
    ]);
    let goals = [("iron-gear-wheel", 2.0), ("automation-science-pack", 0.5)];
    if let SolveStatus::Solved { flows, .. } = &mut status {
        *flows = goals
            .iter()
            .map(|&(name, amount)| FlowBalance {
                flow: item(name),
                amount,
                scale: 0.25,
                rate: amount / 0.25,
            })
            .collect();
    }
    factory.target_expressions = vec![
        expression(
            &[("iron-gear-wheel", 3.0), ("automation-science-pack", 2.0)],
            7.0,
        ),
        expression(
            &[("iron-gear-wheel", 1.0), ("automation-science-pack", -1.0)],
            1.5,
        ),
    ];
    let built = build_factory_blueprint(
        &factory,
        &status,
        store,
        ports,
        &GameState::default(),
        &LayoutOptions::default(),
    )
    .unwrap();
    assert_eq!(built.plan.target_outputs.len(), 2);
    for (name, amount) in goals {
        assert!(
            built
                .plan
                .target_outputs
                .contains(&(name.to_owned(), amount))
        );
    }
    assert!(built.plan.overflow_items.is_empty());
    assert!(built.verification.passed, "{:?}", built.verification);
}

#[test]
fn deleting_required_pipes_must_fail_physical_validation() {
    let (store, ports) = data();
    let options = LayoutOptions {
        include_sandbox_io: true,
        include_port_labels: true,
        ..Default::default()
    };
    for (recipe, machine, fluid) in [
        ("plastic-bar", "chemical-plant", "petroleum-gas"),
        ("supercapacitor", "electromagnetic-plant", "electrolyte"),
    ] {
        let (factory, status) = solved(&[(recipe, machine, 2.)]);
        let out = build_factory_blueprint(
            &factory,
            &status,
            store,
            ports,
            &GameState::default(),
            &options,
        )
        .unwrap();
        assert!(out.verification.passed, "{:?}", out.verification);
        let mut cut = out.blueprint.clone();
        cut.entities
            .retain(|e| !matches!(e.name.as_str(), "pipe" | "pipe-to-ground"));
        assert!(cut.entities.len() < out.blueprint.entities.len());
        let check = crate::verify::verify_layout(
            &cut,
            &options,
            Some((&out.plan, &out.layout_report)),
            Some(ports),
            Some(store),
        );
        assert!(!check.passed, "{recipe} passed without {fluid} pipes");
        for machine in cut.entities.iter().filter(|e| e.name == machine) {
            let label = format!("{recipe} #{} ", machine.entity_number);
            assert!(
                check
                    .fluid_transport_errors
                    .iter()
                    .any(|e| e.contains(&label) && e.contains(fluid))
            );
        }
    }
}

#[test]
fn signed_targets_do_not_hide_required_inputs_or_duplicate_an_output() {
    let (store, ports) = data();
    let (mut doc, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.0)]);
    doc.targets = [
        ("iron-plate", -5.0),
        ("iron-gear-wheel", 1.5),
        ("iron-gear-wheel", 1.),
    ]
    .into_iter()
    .map(|(name, amount)| FlowTarget {
        flow: item(name),
        amount,
        ..Default::default()
    })
    .collect();
    doc.target_expressions = vec![expression(
        &[("iron-gear-wheel", 2.), ("iron-plate", 1.)],
        0.,
    )];
    let out = build_factory_blueprint(
        &doc,
        &status,
        store,
        ports,
        &GameState::default(),
        &LayoutOptions::default(),
    )
    .unwrap();
    assert_eq!(out.plan.external_items, [("iron-plate".into(), 5.)]);
    assert_eq!(out.plan.target_outputs, [("iron-gear-wheel".into(), 2.5)]);
    assert!(out.verification.passed, "{:?}", out.verification);
}

#[test]
fn contradictory_expression_is_never_exported_as_surplus() {
    let (store, ports) = data();
    let (mut doc, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.0)]);
    doc.target_expressions = vec![expression(&[("iron-gear-wheel", 2.)], 7.5)];
    let err = build_factory_blueprint(
        &doc,
        &status,
        store,
        ports,
        &GameState::default(),
        &LayoutOptions::default(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        crate::BlueprintPipelineError::Extract(crate::ExtractError::TargetBalance(_))
    ));
}

#[test]
fn fluid_routes_reject_reversed_pumps_or_mixed_pipelines() {
    use super::{Direction, GridBuilder};
    use crate::layout::FluidLaneSummary;
    let (_, ports) = data();
    let options = LayoutOptions::default();
    let mut plan = super::many_plan(1, 1);
    let (_, mut layout) = crate::generate_main_bus_blueprint(&plan, ports, &options).unwrap();
    // Two independent labelled pipelines with a single pump in the water line.
    layout.branch_layouts.clear();
    layout.bus_item_lanes.clear();
    plan.branches.clear();
    plan.external_items.clear();
    plan.target_outputs.clear();
    for (fluid, y) in [("water", 0), ("crude-oil", 2)] {
        plan.external_fluids.push((fluid.into(), 1.0));
        plan.target_outputs.push((format!("fluid:{fluid}"), 1.0));
        layout.bus_fluid_lanes.push(FluidLaneSummary {
            inlet_side: None,
            fluid: fluid.into(),
            path: vec![(0, y), (4, y)],
            physical_row: y as usize,
            y,
            x_start: 0,
            x_end: 4,
            rate_per_sec: 1.,
            is_overflow: false,
        });
    }
    let mut grid = GridBuilder::new();
    for x in [0, 3, 4] {
        grid.place_pipe(x, 0).unwrap();
    }
    grid.place_pump(1, 0, Direction::East).unwrap();
    for x in 0..=4 {
        grid.place_pipe(x, 2).unwrap();
    }
    let verify = |bp: &crate::Blueprint| {
        crate::topology::verify_transport(bp, Some((&plan, &layout)), ports, &options).fluids
    };
    let mut bp = super::grid_to_bp("two pipes", grid);
    assert_eq!(verify(&bp), Vec::<String>::new());
    let pump = bp.entities.iter().position(|e| e.name == "pump").unwrap();
    bp.entities[pump].direction = Some(Direction::West.as_u8());
    let errors = verify(&bp);
    assert!(
        !errors.is_empty() && errors.iter().all(|e| e.contains("water")),
        "{errors:?}"
    );
    bp.entities[pump].direction = Some(Direction::East.as_u8());
    let mut connector = bp.entities[0].clone();
    connector.entity_number = 99;
    connector.position.y += 1.;
    bp.entities.push(connector);
    let errors = verify(&bp);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("water") && e.contains("crude-oil")),
        "{errors:?}"
    );
}

#[test]
fn exposed_underground_pipe_must_have_a_partner() {
    use super::{Direction, GridBuilder};
    let (_, ports) = data();
    let mut grid = GridBuilder::new();
    grid.place_pipe_to_ground(1, 0, Direction::West).unwrap();
    grid.place_pipe_to_ground(8, 0, Direction::East).unwrap();
    let mut bp = super::grid_to_bp("pipe pair", grid);
    let verify = |bp: &crate::Blueprint| {
        crate::verify_blueprint_with_prototypes(bp, &LayoutOptions::default(), ports)
    };
    assert!(verify(&bp).passed);
    bp.entities.pop();
    let check = verify(&bp);
    assert!(!check.passed && check.fluid_transport_errors.len() == 1);
}

#[test]
fn multi_connection_boxes_do_not_shift_the_next_ingredient() {
    let raw = serde_json::json!({"assembling-machine":{"test-factory":{"fluid_boxes":[
        {"production_type":"input","pipe_connections":[
            {"direction":0,"position":[0.,-1.]},{"direction":12,"position":[-1.,0.]}]},
        {"production_type":"input","pipe_connections":[{"direction":4,"position":[1.,0.]}]}
    ]}}});
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    assert_eq!(
        ports
            .input_port_for_recipe("test-factory", "recipe", "water", 1)
            .unwrap()
            .position,
        (1., 0.)
    );
    assert_eq!(
        ports.box_for_port("test-factory", 0),
        ports.box_for_port("test-factory", 1)
    );
    assert_ne!(
        ports.box_for_port("test-factory", 0),
        ports.box_for_port("test-factory", 2)
    );
}

#[test]
fn sandbox_respects_solved_water_temperature_and_rejects_disjoint_inputs() {
    use metatorio_runtime::document::ExternalInput;
    let (store, ports) = data();
    let (mut doc, mut status) = solved(&[("sulfur", "chemical-plant", 1.)]);
    let water = |temp| DualVar::Fluid {
        name: "water".into(),
        temperature: [temp, temp],
    };
    doc.external_inputs = [15, 90]
        .map(|temp| ExternalInput {
            flow: water(temp),
            ..Default::default()
        })
        .to_vec();
    if let SolveStatus::Solved { flows, .. } = &mut status {
        flows.push(FlowBalance {
            flow: water(90),
            amount: -30.,
            rate: -30.,
            scale: 1.,
        });
    }
    let opts = LayoutOptions {
        include_sandbox_io: true,
        ..Default::default()
    };
    let build = |doc: &FactoryDocument| {
        build_factory_blueprint(doc, &status, store, ports, &GameState::default(), &opts)
    };
    let out = build(&doc).unwrap();
    assert_eq!(out.plan.fluid_temperatures["water"], [90, 90]);
    assert!(out.verification.passed, "{:?}", out.verification);
    assert!(
        out.blueprint
            .entities
            .iter()
            .filter_map(|e| e.infinity_settings.as_ref())
            .any(|s| s["name"] == "water" && s["temperature"].as_f64() == Some(90.))
    );
    let mut bad = out.blueprint.clone();
    let water_source = bad
        .entities
        .iter_mut()
        .filter_map(|e| e.infinity_settings.as_mut())
        .find(|s| s["name"] == "water")
        .unwrap();
    water_source["temperature"] = serde_json::json!(15);
    let check = crate::verify_generated(&bad, &opts, &out.plan, &out.layout_report, store, ports);
    assert!(
        !check.passed
            && check
                .fluid_transport_errors
                .iter()
                .any(|s| s.contains("water"))
    );
    doc.targets.push(FlowTarget {
        flow: water(15),
        amount: 1.0,
        ..Default::default()
    });
    assert!(matches!(
        build(&doc),
        Err(crate::BlueprintPipelineError::Extract(
            crate::ExtractError::Temperature(_)
        ))
    ));
}

#[test]
fn a_fluid_target_has_a_physical_drain_and_cannot_be_relabelled() {
    let (store, ports) = data();
    let (mut doc, status) = solved(&[("basic-oil-processing", "oil-refinery", 1.)]);
    doc.targets.push(FlowTarget {
        flow: DualVar::Fluid {
            name: "petroleum-gas".into(),
            temperature: [25, 25],
        },
        amount: 9.0,
        ..Default::default()
    });
    let options = LayoutOptions {
        include_sandbox_io: true,
        ..Default::default()
    };
    let out = build_factory_blueprint(&doc, &status, store, ports, &GameState::default(), &options)
        .unwrap();
    assert!(out.verification.passed, "{:?}", out.verification);
    assert!(
        out.blueprint
            .entities
            .iter()
            .filter_map(|e| e.infinity_settings.as_ref())
            .any(|s| s["name"] == "petroleum-gas" && s["mode"] == "at-most")
    );
    let mut missing = out.blueprint.clone();
    missing.entities.retain(|e| {
        !e.infinity_settings
            .as_ref()
            .is_some_and(|s| s["mode"] == "at-most")
    });
    let check = crate::verify_generated(
        &missing,
        &options,
        &out.plan,
        &out.layout_report,
        store,
        ports,
    );
    assert!(
        !check.passed
            && check
                .fluid_transport_errors
                .iter()
                .any(|s| s.contains("petroleum-gas"))
    );
    let DualVar::Fluid { temperature, .. } = &mut doc.targets[0].flow else {
        unreachable!()
    };
    *temperature = [150, 150];
    let result = crate::extract_bus_plan(&doc, &status, store, ports, &GameState::default(), 30.);
    assert!(matches!(result, Err(crate::ExtractError::Temperature(_))));
}

#[test]
fn catalog_and_layout_agree_about_hand_and_belt_capacity() {
    let (store, ports) = data();
    let catalog = crate::LogisticsCatalog::from_store(store, ports, None);
    let find = |name: &str| catalog.inserters.iter().find(|i| i.name == name).unwrap();
    // Factorio 2.1.25 with all technology researched. The bulk unlock
    // already includes the first bonus, so it must not be added twice.
    for (name, capacity) in [
        ("bulk-inserter", 12),
        ("long-handed-inserter", 4),
        ("fast-inserter", 4),
        ("stack-inserter", 16),
    ] {
        let spec = find(name);
        assert_eq!(spec.hand_capacity, capacity, "{name}");
        assert_eq!(
            spec.estimated_items_per_sec,
            ports.arm_rate(name, catalog.tech_bonuses)
        );
    }
    assert!(catalog.pick_inserter(2, 1.0, 4, None).is_none());
    let (mut options, _) =
        LayoutOptions::from_catalog(&catalog, Some("express-transport-belt"), 4, None);
    let orig = options.clone();
    assert_eq!(options.effective_belt_spec().items_per_sec, 180.);
    assert!(
        options
            .set_output_inserter(Some(find("bulk-inserter")))
            .is_some()
    );
    assert_eq!(options.belt_stack_size, 1);
    assert_eq!(options.effective_belt_spec().items_per_sec, 45.);
    assert!(options.set_output_inserter(None).is_none());
    options = orig.clone();
    assert!(options.set_output_inserter(None).is_some());
    assert_eq!(options.effective_belt_spec().items_per_sec, 45.);
    assert!(options.output_inserter_name.is_none());
    options = orig;
    options.output_inserter_name = Some("fast-inserter".into());
    let (doc, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.0)]);
    let result =
        build_factory_blueprint(&doc, &status, store, ports, &GameState::default(), &options);
    assert!(matches!(
        result,
        Err(crate::BlueprintPipelineError::Layout(
            crate::LayoutError::UnsupportedStack(4)
        ))
    ));
}

#[test]
fn wrong_recipe_missing_machine_or_module_cannot_disappear_from_verification() {
    let (store, ports) = data();
    let options = LayoutOptions::default();
    let (doc, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 3.)]);
    let out = build_factory_blueprint(&doc, &status, store, ports, &GameState::default(), &options)
        .unwrap();
    assert!(out.verification.passed, "{:?}", out.verification);
    let idx = out
        .blueprint
        .entities
        .iter()
        .position(|e| e.recipe.is_some())
        .unwrap();
    for bad in 0..5 {
        let mut bp = out.blueprint.clone();
        match bad {
            0 => {
                bp.entities.remove(idx);
            }
            1 => bp.entities[idx].recipe = None,
            2 => bp.entities[idx].quality = Some("rare".to_owned()),
            3 => bp.entities[idx].recipe_quality = Some("uncommon".to_owned()),
            _ => {
                bp.entities[idx].items = crate::schema::build_module_insert_plans(
                    &[("speed-module".into(), "normal".into())],
                    crate::schema::INVENTORY_ASSEMBLING_MACHINE_MODULES,
                )
            }
        }
        let report = crate::verify::verify_layout(
            &bp,
            &options,
            Some((&out.plan, &out.layout_report)),
            Some(ports),
            Some(store),
        );
        assert!(
            !report.passed
                && report
                    .item_transport_errors
                    .iter()
                    .any(|e| e.contains("iron-gear-wheel")),
            "{bad} {report:?}"
        );
    }
}

#[test]
fn unpowered_burner_is_rejected_and_solved_fuel_preserves_quality() {
    let (store, ports) = data();
    let (mut doc, mut status) = solved(&[("iron-plate", "stone-furnace", 1.)]);
    let game = GameState::default();
    let get = |doc: &FactoryDocument, status: &SolveStatus| {
        crate::extract_bus_plan(doc, status, store, ports, &game, 15.)
    };
    assert!(matches!(
        get(&doc, &status),
        Err(crate::ExtractError::Fuel(_))
    ));
    let mut fuel = MechanicEntry::default();
    fuel.id.0 = 2;
    fuel.mechanic = Mechanic::ItemFuel(metatorio_core::ItemFuelMechanic {
        item: IdWithQuality::new("coal", "rare"),
    });
    let SolveStatus::Solved { mechanics, .. } = &mut status else {
        unreachable!()
    };
    mechanics.push(MechanicSolution {
        mechanic: fuel.id,
        amount: 0.0225,
        rate: 0.0225,
        cost: 0.,
        scale: 1.,
        is_virtual: false,
    });
    doc.mechanics.push(fuel);
    let plan = get(&doc, &status).unwrap();
    assert_eq!(plan.branches.len(), 1);
    let fuel = plan.branches[0]
        .item_inputs
        .iter()
        .find(|(k, _)| k == "coal@rare")
        .unwrap();
    assert!((fuel.1 - 0.0225).abs() < 1e-8, "{fuel:?}");
    assert!(plan.external_items.contains(fuel));
}

#[test]
fn high_rate_pair_reserves_a_second_short_arm_without_weaving() {
    let (store, ports) = data();
    let (doc, status) = solved(&[("rocket-silo", "assembling-machine-3", 4.8)]);
    let opt = LayoutOptions {
        belt_tier: crate::BeltTier::Blue,
        tech_bonuses: crate::catalog::TechBonuses {
            inserter_stack_size_bonus: 3,
            bulk_inserter_capacity_bonus: 11,
            belt_stack_size_bonus: 3,
        },
        ..Default::default()
    };
    // Exercise the shared-belt fallback itself. The normal planner first
    // tries individual belts for this particular all-imported recipe.
    let plan = crate::extract::extract_with_options(
        &doc,
        &status,
        store,
        ports,
        &GameState::default(),
        opt.effective_belt_spec().items_per_sec,
        &opt,
    )
    .unwrap()
    .plan;
    let out = crate::ordinary_bus(plan, store, ports, &opt, crate::BusScope::Factory).unwrap();
    assert!(out.verification.passed, "{:?}", out.verification);
    let count = out.layout_report.total_machines;
    assert!((18..=24).contains(&count), "{count}");
    assert!(
        out.blueprint
            .entities
            .iter()
            .filter(|e| e.name == "bulk-inserter")
            .count()
            >= 3 * count
    );
    assert!(out.plan.branches.iter().all(|b| b.item_inputs[0].1 < 22.5));
    for key in ["concrete", "steel-plate"] {
        let arms = out.blueprint.entities.iter().filter(|e| {
            e.name == "bulk-inserter"
                && e.use_filters == Some(true)
                && e.filters.len() == 1
                && e.filters[0].name == key
        });
        assert_eq!(arms.count(), count, "{key}");
        let row_rate = out.plan.branches[0]
            .item_inputs
            .iter()
            .find(|(k, _)| k == key)
            .unwrap()
            .1;
        let lanes = out
            .layout_report
            .bus_item_lanes
            .iter()
            .filter(|l| l.item == key);
        for lane in lanes {
            let rows = lane.rate_per_sec / row_rate;
            assert!((rows - rows.round()).abs() < 1e-7);
        }
    }
    for b in &out.plan.branches {
        let r = |i: usize| b.item_inputs[i].1;
        assert!((r(2) + r(3)).max(r(4)) < r(2) + r(4));
    }
    let total = out
        .plan
        .branches
        .iter()
        .map(|b| b.item_inputs[0].1)
        .sum::<f64>();
    assert!((total - 200.).abs() < 1e-8, "{total}");
}

#[test]
fn pump_banks_handle_actual_flow_and_detect_loss_of_parallel_capacity() {
    use super::{BeltSpec, BeltTier, BusFabric, BusTrack, Direction, GridBuilder};
    // The stock pump moves 20/tick. Use a smaller prototype so treating
    // pumping_speed as a per-second rate or hardcoding 1200 both fail.
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
        "pump":{"pump":{"pumping_speed":10.0}}
    }));
    let options = LayoutOptions::default();
    let mut plan = super::many_plan(1, 1);
    let (_, mut layout) = crate::generate_main_bus_blueprint(&plan, &data().1, &options).unwrap();
    layout.branch_layouts.clear();
    layout.bus_item_lanes.clear();
    plan.branches.clear();
    plan.external_items.clear();
    for (rate, count) in [(600., 1), (600.1, 2), (1200., 2), (1250., 3)] {
        let tracks = [BusTrack {
            track_id: 0,
            resource: "water".into(),
            is_fluid: true,
            direction: Direction::East.as_u8(),
            rate_per_sec: rate,
            physical_row: 0,
            start_cut: 0,
            end_cut: 1,
            is_overflow: false,
        }];
        let spec = BeltSpec::from_tier(BeltTier::Turbo);
        let bus = BusFabric::with_fluid_prototypes(spec, &[], &tracks, 0, 1, &ports);
        let mut grid = GridBuilder::new();
        // The usual slot is just two empty tiles between routed partitions.
        // Two stations in series must *each* carry the full rate.
        for x in [179, 182, 359, 362] {
            grid.place_pipe(x, 0).unwrap();
        }
        plan.external_fluids = vec![("water".into(), rate)];
        plan.target_outputs = vec![("fluid:water".into(), rate)];
        let (_, lanes) = bus
            .finalize(
                &mut grid,
                &[],
                &tracks,
                1,
                480,
                484,
                &Default::default(),
                &plan.external_fluids,
                "medium-electric-pole",
            )
            .unwrap();
        layout.bus_fluid_lanes = lanes;
        let mut bp = super::grid_to_bp("parallel pumps", grid);
        let check = |bp: &crate::Blueprint| {
            crate::topology::verify_transport(bp, Some((&plan, &layout)), &ports, &options).fluids
        };
        assert_eq!(
            bp.entities.iter().filter(|e| e.name == "pump").count(),
            count * 2
        );
        assert_eq!(check(&bp), Vec::<String>::new());
        if count >= 2 {
            let i = bp.entities.iter().rposition(|e| e.name == "pump").unwrap();
            bp.entities.remove(i);
            let errors = check(&bp);
            assert!(
                errors
                    .iter()
                    .any(|s| s.contains("water") && s.contains("泵送能力不足")),
                "{errors:?}"
            );
        }
    }
}

#[test]
fn unequal_columns_respect_each_lane_and_preserve_all_flows() {
    let (store, ports) = data();
    let options = LayoutOptions::default();
    let (doc, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.0)]);
    let mut branch =
        crate::extract_bus_plan(&doc, &status, store, ports, &GameState::default(), 1000.)
            .unwrap()
            .branches
            .remove(0);
    branch.exact_machines = 5.;
    branch.machine_count = 5;
    branch.item_inputs = vec![("iron-plate".into(), 10.)];
    branch.fluid_inputs = vec![("water".into(), 42.)];
    branch.fluid_outputs = vec![("steam".into(), 42.)];
    // A 3:2 split fits a 7.5/s lane at 12/s total, but not at 14/s.
    // The latter needs 3+3 machines at equal rates.
    for (rate, counts) in [(12., [3, 2]), (14., [3, 3])] {
        branch.item_outputs = vec![("iron-gear-wheel".into(), rate)];
        let groups = crate::extract::split_high_throughput_branches(
            vec![branch.clone()],
            &["iron-plate".into()],
            ports,
            15.,
            &options,
        );
        assert_eq!(
            groups.iter().map(|b| b.machine_count).collect::<Vec<_>>(),
            counts
        );
        assert!((groups.iter().map(|b| b.exact_machines).sum::<f64>() - 5.).abs() < 1e-8);
        for part in groups {
            let share = part.exact_machines / 5.;
            assert!(part.item_outputs[0].1 <= 7.5);
            assert!((part.item_outputs[0].1 - share * rate).abs() < 1e-8);
            assert!((part.item_inputs[0].1 - share * 10.).abs() < 1e-8);
            assert!((part.fluid_inputs[0].1 - share * 42.).abs() < 1e-8);
            assert!((part.fluid_outputs[0].1 - share * 42.).abs() < 1e-8);
        }
    }
}

#[test]
fn a_two_tile_substation_does_not_break_the_neighboring_pipe() {
    use super::{BeltSpec, BeltTier, BusFabric, BusTrack, Direction, GridBuilder};

    // A 480-tile bus forces two booster stations on each row, even
    // when a complete factory could avoid them by shortening the bus.
    let supply = [
        ("petroleum-gas".to_owned(), 120.),
        ("water".to_owned(), 90.),
    ];
    let tracks: Vec<_> = supply
        .iter()
        .enumerate()
        .map(|(row, (name, rate))| BusTrack {
            track_id: row,
            resource: name.clone(),
            is_fluid: true,
            direction: Direction::East.as_u8(),
            rate_per_sec: *rate,
            physical_row: row,
            start_cut: 0,
            end_cut: 1,
            is_overflow: false,
        })
        .collect();
    let bus = BusFabric::new(BeltSpec::from_tier(BeltTier::Red), &[], &tracks, 0, 2);
    let mut grid = GridBuilder::new();
    bus.finalize(
        &mut grid,
        &[],
        &tracks,
        1,
        480,
        484,
        &Default::default(),
        &supply,
        "substation",
    )
    .unwrap();
    assert!(grid.entities.iter().any(|e| e.name == "substation"));
    for y in [0, 2] {
        let mut boosted = std::collections::BTreeSet::new();
        for x in 0..=480 {
            let tile = grid.entity_at(x, y).unwrap();
            match tile.name.as_str() {
                "pump" => {
                    boosted.insert(tile.entity_number);
                }
                "pipe" => {}
                other => panic!("unexpected {other} at ({x}, {y})"),
            }
        }
        assert_eq!(boosted.len(), 2);
    }
}

#[test]
fn internal_pump_direction_includes_taps_before_the_first_straight_segment() {
    use super::{BeltSpec, BeltTier, BusFabric, BusTrack, Direction, GridBuilder};
    let track = BusTrack {
        track_id: 0,
        resource: "lubricant".into(),
        is_fluid: true,
        direction: Direction::East.as_u8(),
        rate_per_sec: 90.,
        physical_row: 0,
        start_cut: 1,
        end_cut: 5,
        is_overflow: false,
    };
    let tracks = [track];
    let mut bus = BusFabric::new(BeltSpec::from_tier(BeltTier::Red), &[], &tracks, 0, 1);
    let mut grid = GridBuilder::new();
    bus.mark_fluid_partition_routed(&tracks[0], 10, 25, false, true, &[(15, -90.)]);
    bus.mark_fluid_partition_routed(&tracks[0], 450, 470, true, false, &[(462, 90.)]);
    bus.finalize(
        &mut grid,
        &[],
        &tracks,
        6,
        500,
        504,
        &Default::default(),
        &[],
        "medium-electric-pole",
    )
    .unwrap();
    let pumps: Vec<_> = grid.entities.iter().filter(|e| e.name == "pump").collect();
    assert_eq!(pumps.len(), 2);
    assert!(
        pumps
            .iter()
            .all(|p| p.direction == Some(Direction::West.as_u8()))
    );

    let tracks = [BusTrack {
        rate_per_sec: 1e20,
        start_cut: 0,
        end_cut: 6,
        ..tracks[0].clone()
    }];
    let bus = BusFabric::new(BeltSpec::from_tier(BeltTier::Red), &[], &tracks, 0, 1);
    assert_eq!(bus.y_bus_end(), 1);
    let result = bus.finalize(
        &mut GridBuilder::new(),
        &[],
        &tracks,
        6,
        500,
        504,
        &Default::default(),
        &[("lubricant".into(), 1e20)],
        "medium-electric-pole",
    );
    assert!(matches!(
        result,
        Err(crate::LayoutError::PumpBankTooTall { .. })
    ));
}

#[test]
fn dense_vertical_exits_keep_the_physical_label_loader_and_chest() {
    use crate::schema::{BlueprintEntity, Direction};

    let (store, ports) = data();
    let (factory, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.0)]);
    let clean = LayoutOptions {
        include_sandbox_io: false,
        include_port_labels: false,
        ..Default::default()
    };
    let factory = crate::dense::build(
        &factory,
        &status,
        store,
        ports,
        &GameState::default(),
        &clean,
    )
    .unwrap();
    let plan = &factory.plan;
    let spec = clean.effective_belt_spec();
    for dir in [Direction::North, Direction::South] {
        let mut layout = factory.layout_report.clone();
        let mut bp = factory.blueprint.clone();
        let lane = layout
            .bus_item_lanes
            .iter_mut()
            .find(|l| l.item == "iron-gear-wheel")
            .unwrap();
        // Leave a column between the turn and the unused end of the
        // iron feed. Turning flush here would actually side-load iron.
        let (x, mut y) = (layout.bounding_box.2 + 2, lane.y);
        let step = dir.delta().1;
        let end = if step < 0 {
            layout.bounding_box.1 - 1
        } else {
            layout.bounding_box.3 + 1
        };
        let mut id = bp.entities.iter().map(|e| e.entity_number).max().unwrap();
        for col in lane.x_end + 1..x {
            id += 1;
            let mut approach =
                BlueprintEntity::new(id, &spec.belt_name, col as f64 + 0.5, y as f64 + 0.5);
            approach.direction = Some(Direction::East.as_u8());
            bp.entities.push(approach);
        }
        loop {
            id += 1;
            let mut belt =
                BlueprintEntity::new(id, &spec.belt_name, x as f64 + 0.5, y as f64 + 0.5);
            // The blueprint codec permits omitted North.
            belt.direction = (dir != Direction::North).then_some(dir.as_u8());
            bp.entities.push(belt);
            if y == end {
                break;
            }
            y += step;
        }
        lane.direction = dir.as_u8();
        lane.path = vec![(x, y)];
        lane.x_start = x;
        lane.x_end = x;
        lane.y = y;
        layout.bounding_box.2 = x;
        layout.bounding_box.1 = layout.bounding_box.1.min(y);
        layout.bounding_box.3 = layout.bounding_box.3.max(y);
        let exits: Vec<_> = layout
            .production_ports(plan, 0)
            .unwrap()
            .into_iter()
            .filter(|p| p.output)
            .map(|p| (p.resource, p.x, p.y))
            .collect();
        assert_eq!(exits, [("iron-gear-wheel", x, y)]);
        let options = LayoutOptions {
            include_sandbox_io: true,
            include_port_labels: true,
            ..clean.clone()
        };
        let drains = crate::sandbox_io::attach_port_helpers(
            &mut bp,
            &mut layout,
            plan,
            store,
            None,
            &options,
        );
        assert_eq!(drains.len(), 1);
        assert_eq!((drains[0].x, drains[0].y), (x, y + 3 * step));
        assert!(bp.entities.iter().any(|e| e.name == "constant-combinator"
            && e.position.x == x as f64 + 0.5
            && e.position.y == (y + 4 * step) as f64 + 0.5));
        let check = |bp: &crate::Blueprint| {
            crate::verify_generated(bp, &options, plan, &layout, store, ports)
        };
        let report = check(&bp);
        assert!(report.passed, "{report:?}");
        let mut broken = bp.clone();
        let loader = broken
            .entities
            .iter_mut()
            .find(|e| e.name.ends_with("loader") && e.io_type.as_deref() == Some("input"))
            .unwrap();
        loader.direction = Some(dir.opposite().as_u8());
        assert!(!check(&broken).item_transport_errors.is_empty());
        bp.entities
            .iter_mut()
            .find(|e| e.entity_number == id)
            .unwrap()
            .direction = Some(Direction::East.as_u8());
        assert!(
            check(&bp)
                .item_transport_errors
                .iter()
                .any(|e| e.contains("unexpected iron-gear-wheel terminal"))
        );
    }
}

#[test]
fn an_import_can_have_a_smaller_rate_than_its_busiest_segment() {
    let (store, registry) = data();
    let mut plan = super::many_plan(1, 1);
    let options = LayoutOptions {
        include_sandbox_io: true,
        ..LayoutOptions::default()
    };
    let (mut bp, mut layout) =
        crate::generate_main_bus_blueprint(&plan, registry, &options).unwrap();
    let lane = layout
        .bus_item_lanes
        .iter_mut()
        .find(|l| l.item == "in-00")
        .unwrap();
    // The remainder of this band and all of the next are supplied locally
    // at cut 0. Neither should receive a second external source.
    lane.rate_per_sec = 4.;
    let mut local = lane.clone();
    local.lane_index = plan.bus_opt.item_tracks.len();
    local.path.iter_mut().for_each(|(_, y)| *y += 24);
    layout.bus_item_lanes.insert(0, local);
    plan.external_items[0].1 = 2.;
    let ports = layout.production_ports(&plan, 0).unwrap();
    let inputs: Vec<_> = ports.iter().filter(|p| !p.output).map(|p| p.rate).collect();
    assert_eq!(inputs, [2.]);
    let (_, sources) =
        crate::sandbox_io::attach_with_sources(&mut bp, &mut layout, &plan, store, None, &options);
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].rate, 2.);
}

#[test]
fn meter_wires_follow_belt_ids_quality_and_reader_reach() {
    use super::{Direction, GridBuilder};
    use crate::layout::freshness;
    let (_, ports) = data();
    let options = LayoutOptions::default();
    let spec = options.effective_belt_spec();
    let mut plan = super::many_plan(1, 1);
    let (_, mut layout) = crate::generate_main_bus_blueprint(&plan, ports, &options).unwrap();
    let key = "biter-egg@rare";
    plan.external_items = vec![(key.into(), 0.25)];
    layout.bus_item_lanes.truncate(1);
    layout.mixed_belt_inputs.clear();
    let lane = &mut layout.bus_item_lanes[0];
    lane.item = key.into();
    lane.rate_per_sec = 0.25;
    lane.direction = Direction::East.as_u8();
    lane.x_start = 0;
    lane.y = 1;
    lane.path = vec![(0, 1), (10, 1)];
    let mut grid = GridBuilder::new();
    for x in 0..=2 {
        grid.place_belt_spec(&spec, x, 1, Direction::East).unwrap();
    }
    let mut bp = super::grid_to_bp("meter", grid);
    let mut truncated = bp.clone();
    truncated.entities.truncate(1);
    let mut other = layout.clone();
    freshness::limit_inputs(&mut truncated, &mut other, &plan, ports, &options);
    assert_eq!(other.unmetered_inputs, [key]);
    assert!(other.metered_inputs.is_empty() && truncated.wires.is_empty());

    freshness::limit_inputs(&mut bp, &mut layout, &plan, ports, &options);
    assert_eq!(layout.metered_inputs.len(), 1);
    assert_eq!(
        bp.entities[0].control_behavior.as_ref().unwrap()["circuit_condition"]["first_signal"]["quality"],
        "rare"
    );
    let check = |bp: &crate::Blueprint| {
        let mut errors = Vec::new();
        let indices = bp
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| (e.entity_number, i))
            .collect();
        freshness::verify(bp, &layout, &indices, &spec.belt_name, None, &mut errors);
        errors.is_empty()
    };
    assert!(check(&bp));
    let [a, c, b, d] = bp.wires[0];
    bp.wires[0] = [b, d, a, c]; // Wires are undirected.
    assert!(check(&bp));
    let mut broken = bp.clone();
    broken.wires.clear();
    assert!(!check(&broken));
    broken.wires.push([a, c, b, d]);
    broken.wires.push([a, c, b, d]);
    assert!(!check(&broken));
    broken.wires[1][2] = bp.entities[2].entity_number;
    assert!(!check(&broken));
    broken.wires.pop();
    broken.entities[1].position.x += 10.;
    assert!(!check(&broken));
    broken.entities[1].position.x -= 10.;
    broken.entities[0].control_behavior = None;
    assert!(!check(&broken));
}

#[test]
fn surplus_reader_relays_to_distant_arms_without_joining_the_return() {
    use super::{Direction, GridBuilder};
    use crate::layout::freshness::{self, MeteredFeed, OutletLimit};
    let (_, ports) = data();
    let options = LayoutOptions::default();
    let spec = options.effective_belt_spec();
    let plan = super::many_plan(1, 1);
    let (_, mut layout) = crate::generate_main_bus_blueprint(&plan, ports, &options).unwrap();
    let mut grid = GridBuilder::new();
    let mut add = |x, y| grid.place_belt_spec(&spec, x, y, Direction::West).unwrap();
    let gate = add(3, 0);
    let reader = add(2, 0);
    let outlet = add(3, 1);
    let near = add(3, 9);
    let far = add(3, 17);
    let mut bp = super::grid_to_bp("relays", grid);
    for e in &mut bp.entities {
        if [near, far].contains(&e.entity_number) {
            e.name = "inserter".into();
        }
    }
    layout.metered_inputs = vec![MeteredFeed {
        terminal: false,
        gate,
        readers: vec![reader],
        limit: 16,
        item: "pentapod-egg".into(),
        output_arm: None,
        outlet: Some(OutletLimit {
            reader: outlet,
            limit: 10,
            arms: vec![(far, "inserter".into()), (near, "inserter".into())],
        }),
    }];
    let (mut lost, mut partial) = (bp.clone(), layout.clone());
    lost.entities.retain(|e| e.entity_number != near);
    freshness::limit_inputs(&mut lost, &mut partial, &plan, ports, &options);
    assert_eq!(partial.unmetered_inputs, ["pentapod-egg"]);
    assert!(partial.metered_inputs[0].outlet.is_none());
    assert_eq!(
        lost.wires.len(),
        1,
        "preserve the return, never enable half a group"
    );

    freshness::limit_inputs(&mut bp, &mut layout, &plan, ports, &options);
    let valid = |bp: &crate::Blueprint| {
        let mut errors = vec![];
        let indices = bp
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| (e.entity_number, i))
            .collect();
        freshness::verify(bp, &layout, &indices, &spec.belt_name, None, &mut errors);
        errors.is_empty()
    };
    assert!(valid(&bp));
    let red = crate::schema::WIRE_CONNECTOR_CIRCUIT_RED;
    assert!(bp.wires.contains(&[near, red, far, red]));
    let mut corrupt = bp.clone();
    corrupt.wires.push([reader, red, outlet, red]);
    assert!(!valid(&corrupt));
    let mut corrupt = bp.clone();
    corrupt
        .entities
        .iter_mut()
        .find(|e| e.entity_number == far)
        .unwrap()
        .control_behavior = None;
    assert!(!valid(&corrupt));
    bp.wires.pop();
    assert!(!valid(&bp));
}

#[test]
fn cryogenic_plant_groups_automatic_inlets_for_two_fluid_recipes() {
    use crate::FluidPortKind::{Input, Output};
    let (_, ports) = data();
    let name = "cryogenic-plant";
    assert_eq!(
        ports.recipe_ports(name, "sulfur", "water", Input, 0),
        [0, 1]
    );
    assert_eq!(
        ports.recipe_ports(name, "sulfur", "petroleum-gas", Input, 1),
        [2]
    );
    let gas = ports
        .input_port_for_recipe(name, "sulfur", "petroleum-gas", 1)
        .unwrap();
    assert_eq!(gas.position, (2., 2.));
    assert_eq!(
        ports.recipe_ports(name, "sulfuric-acid", "sulfuric-acid", Output, 0),
        [3, 4, 5]
    );
    assert_eq!(
        ports.recipe_ports(
            "oil-refinery",
            "simple-coal-liquefaction",
            "heavy-oil",
            Output,
            0
        ),
        [2]
    );
}

#[test]
fn three_input_rows_share_a_center_feed_without_crossing_the_product_belt() {
    use crate::layout::{center_packing, generate_rows};
    use crate::schema::Direction;
    let (store, ports) = data();
    let options = LayoutOptions::default();
    let (doc, status) = solved(&[("chemical-science-pack", "assembling-machine-3", 17.)]);
    let mut plan = crate::extract_bus_plan(
        &doc,
        &status,
        store,
        ports,
        &GameState::default(),
        options.effective_belt_spec().items_per_sec,
    )
    .unwrap();
    let mode = center_packing(&plan, ports, &options).unwrap();
    let (bp, report) = generate_rows(&plan, ports, &options, mode).unwrap();
    let v = crate::verify::verify_layout(
        &bp,
        &options,
        Some((&plan, &report)),
        Some(ports),
        Some(store),
    );
    assert!(v.passed, "{v:?}");
    assert_eq!(report.total_machines, 17);
    assert!(report.branch_layouts[0].is_double_row);
    let xs: std::collections::BTreeSet<i32> = bp
        .entities
        .iter()
        .filter(|e| e.name == "assembling-machine-3")
        .map(|e| e.position.x.floor() as i32)
        .collect();
    assert_eq!(xs.len(), 2);
    let (first, last) = report.branch_layouts[0].machine_rows.unwrap();
    let belts: Vec<_> = bp
        .entities
        .iter()
        .filter(|e| {
            let x = e.position.x.floor() as i32;
            let y = e.position.y.floor() as i32;
            e.name == options.belt_tier.belt_name()
                && x > *xs.first().unwrap()
                && x < *xs.last().unwrap()
                && (first..=last).contains(&y)
        })
        .collect();
    let mut columns = std::collections::BTreeSet::new();
    for d in [Direction::South, Direction::North] {
        let lane: Vec<_> = belts
            .iter()
            .filter(|e| crate::topology::dir(e) == d)
            .collect();
        let x = lane[0].position.x.floor() as i32;
        assert!(columns.insert(x));
        assert!(lane.iter().all(|e| e.position.x.floor() as i32 == x));
        let mut rows: Vec<_> = lane.iter().map(|e| e.position.y.floor() as i32).collect();
        rows.sort_unstable();
        // The physical endpoint is the last arm that reaches this belt.
        // A three-tile machine can have different pickup and drop rows.
        let contacts: Vec<_> = bp
            .entities
            .iter()
            .filter_map(|e| {
                let reach = ports.inserter_reach(&e.name)?;
                let dx = crate::topology::dir(e).delta().0;
                let step = if d == Direction::South { reach } else { -reach };
                let y = e.position.y.floor() as i32;
                (dx != 0
                    && (first..=last).contains(&y)
                    && e.position.x.floor() as i32 + dx * step == x)
                    .then_some(y)
            })
            .collect();
        assert!(contacts.len() >= 17);
        assert_eq!(
            rows,
            (first..=*contacts.iter().max().unwrap()).collect::<Vec<_>>()
        );
    }
    let stacked = LayoutOptions {
        belt_stack_size: 2,
        ..options.clone()
    };
    assert!(center_packing(&plan, ports, &stacked).is_none());
    let mut slow = plan.clone();
    slow.branches[0].item_inputs[1].1 = 0.49;
    assert!(center_packing(&slow, ports, &options).is_none());
    slow.branches[0].item_inputs[1].1 = 0.50;
    assert!(center_packing(&slow, ports, &options).is_some());
    plan.branches[0].item_inputs[2].1 = 1e6;
    assert!(
        center_packing(&plan, ports, &options).is_none(),
        "long arms cannot keep up"
    );
}

#[test]
fn imported_factory_uses_rotated_crafting_prototype_even_without_fluid_ports() {
    use super::{Direction, GridBuilder};
    let raw = serde_json::json!({
        "inserter": {"custom-pickup": {
            "pickup_position": [0, -1], "insert_position": [0, 1],
            "rotation_speed": 0.04, "energy_source": {"type": "electric"}
        }},
        "assembling-machine": {
            "test-custom-processor": {
                "energy_source": {"type": "electric"},
                "collision_box": {"left_top": {"x": -0.8, "y": -1.4}, "right_bottom": [0.8, 1.4]}
            }
        }
    });
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let options = LayoutOptions::default();
    let mut grid = GridBuilder::new();
    grid.place_rect(
        "test-custom-processor",
        2,
        0,
        3,
        2,
        Some(Direction::East),
        |_| {},
    )
    .unwrap();
    grid.place_rect("custom-pickup", 1, 0, 1, 1, Some(Direction::West), |_| {})
        .unwrap();
    grid.place_belt_spec(&options.effective_belt_spec(), 0, 0, Direction::South)
        .unwrap();
    grid.place_pole_if_free(&options.pole_name, 1, 2).unwrap();
    let mut bp = super::grid_to_bp("custom processor", grid);
    let check =
        |bp: &crate::Blueprint| crate::verify_blueprint_with_prototypes(bp, &options, &ports);
    let report = check(&bp);
    assert!(report.passed, "{report:?}");
    bp.entities[0].position.x += 1.;
    assert_eq!(check(&bp).invalid_inserters.len(), 1);
    bp.entities.pop();
    assert!(
        check(&bp)
            .unpowered_entities
            .iter()
            .any(|e| e.contains("test-custom-processor"))
    );
}
