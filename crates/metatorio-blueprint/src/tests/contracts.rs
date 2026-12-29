//! Negative controls as well as happy paths: a disconnected or misclassified
//! factory can still be a perfectly good Factorio blueprint string.

use metatorio_core::{
    DualVar, GameState, IdWithQuality, LocalActivity, RecipeMechanic, Temperature,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    document::{FlowTarget, MechanicEntry, TargetExpression, TargetTerm},
    solve::{FactoryFrame, FlowBalance, MechanicSolution, SolveStatus},
};

use crate::{FluidPortRegistry, LayoutOptions, build_factory_blueprint};

mod fuel_draws;
mod profile;
mod surface;

fn data() -> &'static (PrototypeStore, FluidPortRegistry) {
    &super::DATA
}

fn item(name: &str) -> DualVar {
    DualVar::Item(IdWithQuality::new(name, "normal"))
}

fn solved(recipes: &[(&str, &str, f64)]) -> (FactoryFrame, SolveStatus) {
    let mut doc = FactoryFrame::default();
    let mut mechanics = Vec::new();
    for (i, &(recipe, machine, amount)) in recipes.iter().enumerate() {
        let mut entry = MechanicEntry::default();
        entry.id.0 = i as u64 + 1;
        entry.mechanic = LocalActivity::recipe(RecipeMechanic {
            machine: IdWithQuality::new(machine, "normal"),
            recipe: IdWithQuality::new(recipe, "normal"),
            ..Default::default()
        });
        mechanics.push(MechanicSolution {
            mechanic: entry.id,
            amount,
            cost: 0.0,
            fuel_draws: None,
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
    let build = |doc: &FactoryFrame| {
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
fn expression_exports_are_realized_net_flows_in_physical_units() {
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
        let check =
            crate::verify_generated(&cut, &options, &out.plan, &out.layout_report, store, ports);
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
fn an_unmigrated_duplicate_coefficient_cannot_be_exported_even_if_the_last_term_balances() {
    let (store, ports) = data();
    let (mut doc, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.0)]);
    doc.target_expressions = vec![expression(
        &[("iron-gear-wheel", 17.), ("iron-gear-wheel", 2.)],
        5.,
    )];
    let err = build_factory_blueprint(
        &doc,
        &status,
        store,
        ports,
        &GameState::default(),
        &LayoutOptions::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("重复"), "{err}");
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
    assert!(!err.is_empty());
    assert!(matches!(
        crate::extract::unsplit_plan(
            &doc,
            &status,
            store,
            ports,
            &GameState::default(),
            &LayoutOptions::default()
        ),
        Err(crate::ExtractError::TargetBalance(_))
    ));
}

#[test]
fn fluid_routes_reject_reversed_pumps_or_mixed_pipelines() {
    use super::{Direction, GridBuilder};
    use crate::ProductionPort;
    let (_, ports) = data();
    let options = LayoutOptions::default();
    let mut plan = crate::FactoryPlan::default();
    let mut layout = crate::LayoutReport::default();
    for (fluid, y) in [("water", 0), ("crude-oil", 2)] {
        plan.external_fluids.push((fluid.into(), 1.0));
        plan.target_outputs.push((format!("fluid:{fluid}"), 1.0));
        for output in [false, true] {
            layout.fluid_ports.push(ProductionPort {
                resource: fluid.into(),
                x: if output { 4 } else { 0 },
                y,
                side: if output {
                    Direction::East
                } else {
                    Direction::West
                },
                output,
                rate: 1.,
            });
        }
    }
    let mut grid = GridBuilder::new();
    for x in [0, 3, 4] {
        grid.place_pipe(ports.pipes.pipe_name().unwrap(), x, 0)
            .unwrap();
    }
    grid.place_pump(ports.pipes.pump_name().unwrap(), 1, 0, Direction::East)
        .unwrap();
    for x in 0..=4 {
        grid.place_pipe(ports.pipes.pipe_name().unwrap(), x, 2)
            .unwrap();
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
    grid.place_pipe_to_ground(
        ports.pipes.underground_pipe_name().unwrap(),
        1,
        0,
        Direction::West,
    )
    .unwrap();
    grid.place_pipe_to_ground(
        ports.pipes.underground_pipe_name().unwrap(),
        8,
        0,
        Direction::East,
    )
    .unwrap();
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
fn renamed_pipe_network_uses_selected_contacts_and_segment_limits() {
    use super::{Direction, GridBuilder};
    use serde_json::json;
    let mut raw = json!({
        "utility-constants":{"default":{"default_pipeline_extent":32}},
        "pipe":{"ring":{"tile_width":1,"tile_height":1,"fluid_box":{
            "max_pipeline_extent":8,"volume":40,
            "pipe_connections":[{"direction":0,"position":[0,0]}, {"direction":4,"position":[0,0]},
                {"direction":8,"position":[0,0]}, {"direction":12,"position":[0,0]}]}}},
        "pipe-to-ground":{"shaft":{"tile_width":1,"tile_height":1,"fluid_box":{
            "volume":35, "pipe_connections":[{"direction":0,"position":[0,0]},
                {"direction":8,"position":[0,0],"connection_type":"underground","max_underground_distance":22}]}}},
        "pump":{"relay":{"tile_width":1,"tile_height":2,"energy_source":{"type":"electric"},
            "pumping_speed":1.5,"fluid_box":{"volume":80,"pipe_connections":[
                {"direction":0,"position":[0,-0.5],"flow_direction":"output"},
                {"direction":8,"position":[0,0.5],"flow_direction":"input"}]}}},
        "assembling-machine":{"sink":{"tile_width":1,"tile_height":1,"fluid_boxes":[
            {"production_type":"input","max_pipeline_extent":3,"pipe_connections":[{"direction":4,"position":[0,0]}]}
        ]}}
    });
    // The fastest named device has incompatible geometry.
    raw["pump"]["pump"] = raw["pump"]["relay"].clone();
    raw["pump"]["pump"]["pumping_speed"] = 100.into();
    raw["pump"]["pump"]["fluid_box"]["pipe_connections"][1]["direction"] = 4.into();
    raw["pipe"]["thin"] = raw["pipe"]["ring"].clone();
    raw["pipe"]["thin"]["fluid_box"]["max_pipeline_extent"] = 2.into();
    raw["pipe"]["thin"]["fluid_box"]["volume"] = 12.into();
    raw["pump"]["assist"] = raw["pump"]["relay"].clone();
    raw["pump"]["assist"]["pumping_speed"] = 0.125.into();
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::for_store(&store);
    let catalog = crate::LogisticsCatalog::from_store(&store, &ports, None);
    let family = &catalog.pipes;
    assert_eq!(family, &ports.pipes);
    assert_eq!(family.pipe_name(), Some("ring"));
    assert_eq!(family.underground_pipe_name(), Some("shaft"));
    assert_eq!(family.underground_span(), Some(22));
    assert_eq!(family.pump_name(), Some("relay"));
    assert_eq!(family.pump_capacity(), Some(90.));
    assert_eq!(family.pipeline_extent(), Some(8));
    let check = |n, span| {
        let mut grid = GridBuilder::new();
        grid.place_rect("sink", 0, 0, 1, 1, None, |_| {}).unwrap();
        for x in 1..=n {
            grid.place_pipe(family.pipe_name().unwrap(), x, 0).unwrap();
        }
        let tunnel = family.underground_pipe_name().unwrap();
        grid.place_pipe_to_ground(tunnel, 0, 3, Direction::West)
            .unwrap();
        grid.place_pipe_to_ground(tunnel, span, 3, Direction::East)
            .unwrap();
        let bp = super::grid_to_bp("custom line", grid);
        crate::topology::verify_transport(&bp, None, &ports, &LayoutOptions::default())
    };
    let legal = check(2, 22);
    assert!(legal.fluids.is_empty(), "{:?}", legal.fluids);
    assert_eq!(legal.max_pipe_extent, 23);
    assert!(legal.pipeline_extent_exceeded.is_none());
    // The smaller flow now exceeds its own inlet's limit, even though
    // the largest network is unchanged and still individually legal.
    assert!(check(3, 22).pipeline_extent_exceeded.is_some());
    assert_eq!(check(2, 23).fluids.len(), 2);
    let none = ports.pipe_family(|_| false);
    assert_eq!(none, crate::PipeFamily::default());

    // An import need not contain the router's preferred equipment. Sum
    // the actual pipe volumes and limit the route by the actual pump.
    let deliver = |pump: &str, rate: f64| {
        let mut grid = GridBuilder::new();
        grid.place_pipe("thin", 0, 0).unwrap();
        grid.place_pipe("ring", 1, 0).unwrap();
        grid.place_pump(pump, 2, 0, Direction::East).unwrap();
        grid.place_pipe("ring", 4, 0).unwrap();
        let bp = super::grid_to_bp("mixed tiers", grid);
        let volumes = crate::topology::pipe_volumes(&bp, &ports);
        assert_eq!(volumes[&bp.entities[0].entity_number], 52.);
        let mut plan = crate::FactoryPlan::default();
        plan.external_fluids.push(("water".into(), rate));
        plan.target_outputs.push(("fluid:water".into(), rate));
        let mut layout = crate::LayoutReport::default();
        for output in [false, true] {
            layout.fluid_ports.push(crate::ProductionPort {
                resource: "water".into(),
                y: 0,
                x: if output { 4 } else { 0 },
                side: if output {
                    Direction::East
                } else {
                    Direction::West
                },
                output,
                rate,
            });
        }
        crate::topology::verify_transport(
            &bp,
            Some((&plan, &layout)),
            &ports,
            &LayoutOptions::default(),
        )
        .fluids
    };
    assert_eq!(deliver("relay", 9.), Vec::<String>::new());
    assert_eq!(deliver("assist", 7.5), Vec::<String>::new());
    assert!(
        deliver("assist", 9.)
            .iter()
            .any(|err| err.contains("泵送能力不足"))
    );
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
    check_water_inlet(90.into(), 15.into());
}

#[test]
fn sandbox_preserves_a_fractional_inlet_and_rejects_its_rounded_neighbour() {
    check_water_inlet(Temperature::new(90.125).unwrap(), 90.into());
}

fn check_water_inlet(selected: Temperature, other: Temperature) {
    use metatorio_runtime::document::ExternalInput;
    let (store, ports) = data();
    let (mut doc, mut status) = solved(&[("sulfur", "chemical-plant", 1.)]);
    let water = |temp: Temperature| DualVar::Fluid {
        name: "water".into(),
        temperature: temp.point(),
    };
    doc.external_inputs = [other, selected]
        .map(|temp| ExternalInput {
            flow: water(temp),
            ..Default::default()
        })
        .to_vec();
    if let SolveStatus::Solved { flows, .. } = &mut status {
        flows.push(FlowBalance {
            flow: water(selected),
            amount: -30.,
        });
    }
    let opts = LayoutOptions {
        include_sandbox_io: true,
        ..Default::default()
    };
    let build = |doc: &FactoryFrame| {
        build_factory_blueprint(doc, &status, store, ports, &GameState::default(), &opts)
    };
    let out = build(&doc).unwrap();
    assert_eq!(out.plan.fluid_temperatures["water"], selected.point());
    assert!(out.verification.passed, "{:?}", out.verification);
    assert!(
        out.blueprint
            .entities
            .iter()
            .filter_map(|e| e.infinity_settings.as_ref())
            .any(|s| s["name"] == "water" && s["temperature"].as_f64() == Some(selected.degrees()))
    );
    let mut bad = out.blueprint.clone();
    let water_source = bad
        .entities
        .iter_mut()
        .filter_map(|e| e.infinity_settings.as_mut())
        .find(|s| s["name"] == "water")
        .unwrap();
    water_source["temperature"] = serde_json::json!(other);
    let check = crate::verify_generated(&bad, &opts, &out.plan, &out.layout_report, store, ports);
    assert!(
        !check.passed
            && check
                .fluid_transport_errors
                .iter()
                .any(|s| s.contains("water"))
    );
    doc.targets.push(FlowTarget {
        flow: water(other),
        amount: 1.0,
        ..Default::default()
    });
    assert!(build(&doc).is_err());
    assert!(matches!(
        crate::extract::unsplit_plan(&doc, &status, store, ports, &GameState::default(), &opts),
        Err(crate::ExtractError::Temperature(_))
    ));
}

#[test]
fn a_fluid_target_has_a_physical_drain_and_cannot_be_relabelled() {
    let (store, ports) = data();
    let (mut doc, status) = solved(&[("basic-oil-processing", "oil-refinery", 1.)]);
    doc.targets.push(FlowTarget {
        flow: DualVar::Fluid {
            name: "petroleum-gas".into(),
            temperature: Temperature::from(25).point(),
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
    *temperature = Temperature::from(150).point();
    let result =
        crate::extract::unsplit_plan(&doc, &status, store, ports, &GameState::default(), &options);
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
    assert!(result.is_err());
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
        let report =
            crate::verify_generated(&bp, &options, &out.plan, &out.layout_report, store, ports);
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
    let get = |doc: &FactoryFrame, status: &SolveStatus| {
        crate::extract::unsplit_plan(doc, status, store, ports, &game, &LayoutOptions::default())
            .map(|e| e.plan)
    };
    assert!(matches!(
        get(&doc, &status),
        Err(crate::ExtractError::Fuel(_))
    ));
    let mut fuel = MechanicEntry::default();
    fuel.id.0 = 2;
    fuel.mechanic = LocalActivity::item_fuel(metatorio_core::ItemFuelMechanic {
        item: IdWithQuality::new("coal", "rare"),
    });
    let SolveStatus::Solved { mechanics, .. } = &mut status else {
        unreachable!()
    };
    mechanics.push(MechanicSolution {
        mechanic: fuel.id,
        amount: 0.0225,
        cost: 0.,
        fuel_draws: None,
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
fn imported_fuel_is_limited_to_the_solved_class_and_energy() {
    use metatorio_runtime::document::ExternalInput;
    let (store, ports) = data();
    let (mut doc, mut status) = solved(&[("iron-plate", "stone-furnace", 1.)]);
    let key = DualVar::ItemFuel {
        category: vec!["chemical".into()],
        has_burnt_result: false,
    };
    let balance = |flow, amount| FlowBalance { flow, amount };
    let get = |doc: &FactoryFrame, status: &SolveStatus| {
        crate::extract::unsplit_plan(
            doc,
            status,
            store,
            ports,
            &GameState::default(),
            &LayoutOptions::default(),
        )
        .map(|e| e.plan)
    };
    let set = |status: &mut SolveStatus, b| {
        let SolveStatus::Solved { flows, .. } = status else {
            unreachable!()
        };
        *flows = vec![b];
    };
    set(&mut status, balance(key.clone(), -89_000.));
    let err = get(&doc, &status).unwrap_err().to_string();
    assert!(
        err.contains("iron-plate") && err.contains("stone-furnace") && err.contains("1000.000 W"),
        "{err}"
    );
    set(
        &mut status,
        balance(
            DualVar::ItemFuel {
                category: vec!["chemical".into(), "other".into()],
                has_burnt_result: false,
            },
            -90_000.,
        ),
    );
    assert!(get(&doc, &status).is_err(), "no transitive loans");
    set(&mut status, balance(key.clone(), -90_000.));
    doc.external_inputs.push(ExternalInput {
        flow: DualVar::Item(IdWithQuality::new("wood", "rare")),
        ..Default::default()
    });
    let plan = get(&doc, &status).unwrap();
    assert_eq!(plan.inferred_fuels, vec![("wood@rare".into(), 0.045)]);
    assert!(plan.external_items.contains(&plan.inferred_fuels[0]));
    doc.strict_source = true;
    assert!(
        get(&doc, &status).is_err(),
        "external wood alone cannot fund a strict abstract balance"
    );
    doc.external_inputs.push(ExternalInput {
        flow: key,
        ..Default::default()
    });
    assert!(get(&doc, &status).is_ok());
    let supply = DualVar::ItemFuelSupply {
        category: vec!["chemical".into()],
        has_burnt_result: false,
    };
    set(&mut status, balance(supply.clone(), -90_000.));
    assert!(get(&doc, &status).is_err());
    doc.external_inputs.push(ExternalInput {
        flow: supply,
        ..Default::default()
    });
    assert_eq!(
        get(&doc, &status).unwrap().inferred_fuels,
        plan.inferred_fuels
    );
}

#[test]
fn burner_never_invents_fuel_for_a_real_provider_or_uses_a_target_product() {
    let (store, ports) = data();
    let (mut doc, mut status) = solved(&[("iron-plate", "stone-furnace", 1.)]);
    let SolveStatus::Solved { flows, .. } = &mut status else {
        unreachable!()
    };
    flows.push(FlowBalance {
        flow: DualVar::ItemFuel {
            category: vec!["chemical".into()],
            has_burnt_result: false,
        },
        amount: -90_000.,
    });
    let get = |doc: &FactoryFrame| {
        crate::extract::unsplit_plan(
            doc,
            &status,
            store,
            ports,
            &GameState::default(),
            &LayoutOptions::default(),
        )
    };
    let mut fuel = MechanicEntry::default();
    fuel.id.0 = 2;
    fuel.mechanic = LocalActivity::item_fuel(metatorio_core::ItemFuelMechanic {
        item: IdWithQuality::new("coal", "normal"),
    });
    doc.mechanics.push(fuel);
    assert!(matches!(get(&doc), Err(crate::ExtractError::Fuel(_))));
    doc.mechanics[1].enabled = false;
    assert!(get(&doc).is_ok());
    doc.targets.push(FlowTarget {
        flow: item("coal"),
        amount: 1.,
        ..Default::default()
    });
    assert!(matches!(get(&doc), Err(crate::ExtractError::Fuel(_))));
}

#[test]
fn explicit_machine_fuel_works_without_a_conversion_column() {
    let (store, ports) = data();
    let (mut doc, status) = solved(&[("iron-plate", "stone-furnace", 1.)]);
    let mut options = LayoutOptions::default();
    options.search.placement_trials = 0;
    let get = |doc: &FactoryFrame| {
        build_factory_blueprint(doc, &status, store, ports, &GameState::default(), &options)
    };
    let set = |doc: &mut FactoryFrame, name| {
        *doc.mechanics[0].mechanic.fuel_mut().unwrap() = Some(metatorio_core::Fuel::Item {
            item: IdWithQuality::new(name, "normal"),
        });
    };
    set(&mut doc, "solid-fuel");
    let bp = get(&doc).unwrap();
    assert!(bp.verification.passed);
    assert!(bp.plan.inferred_fuels.is_empty());
    assert!(
        bp.plan
            .external_items
            .contains(&("solid-fuel".into(), 0.0075))
    );
    for bad in ["uranium-fuel-cell", "stone", "unknown"] {
        set(&mut doc, bad);
        assert!(get(&doc).is_err(), "{bad}");
    }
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
            .item_ports
            .iter_mut()
            .find(|l| l.resource == "iron-gear-wheel")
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
        for col in lane.x + 1..x {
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
        lane.side = dir;
        lane.x = x;
        lane.y = y;
        layout.bounding_box.2 = x;
        layout.bounding_box.1 = layout.bounding_box.1.min(y);
        layout.bounding_box.3 = layout.bounding_box.3.max(y);
        let exits: Vec<_> = layout
            .item_ports
            .iter()
            .filter(|p| p.output)
            .map(|p| (p.resource.as_str(), p.x, p.y))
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
fn meter_wires_follow_belt_ids_quality_and_reader_reach() {
    use super::{Direction, GridBuilder};
    use crate::layout::freshness;
    let (_, ports) = data();
    let options = LayoutOptions::default();
    let spec = options.effective_belt_spec();
    let mut plan = super::many_plan(1, 1);
    let mut layout = crate::LayoutReport::default();
    let key = "biter-egg@rare";
    plan.external_items = vec![(key.into(), 0.25)];
    layout.item_ports.push(crate::ProductionPort {
        resource: key.into(),
        x: 0,
        y: 1,
        side: Direction::West,
        output: false,
        rate: 0.25,
    });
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
    let mut layout = crate::LayoutReport::default();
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
fn imported_factory_uses_rotated_crafting_prototype_even_without_fluid_ports() {
    use super::{Direction, GridBuilder};
    let raw = serde_json::json!({
        "inserter": {"custom-pickup": {
            "pickup_position": [0, -1], "insert_position": [0, 1],
            "rotation_speed": 0.04, "extension_speed": 0.1, "energy_source": {"type": "electric"}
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
    grid.place_rect(
        &options.pole.as_ref().unwrap().name,
        1,
        2,
        1,
        1,
        None,
        |_| {},
    )
    .unwrap();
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
#[test]
fn bounds_cover_the_power_grid_and_apply_before_the_search_selects_a_winner() {
    let (store, ports) = data();
    let (doc, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.0)]);
    let mut opts = LayoutOptions::default();
    let build = |opt: &LayoutOptions| {
        build_factory_blueprint(&doc, &status, store, ports, &GameState::default(), opt)
    };
    let base = build(&opts).unwrap();
    let l = &base.layout_report;
    assert!(l.routed_candidates > 0 && l.rejected_by_limits == 0);
    let (w, h) = l.dimensions();
    opts.search.max_width = Some(w);
    opts.search.max_height = Some(h);
    opts.search.max_extra_machines = Some(0);
    let exact = build(&opts).unwrap();
    assert_eq!(base.blueprint_string, exact.blueprint_string);
    opts.search.max_width = Some(1);
    assert!(build(&opts).unwrap_err().contains("限制"));
    opts.search.max_width = None;
    opts.search.max_height = Some(1);
    assert!(build(&opts).unwrap_err().contains("限制"));
}

#[test]
fn only_placed_towers_and_installed_modules_need_to_exist() {
    let (store, ports) = data();
    let game = GameState::default();
    let opts = LayoutOptions::default();
    let plan = |name: &str, count, n| {
        let (mut doc, status) = solved(&[("iron-gear-wheel", "assembling-machine-3", 1.)]);
        doc.mechanics[0]
            .mechanic
            .modules_mut()
            .unwrap()
            .beacons
            .push(metatorio_core::BeaconConfig {
                beacon: name.into(),
                count,
                share: 1.,
                modules: vec![("absent-module".into(), n)],
            });
        crate::extract::production_plan(&doc, &status, store, ports, &game, &opts)
    };
    assert!(
        plan("absent-beacon", 0, 1).unwrap().branches[0]
            .beacon
            .is_none()
    );
    assert!(
        plan("absent-beacon", 1, 0)
            .unwrap_err()
            .to_string()
            .contains("absent-beacon")
    );
    assert!(
        plan("beacon", 1, 1)
            .unwrap_err()
            .to_string()
            .contains("absent-module")
    );
    let idle = plan("beacon", 1, 0).unwrap();
    assert!(
        idle.branches[0]
            .beacon
            .as_ref()
            .unwrap()
            .modules_per_beacon
            .is_empty()
    );
}

#[test]
fn out_of_range_blueprint_stack_never_aliases_slot_zero() {
    use crate::schema::*;
    let module = ("speed-module".to_owned(), "normal".to_owned());
    let requests = build_module_insert_plans(
        &vec![module; usize::from(u16::MAX) + 2],
        INVENTORY_ASSEMBLING_MACHINE_MODULES,
    );
    let slots = &requests[0].items.in_inventory;
    let last = slots.last().unwrap();
    assert_ne!(
        slots[0], *last,
        "a wrapped slot would silently overwrite the first request"
    );
    assert_eq!(
        serde_json::to_value(&slots[usize::from(u16::MAX)]).unwrap()["stack"],
        u16::MAX
    );
    assert!(serde_json::to_value(last).is_err());
    assert!(serde_json::from_str::<InventoryPosition>(r#"{"inventory":4,"stack":65536}"#).is_err());
}
