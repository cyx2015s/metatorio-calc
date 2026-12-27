//! A force changes its active recipe and the intrinsic speed of a press.
//! Keep both real recipe names, so a stale plan cannot pass by aliasing.
use super::*;
use crate::extract::production_plan;
use metatorio_data::profile::{context_id, materialize};
use serde_json::{Value, json};

mod channels;
mod restrictions;

fn base_dump() -> Value {
    let recipe = |name: &str| {
        json!({
            "name": name, "category":"crafting", "energy_required":1, "enabled":name == "basic",
            "ingredients":[{"type":"item","name":"feed","amount":1}],
            "results":[{"type":"item","name":"part","amount":1}]
        })
    };
    json!({
        "recipe":{"basic": recipe("basic"), "advanced": recipe("advanced")},
        "item":{"feed":{"name":"feed","stack_size":100},"part":{"name":"part","stack_size":100}},
        "assembling-machine":{"press":{
            "name":"press","crafting_categories":["crafting"],"crafting_speed":1,
            "energy_usage":"100kW","energy_source":{"type":"electric"},
            "collision_box":[[-1.2,-1.2],[1.2,1.2]],
            "effect_receiver":{"base_effect":{"speed":0.25}}
        }},
        "inserter":{"fast-inserter":{
            "name":"fast-inserter","pickup_position":[0,-1],"insert_position":[0,1],
            "rotation_speed":0.04,"energy_source":{"type":"electric"}
        }},
        "quality":{"normal":{"name":"normal","level":0}}
    })
}

fn apply(base: &Value, selection: Value) -> Value {
    let raw = serde_json::to_vec(base).unwrap();
    let rules = json!({
        "version":1,"base_context":context_id(&raw),"save":"fixture","force":"player","revision":"1",
        "selections":[selection]
    });
    let projected = materialize(&raw, &rules.to_string()).unwrap();
    serde_json::from_slice(&projected).unwrap()
}

fn dumps() -> (Value, Value) {
    let base = base_dump();
    let projected = apply(
        &base,
        json!({
            "source":"demo","choice":"advanced",
            "recipe_replacements":[{"from":"basic","to":"advanced"}],
            "machine_base_effects":[{"machine":"press","speed":0.5}]
        }),
    );
    (base, projected)
}

fn replacement(message: &str) -> bool {
    message.contains("basic") && message.contains("advanced")
}

#[test]
fn enabled_recipe_is_checked_before_filtering_sparse_loads_or_trying_another_router() {
    let (_, effective) = dumps();
    let store = PrototypeStore::load(&effective).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&effective);
    let game = GameState::default();
    let options = LayoutOptions::default();
    for amount in [Some(1.), Some(1e-12), Some(0.), None] {
        let (doc, mut status) = solved(&[
            ("advanced", "press", 1.),
            ("basic", "press", amount.unwrap_or_default()),
        ]);
        if amount.is_none()
            && let SolveStatus::Solved { mechanics, .. } = &mut status
        {
            mechanics.pop();
        }
        let err = production_plan(&doc, &status, &store, &ports, &game, &options).unwrap_err();
        assert!(matches!(err, crate::ExtractError::Mechanic(_)));
        let build = build_factory_blueprint(&doc, &status, &store, &ports, &game, &options);
        for message in [err.to_string(), build.unwrap_err()] {
            assert!(
                message.contains("#2") && replacement(&message),
                "{amount:?} {message}"
            );
        }
    }
}

#[test]
fn a_sparse_solution_cannot_hide_a_retired_fixed_recipe() {
    let mut base = base_dump();
    base["assembling-machine"]["fixed"] = json!({
        "crafting_categories":["crafting"],"fixed_recipe":"basic","crafting_speed":1
    });
    let effective = apply(
        &base,
        json!({
            "source":"demo","choice":"advanced",
            "recipe_replacements":[{"from":"basic","to":"advanced"}]
        }),
    );
    let store = PrototypeStore::load(&effective).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&effective);
    let game = GameState::default();
    let options = LayoutOptions::default();
    let (mut doc, mut status) = solved(&[("advanced", "press", 1.), ("advanced", "fixed", 0.)]);
    let SolveStatus::Solved { mechanics, .. } = &mut status else {
        unreachable!()
    };
    mechanics.pop();
    for reason in [
        production_plan(&doc, &status, &store, &ports, &game, &options)
            .unwrap_err()
            .to_string(),
        build_factory_blueprint(&doc, &status, &store, &ports, &game, &options).unwrap_err(),
    ] {
        assert!(
            reason.contains("#2") && reason.contains("fixed") && replacement(&reason),
            "{reason}"
        );
    }
    doc.mechanics[1].enabled = false;
    production_plan(&doc, &status, &store, &ports, &game, &options).unwrap();
}

#[test]
fn disabled_old_row_does_not_block_the_new_rates_but_old_exports_fail_reverification() {
    let (base, mut effective) = dumps();
    let game = GameState::default();
    let options = LayoutOptions::default();
    let (mut doc, status) = solved(&[("advanced", "press", 1.), ("basic", "press", 0.)]);
    doc.mechanics[1].enabled = false;
    let store = PrototypeStore::load(&effective).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&effective);
    let plan = production_plan(&doc, &status, &store, &ports, &game, &options).unwrap();
    let fresh = build_factory_blueprint(&doc, &status, &store, &ports, &game, &options).unwrap();
    assert!(fresh.verification.passed, "{:?}", fresh.verification);
    for plan in [&plan, &fresh.plan] {
        assert_eq!(plan.profile_id, store.profile_id());
        assert_eq!(plan.branches.len(), 1);
        assert_eq!(plan.branches[0].recipe, "advanced");
        // 1 craft/s × (1 + 0.5), replacing the old 0.25 bonus.
        assert_eq!(plan.branches[0].item_outputs, [("part".to_owned(), 1.5)]);
    }

    let (old_doc, old_status) = solved(&[("basic", "press", 1.)]);
    let old_ports = FluidPortRegistry::from_raw_dump(&base);
    let old = build_factory_blueprint(
        &old_doc,
        &old_status,
        &PrototypeStore::load(&base).unwrap(),
        &old_ports,
        &game,
        &options,
    )
    .unwrap();
    assert!(old.verification.passed, "{:?}", old.verification);
    let legacy = serde_json::to_value(&old.plan).unwrap();
    assert!(legacy.get("profile_id").is_none());
    let legacy: crate::FactoryPlan = serde_json::from_value(legacy).unwrap();
    assert_eq!(legacy.profile_id, None);
    // Removing an annotation cannot hide the recipe retained in the plan.
    let mut stripped = old.blueprint.clone();
    for e in &mut stripped.entities {
        e.recipe = None;
    }
    for report in [
        // Even a retained copy of the old ports must not hide the new typed store.
        crate::verify_generated(
            &old.blueprint,
            &options,
            &old.plan,
            &old.layout_report,
            &store,
            &old_ports,
        ),
        crate::verify_generated(
            &stripped,
            &options,
            &old.plan,
            &old.layout_report,
            &store,
            &ports,
        ),
        crate::verify_blueprint_with_prototypes(&old.blueprint, &options, &ports),
    ] {
        assert!(!report.passed, "{report:?}");
        assert!(
            report.item_transport_errors.iter().any(|e| replacement(e)),
            "{report:?}"
        );
    }

    // A broken stamp must not turn into a registry with no replacement rules.
    effective["recipe"]["advanced"]["enabled"] = false.into();
    let corrupt = FluidPortRegistry::from_raw_dump(&effective);
    let err = production_plan(&doc, &status, &store, &corrupt, &game, &options).unwrap_err();
    let report = crate::verify_blueprint_with_prototypes(&fresh.blueprint, &options, &corrupt);
    assert!(!report.passed && report.item_transport_errors.contains(&err.to_string()));
}

#[test]
fn same_names_do_not_prove_the_same_operating_point() {
    let base = base_dump();
    let project = |speed: f64, consumption: f64| {
        apply(
            &base,
            json!({
                "source":"demo","choice":"bonuses",
                "machine_base_effects":[{"machine":"press","speed":speed,"consumption":consumption}]
            }),
        )
    };
    let dump = project(0.5, 0.);
    let store = PrototypeStore::load(&dump).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let game = GameState::default();
    let options = LayoutOptions::default();
    let (doc, status) = solved(&[("basic", "press", 1.)]);
    let old = build_factory_blueprint(&doc, &status, &store, &ports, &game, &options).unwrap();
    let bp = crate::decode_blueprint_string(&old.blueprint_string).unwrap();
    let mut serialized = serde_json::to_value(&old.plan).unwrap();
    let recovered: crate::FactoryPlan = serde_json::from_value(serialized.clone()).unwrap();
    assert!(recovered.profile_id.is_some());
    let verify =
        |plan: &crate::FactoryPlan, context: &PrototypeStore, registry: &FluidPortRegistry| {
            crate::verify_generated(&bp, &options, plan, &old.layout_report, context, registry)
        };
    let same = verify(&recovered, &store, &ports);
    assert!(same.passed, "{same:?}");
    let imported = crate::verify_blueprint_with_prototypes(&bp, &options, &ports);
    assert!(!imported.passed && imported.unverified.iter().any(|m| m.contains("生产计划")));
    serialized.as_object_mut().unwrap().remove("profile_id");
    let legacy = serde_json::from_value(serialized).unwrap();
    assert!(!verify(&legacy, &store, &ports).passed);

    // Deliberately retain the same save, force, revision and choice labels.
    for other in [project(0.25, 0.), project(0.5, 0.25), base] {
        let next = PrototypeStore::load(&other).unwrap();
        let registry = FluidPortRegistry::from_raw_dump(&other);
        assert_ne!(next.profile_id(), recovered.profile_id);
        for wrong in [
            verify(&recovered, &next, &registry),
            verify(&recovered, &store, &registry),
        ] {
            assert!(
                !wrong.passed
                    && wrong
                        .item_transport_errors
                        .iter()
                        .any(|m| m.contains("规则档")),
                "{wrong:?}"
            );
        }
        assert!(production_plan(&doc, &status, &store, &registry, &game, &options).is_err());
        assert!(build_factory_blueprint(&doc, &status, &next, &ports, &game, &options).is_err());
    }
}

#[test]
fn every_quality_slot_is_requested_and_a_missing_mod_breaks_replay() {
    let mut data = base_dump();
    let press = &mut data["assembling-machine"]["press"];
    press["module_slots"] = json!(16);
    press["quality_affects_module_slots"] = json!(true);
    press["module_slots_quality_bonus"] = json!({"normal":9});
    data["module"]["boost"] =
        json!({"name":"boost","category":"speed","tier":1,"effect":{"speed":0.01}});
    let store = PrototypeStore::load(&data).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&data);
    let game = GameState::default();
    let opts = LayoutOptions::default();
    let (mut doc, status) = solved(&[("basic", "press", 1.)]);
    let Mechanic::Recipe(row) = &mut doc.mechanics[0].mechanic else {
        unreachable!()
    };
    row.module_config.modules = vec!["boost".into(); 25];
    let generated = build_factory_blueprint(&doc, &status, &store, &ports, &game, &opts).unwrap();
    assert!(
        generated.verification.passed,
        "{:?}",
        generated.verification
    );
    let branch = &generated.plan.branches[0];
    assert_eq!(branch.machine_modules.len(), 25);
    assert!((branch.item_outputs[0].1 - 1.5).abs() < 1e-9);
    let bp = crate::decode_blueprint_string(&generated.blueprint_string).unwrap();
    let press = bp.entities.iter().find(|e| e.name == "press").unwrap();
    let [request] = press.items.as_slice() else {
        panic!("expected one module type")
    };
    assert_eq!(request.id.name, "boost");
    assert_eq!(request.items.in_inventory.len(), 25);
    for (i, slot) in request.items.in_inventory.iter().enumerate() {
        assert_eq!(slot.stack, i);
        assert_eq!(slot.count, Some(1));
    }

    // An old branch and its encoded requests can still agree after a mod is removed.
    data.as_object_mut().unwrap().remove("module");
    let missing = PrototypeStore::load(&data).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&data);
    let error = production_plan(&doc, &status, &missing, &ports, &game, &opts).unwrap_err();
    assert!(error.to_string().contains("boost"), "{error}");
    assert!(build_factory_blueprint(&doc, &status, &missing, &ports, &game, &opts).is_err());
    let report = crate::verify_generated(
        &bp,
        &opts,
        &generated.plan,
        &generated.layout_report,
        &missing,
        &ports,
    );
    assert!(
        !report.passed
            && report
                .item_transport_errors
                .iter()
                .any(|m| m.contains("boost")),
        "{report:?}"
    );
}

#[test]
fn absent_mod_quality_is_not_an_implicit_normal_blueprint_request() {
    let mut raw = base_dump();
    raw["assembling-machine"]["press"]["module_slots"] = json!(1);
    raw["module"]["boost"] =
        json!({"name":"boost","category":"speed","tier":1,"effect":{"speed":0.01}});
    // The old mod contributed an extra grade. A dangling progression
    // link is not proof that the game can build or insert it.
    raw["quality"]["normal"]["next"] = json!("mod-grade");
    let missing = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let game = GameState::default();
    let options = LayoutOptions::default();
    for field in ["machine", "recipe", "module"] {
        let (mut doc, status) = solved(&[("basic", "press", 1.)]);
        let Mechanic::Recipe(row) = &mut doc.mechanics[0].mechanic else {
            unreachable!()
        };
        row.module_config.modules = vec!["boost".into()];
        let entry = match field {
            "machine" => &mut row.machine,
            "recipe" => &mut row.recipe,
            _ => &mut row.module_config.modules[0],
        };
        entry.quality = "mod-grade".into();
        let err = production_plan(&doc, &status, &missing, &ports, &game, &options).unwrap_err();
        assert!(err.to_string().contains("mod-grade"), "{field}: {err}");
    }
}
