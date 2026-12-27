use super::*;
use crate::schema::{Blueprint, BlueprintEntity, build_module_insert_plans};
use metatorio_runtime::analysis::{Budget, Indicator};

fn projection() -> Value {
    let mut base = base_dump();
    let mut upgraded = base["assembling-machine"]["press"].clone();
    upgraded["name"] = "upgraded".into();
    upgraded["effect_receiver"]["uses_beacon_effects"] = true.into();
    base["assembling-machine"]["upgraded"] = upgraded;
    base["assembling-machine"]["fixed"] = json!({
        "crafting_categories":["crafting"],"fixed_recipe":"advanced","crafting_speed":1
    });
    base["module"]["script-module"] =
        json!({"hidden":true,"category":"speed","effect":{"speed":0.25}});
    base["beacon"]["script-tower"] = json!({
        "hidden":true,"module_slots":1,"distribution_effectivity":1.0,
        "energy_source":{"type":"void"}
    });
    let bytes = serde_json::to_vec(&base).unwrap();
    let rules = json!({
        "version":2,"base_context":context_id(&bytes),"save":"fixture","force":"player","revision":"1",
        "selections":[{"source":"demo","choice":"new",
            "machine_replacements":[{"from":"press","to":"upgraded"}],
            "disabled_recipes":["advanced"],
            "reserved_modules":["script-module"],
            "reserved_beacons":["script-tower"],
            "scripted_beacons":[{"machine":"upgraded","beacon":"script-tower","module":"script-module"}]
        }]
    });
    serde_json::from_slice(&materialize(&bytes, &rules.to_string()).unwrap()).unwrap()
}

#[test]
fn scripted_bonus_changes_rates_without_placing_a_script_owned_tower() {
    let effective = projection();
    let store = PrototypeStore::load(&effective).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&effective);
    let (doc, status) = solved(&[("basic", "upgraded", 1.)]);
    let fresh = build_factory_blueprint(
        &doc,
        &status,
        &store,
        &ports,
        &GameState::default(),
        &LayoutOptions::default(),
    )
    .unwrap();
    assert!(fresh.verification.passed, "{:?}", fresh.verification);
    let branch = &fresh.plan.branches[0];
    // One craft/s + 25% intrinsic speed + 25% from the force's script.
    assert_eq!(branch.item_outputs, [("part".to_owned(), 1.5)]);
    assert!(branch.beacon.is_none() && branch.machine_modules.is_empty());
    assert!(
        fresh
            .blueprint
            .entities
            .iter()
            .all(|e| e.name != "script-tower"
                && e.items.iter().all(|i| i.id.name != "script-module"))
    );
}

#[test]
fn imported_layouts_cannot_reintroduce_retired_names_or_script_materials() {
    let effective = projection();
    let ports = FluidPortRegistry::from_raw_dump(&effective);
    let options = LayoutOptions::default();
    let mut bp = Blueprint::new("snapshot", None, vec![]);
    let valid = BlueprintEntity::new(1, "upgraded", 1.5, 1.5);
    bp.entities.push(valid.clone());
    let report = crate::verify_blueprint_with_prototypes(&bp, &options, &ports);
    assert!(report.unverified.iter().any(|s| s.contains("生产计划")));
    for (name, recipe, module, expected) in [
        ("press", None, false, "upgraded"),
        ("fixed", None, false, "advanced"),
        ("upgraded", Some("advanced"), false, "advanced"),
        ("script-tower", None, false, "script-tower"),
        ("upgraded", Some("basic"), true, "script-module"),
    ] {
        let mut entity = valid.clone();
        entity.name = name.into();
        entity.recipe = recipe.map(String::from);
        if module {
            entity.items =
                build_module_insert_plans(&[("script-module".into(), "normal".into())], 4);
        }
        bp.entities[0] = entity;
        let report = crate::verify_blueprint_with_prototypes(&bp, &options, &ports);
        // Missing production evidence alone is only unverified; these
        // explicit references must be concrete errors.
        assert!(
            report
                .item_transport_errors
                .iter()
                .any(|s| s.contains(expected)),
            "{report:?}"
        );
        assert!(!report.passed);
    }
}

#[test]
fn sparse_status_and_layout_cannot_hide_stale_loadouts_or_limits() {
    let effective = projection();
    let store = PrototypeStore::load(&effective).unwrap();
    assert!(!store.has_recipe_replacements());
    let ports = FluidPortRegistry::from_raw_dump(&effective);
    let (mut doc, status) = solved(&[("basic", "upgraded", 1.), ("basic", "press", 0.)]);
    let check = |doc: &FactoryDocument| {
        production_plan(
            doc,
            &status,
            &store,
            &ports,
            &GameState::default(),
            &LayoutOptions::default(),
        )
    };
    let problem = check(&doc).unwrap_err().to_string();
    assert!(
        problem.contains("#2") && problem.contains("upgraded"),
        "{problem}"
    );
    let Mechanic::Recipe(stale) = &mut doc.mechanics[1].mechanic else {
        unreachable!()
    };
    stale.machine = "upgraded".into();
    stale.module_config.modules.push("script-module".into());
    assert!(
        check(&doc)
            .unwrap_err()
            .to_string()
            .contains("script-module")
    );
    doc.mechanics[1].enabled = false;
    doc.budgets.push(Budget {
        metric: Indicator::Machine("press".into()),
        min: None,
        max: Some(0.),
        penalty: None,
    });
    assert!(check(&doc).unwrap_err().to_string().contains("upgraded"));
    doc.budgets.clear();
    let mut plan = check(&doc).unwrap();
    let bp = Blueprint::new("no rows", None, vec![]);
    ports
        .check_profile_usage(Some(&store), &bp, Some(&plan))
        .unwrap();
    plan.branches[0]
        .item_inputs
        .push(("script-module@rare".into(), 1.));
    assert!(
        ports
            .check_profile_usage(Some(&store), &bp, Some(&plan))
            .unwrap_err()
            .contains("script-module")
    );
    plan.branches[0].item_inputs.pop();
    plan.branches[0]
        .machine_modules
        .push(("script-module".into(), "normal".into()));
    assert!(
        ports
            .check_profile_usage(Some(&store), &bp, Some(&plan))
            .unwrap_err()
            .contains("script-module")
    );
}
