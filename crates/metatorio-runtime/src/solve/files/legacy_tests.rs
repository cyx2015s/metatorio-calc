//! Old egui snapshots are data, not a relaxed spelling of the current format.
use crate::Runtime;
use metatorio_core::{DualVar, Fuel, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_project::{ProjectImport, migrate::migrate_old_project};
use serde_json::{Value, json};

fn read(rt: &mut Runtime, doc: &Value) -> Result<(), metatorio_factorio_project::RuntimeError> {
    rt.import_project_file(ProjectImport::parse(&doc.to_string())?)
}

#[test]
fn unknown_or_malformed_legacy_constraints_never_commit_a_partial_project() {
    let mut rt = Runtime::new();
    let before = rt.state().checkpoint();
    for (input, key) in [
        (
            json!({"proj":{},"factories":[],"required_extensions":["test:kiln"]}),
            "required_extensions",
        ),
        (
            json!({"proj":{"recipes_disabled":["a"]},"factories":[]}),
            "proj.recipes_disabled",
        ),
        (
            json!({"proj":{"tech_milestones":[["a",7]]},"factories":[]}),
            "tech_milestones",
        ),
        (
            json!({"proj":{},"factories":[{},{"budgets":[{"metric":"machines","max":0}]}]}),
            "factories.1.budgets",
        ),
        (
            json!({"proj":{},"factories":[{"factory":{"station":"orbital"}}]}),
            "factory.station",
        ),
        (
            json!({"proj":{},"factories":[{"target":{"Electricity":1}}]}),
            "target",
        ),
        (
            json!({"proj":{},"factories":[{"target":[[{"FluidFuel":{"filter":1}},2]]}]}),
            "FluidFuel.filter",
        ),
        (
            json!({"proj":{},"factories":[{"instances":[{"hidden":true}]}]}),
            "instances.0",
        ),
        (
            json!({"proj":{},"factories":[{"external":[["Electricity",0,3]]}]}),
            "external",
        ),
        (
            json!({"proj":{},"factories":[{"target_group":[{"maximum":0}]}]}),
            "target_group.0.maximum",
        ),
        (
            json!({"proj":{},"factories":[{"target_group":[{"coefficients":false}]}]}),
            "coefficients",
        ),
        (
            json!({"proj":{},"factories":[{"mechanics":[{"type":"factorio:recipe","instances":[{"max_rate":2}]}]}]}),
            "instances.0.max_rate",
        ),
    ] {
        let err = read(&mut rt, &input).unwrap_err().to_string();
        assert!(err.contains(key), "{key} absent from {err}");
        assert_eq!(rt.state().checkpoint(), before);
    }
}

#[test]
fn legacy_passthrough_flows_keep_known_fields_and_reject_unread_constraints() {
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("old.metatorio");
    let saved = dir.path().join("converted.metatorio");
    let legacy = json!({"proj":{}, "factories":[{}, {
        "target":[[{"HeatAt":{"temperature":200}},1]],
        "external":[[{"ItemFuelSupply":{"category":["chemical"]}},3]],
        "target_group":[{"coefficients":[[{"HeatAt":{"temperature":200}},4]]}],
        "solution":[{},0], "total_flow":{},
        "mechanics":[{"type":"factorio:item-launch","instances":[{"weight_mode":true}]}]
    }]});
    let raw = legacy.to_string();
    fs::write(&source, &raw).unwrap();
    let mut rt = Runtime::new();
    rt.load_document_file(&source).unwrap();
    let id = rt.state().project_rows().next().unwrap().id();
    let imported = rt.document_for_save(id).unwrap();
    let f = imported.projects[0].factories().nth(1).unwrap();
    assert_eq!(f.targets[0].flow, DualVar::heat_at(200.).into());
    assert_eq!(
        f.target_expressions[0].terms[0].flow,
        DualVar::heat_at(200.).into()
    );
    assert_eq!(
        f.external_inputs[0].flow,
        DualVar::item_fuel_supply(["chemical"].into(), false).into()
    );
    rt.save_document_file(id, &saved).unwrap();
    assert_eq!(fs::read_to_string(&source).unwrap(), raw);
    let mut reopened = Runtime::new();
    reopened.load_document_file(&saved).unwrap();
    assert_eq!(reopened.document_for_save(id).unwrap(), imported);

    let current: Value = serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap();
    let invalid = dir.path().join("invalid.metatorio");
    let before = rt.state().checkpoint();
    for (doc, path) in [
        (&legacy, "/factories/1/target/0/0/HeatAt"),
        (&legacy, "/factories/1/external/0/0/ItemFuelSupply"),
        (
            &legacy,
            "/factories/1/target_group/0/coefficients/0/0/HeatAt",
        ),
        (&current, "/projects/0/scopes/1/targets/0/flow/flow/HeatAt"),
        (
            &current,
            "/projects/0/scopes/1/external_inputs/0/flow/flow/ItemFuelSupply",
        ),
        (
            &current,
            "/projects/0/scopes/1/target_expressions/0/terms/0/flow/flow/HeatAt",
        ),
    ] {
        let mut bad = doc.clone();
        bad.pointer_mut(path).unwrap()["station"] = json!("north");
        let raw = bad.to_string();
        fs::write(&invalid, &raw).unwrap();
        for result in [
            rt.load_document_file(&invalid),
            rt.import_document_value(bad),
        ] {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("station"), "{path}: {error}");
            assert_eq!(rt.state().checkpoint(), before);
            assert_eq!(fs::read_to_string(&invalid).unwrap(), raw);
        }
    }
}

#[test]
fn legacy_references_cannot_discard_a_supplied_name_or_quality() {
    let mut rt = Runtime::new();
    read(
        &mut rt,
        &json!({"proj":{}, "factories":[{
            "external":[[{"Entity":["furnace",0]},7]],
            "target_group":[{"coefficients":[[{"Item":{"id":"ore","quality":"rare"}},2]]}],
            "mechanics":[{"type":"factorio:recipe","instances":[{},{"machine":null}]}]
        }]}),
    )
    .unwrap();
    let (_, factory) = rt
        .state()
        .project_rows()
        .next()
        .unwrap()
        .factories()
        .next()
        .unwrap();
    assert_eq!(
        factory.external_input(0),
        (&DualVar::entity("furnace".into()).into(), 7.)
    );
    assert_eq!(
        factory.terms(0).next(),
        Some((&DualVar::item(IdWithQuality::new("ore", "rare")).into(), 2.))
    );
    for i in 0..2 {
        assert_eq!(
            factory.row(i).content.machine,
            Some(&IdWithQuality::default())
        );
    }

    let before = rt.state().checkpoint();
    for (factory, path) in [
        (json!({"target":[[{"Item":null},1]]}), "target.0.0.Item"),
        (
            json!({"external":[[{"Entity":"furnace"},7]]}),
            "external.0.0.Entity",
        ),
        (
            json!({"target_group":[{"coefficients":[[{"Item":"ore"},2]]}]}),
            "target_group.0.coefficients.0.0.Item",
        ),
        (
            json!({"mechanics":[{"type":"factorio:recipe","instances":[{"machine":"m"}]}]}),
            "instances.0.machine",
        ),
        (
            json!({"mechanics":[{"type":"factorio:recipe","instances":[],"machine_preferences":["m"]}]}),
            "machine_preferences.0",
        ),
        (
            json!({"mechanics":[{"type":"factorio:mining","instances":[
                {"module_config":{"modules":[{"id":"speed","quality":"rare","tier":1}]}}
            ]}]}),
            "module_config.modules.0.tier",
        ),
    ] {
        let err = read(&mut rt, &json!({"proj":{}, "factories":[{}, factory]}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("factories.1.") && err.contains(path), "{err}");
        assert_eq!(rt.state().checkpoint(), before);
    }
}

#[test]
fn old_module_lists_preserve_tower_defaults_and_reject_dropped_entries() {
    let mut rt = Runtime::new();
    let draft = |config: Value| {
        json!({"mechanics":[{"type":"factorio:recipe",
        "instances":[{"module_config":config}]}]})
    };
    // Early egui archives stored beacon module totals without a share field.
    let good = draft(json!({"beacons":[{"beacon":["tower",0],"count":2,
        "modules":[[["speed",0],3]]}]}));
    read(&mut rt, &json!({"proj":{}, "factories":[good]})).unwrap();
    let (_, factory) = rt
        .state()
        .project_rows()
        .next()
        .unwrap()
        .factories()
        .next()
        .unwrap();
    let tower = &factory.row(0).content.modules.unwrap().beacons[0];
    assert_eq!(tower.beacon, IdWithQuality::from("tower"));
    assert_eq!((tower.count, tower.share), (2, 1.));
    assert_eq!(tower.modules, vec![(IdWithQuality::from("speed"), 3)]);

    let before = rt.state().checkpoint();
    for (factory, path) in [
        (
            draft(json!({"modules":{"speed":2}})),
            "module_config.modules",
        ),
        (
            draft(json!({"beacons":["tower"]})),
            "module_config.beacons.0",
        ),
        (
            draft(json!({"beacons":[{"modules":[[["speed",0],3,1]]}]})),
            "beacons.0.modules.0",
        ),
        (
            json!({"mechanics":[{"type":"factorio:recipe","instances":[],
                "enumerate_beacons":[{"beacon":["tower",0]}]}]}),
            "enumerate_beacons.0.beacon",
        ),
    ] {
        let err = read(&mut rt, &json!({"proj":{}, "factories":[factory]}))
            .unwrap_err()
            .to_string();
        assert!(err.contains(path), "{path} absent from {err}");
        assert_eq!(rt.state().checkpoint(), before);
    }
}

#[test]
fn legacy_sort_indices_and_both_expression_formats_are_accepted() {
    let mut rt = Runtime::new();
    read(
        &mut rt,
        &json!({"proj":{},"factories":[{
            "instances":[[0,0]],"solution":[{},0],"total_flow":{},"total_flow_sorted_keys":[],
            "mechanics":[{"type":"factorio:recipe","instances":[{"machine":["m",0]}]}],
            "target_group":[
                {"constant":3,"coefficients":{"Electricity":-2}},
                {"constant":2,"coefficients":[["Heat",1]]}
            ]
        }]}),
    )
    .unwrap();
    let (_, f) = rt
        .state()
        .project_rows()
        .next()
        .unwrap()
        .factories()
        .next()
        .unwrap();
    assert_eq!(f.len(), 1);
    for (index, flow, weight) in [(0, DualVar::electricity(), -2.), (1, DualVar::heat(), 1.)] {
        let mut terms = f.terms(index);
        assert_eq!(terms.len(), 1);
        assert_eq!(terms.next(), Some((&flow.into(), weight)));
    }
}

fn fuel_runtime() -> Runtime {
    let burner = json!({"type":"fluid","burns_fluid":true,"fluid_box":{"filter":"oil"}});
    let mut fixed = burner.clone();
    fixed["minimum_input_temperature"] = json!(34.2);
    fixed["maximum_input_temperature"] = json!(35.9);
    let store=PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "fluid":{"oil":{"default_temperature":15,"max_temperature":100,"fuel_value":"100J","heat_capacity":"1J"}},
        "item":{"oil":{"fuel_value":"50J","fuel_categories":["chemical"]}},
        "assembling-machine":{
            "burn":{"energy_source":burner},
            "fixed":{"energy_source":fixed},
            "thermal":{"energy_source":{"type":"fluid","burns_fluid":false}},
            "solid":{"energy_source":{"type":"burner","fuel_categories":["chemical"]}}
        },
        "mining-drill":{"drill":{"energy_source":burner}},
        "boiler":{"boil":{"energy_source":burner}},
        "reactor":{"core":{"energy_source":burner}}
    })).unwrap();
    let mut rt = Runtime::new();
    rt.install_context("old".into(), store).unwrap();
    rt.set_active_context(Some("old".into()));
    rt
}

fn legacy_with_fuel(kind: &str, field: &str, device: &str, t: i32) -> Value {
    json!({"proj":{},"factories":[{"mechanics":[{
        "type":format!("factorio:{kind}"), "instances":[{(field):[device,0],"fuel":["oil",t]}]
    }]}]})
}

#[test]
fn unresolved_legacy_quality_is_atomic_and_can_be_retried_with_the_matching_chain() {
    let old = json!({"proj":{},"factories":[
        {"name":"first","target":[[{"Item":["gear",0]},2]]},
        {"name":"second","target":[[{"Item":["gear",4]},1]]}
    ]});
    let mut rt = Runtime::new();
    read(
        &mut rt,
        &json!({"proj":{}, "factories":[{"target":[[{"Item":["gear",0]},1]]}]}),
    )
    .unwrap();
    let before = rt.state().checkpoint();
    let err = read(&mut rt, &old).unwrap_err().to_string();
    for part in ["factories.1.target.0.0.Item.1", "品质下标 4", "游戏数据"] {
        assert!(err.contains(part), "{err}");
    }
    assert_eq!(rt.state().checkpoint(), before);

    let names = ["normal", "uncommon", "rare", "epic", "legendary"].map(str::to_owned);
    let store = PrototypeStore::load(&json!({"quality":{
        "normal":{"level":0,"next":"uncommon"},
        "uncommon":{"level":1,"next":"rare"},
        "rare":{"level":2,"next":"epic"},
        "epic":{"level":3,"next":"legendary"},
        "legendary":{"level":5}
    }}))
    .unwrap();
    // Either an explicit historical order or a loaded catalog is enough.
    for (q, data) in [(&names[..], None), (&[][..], Some(&store))] {
        let doc = migrate_old_project(&old, None, q, data).unwrap();
        assert_eq!(
            doc["projects"][0]["scopes"][1]["targets"][0]["flow"]["flow"]["Item"]["quality"],
            "legendary"
        );
    }
    rt.install_context("matched".into(), store).unwrap();
    rt.set_active_context(Some("matched".into()));
    read(&mut rt, &old).unwrap();
    let mut projects = rt.state().project_rows();
    assert_eq!(projects.len(), 2);
    let (_, factory) = projects.nth(1).unwrap().factories().nth(1).unwrap();
    assert_eq!(
        factory.target(0).0,
        &DualVar::item(IdWithQuality::new("gear", "legendary")).into()
    );
}

#[test]
fn implicit_legacy_quality_order_requires_a_real_chain_from_normal() {
    let names = ["normal", "rare"].map(str::to_owned);
    for quality in [
        json!({"normal":{"level":0,"next":"rare"}}),
        json!({"ordinary":{"level":0,"next":"rare"},"rare":{"level":3}}),
    ] {
        let store = PrototypeStore::load(&json!({"quality":quality})).unwrap();
        let old = json!({"proj":{},"factories":[{"factory":{"major_quality":1}}]});
        // An explicit order retained from the source is still authoritative.
        let doc = migrate_old_project(&old, None, &names, Some(&store)).unwrap();
        assert_eq!(doc["projects"][0]["settings"]["major_quality"], "rare");
        let mut rt = Runtime::new();
        rt.install_context("incomplete".into(), store).unwrap();
        rt.set_active_context(Some("incomplete".into()));
        let before = rt.state().checkpoint();
        let err = read(&mut rt, &old).unwrap_err().to_string();
        assert!(
            err.contains("factory.major_quality") && err.contains("品质下标 1"),
            "{err}"
        );
        assert_eq!(rt.state().checkpoint(), before);
        read(
            &mut rt,
            &json!({"proj":{},"factories":[{"factory":{"major_quality":0}}]}),
        )
        .unwrap();
        assert_eq!(
            rt.state()
                .project_rows()
                .next()
                .unwrap()
                .setting::<metatorio_factorio_project::settings::fields::MajorQuality>()
                .unwrap(),
            "normal"
        );
    }
}

#[test]
fn unresolved_legacy_quality_never_clamps_to_the_last_modded_grade() {
    let mut rt = fuel_runtime();
    let before = rt.state().checkpoint();
    let bad_module =
        json!({"module_config":{"beacons":[{"beacon":["tower",1],"modules":[[["speed",4],2]]}]}});
    for (factory, path) in [
        (
            json!({"factory":{"major_quality":4}}),
            "factory.major_quality",
        ),
        (
            json!({"external":[[{"Entity":["rock",4]},2.]]}),
            "external.0.0.Entity.1",
        ),
        (
            json!({"target_group":[{"coefficients":[[{"Item":["ore",4]},1]]}]}),
            "target_group.0.coefficients.0.0.Item.1",
        ),
        (
            json!({"mechanics":[{"type":"factorio:recipe","instances":[{"machine":["m",4]}]}]}),
            "instances.0.machine.1",
        ),
        (
            json!({"mechanics":[{"type":"factorio:recipe","instances":[],"machine_preferences":[["m",4]]}]}),
            "machine_preferences.0.1",
        ),
        (
            json!({"mechanics":[{"type":"factorio:mining","instances":[bad_module]}]}),
            "instances.0.module_config.beacons.0.modules.0.0.1",
        ),
        (
            json!({"mechanics":[{"type":"factorio:recipe","instances":[],"enumerate_beacons":[bad_module]}]}),
            "enumerate_beacons.0.module_config.beacons.0.modules.0.0.1",
        ),
        (
            legacy_with_fuel("recipe", "machine", "solid", 4)["factories"][0].clone(),
            "instances.0.fuel.1",
        ),
    ] {
        let err = read(&mut rt, &json!({"proj":{}, "factories":[factory]}))
            .unwrap_err()
            .to_string();
        for part in [path, "品质下标 4", "rare", "游戏数据"] {
            assert!(err.contains(part), "{part} absent from {err}");
        }
        assert_eq!(rt.state().checkpoint(), before);
    }
}

#[test]
fn legacy_quality_checks_do_not_guess_indices_or_replace_already_named_grades() {
    let mut rt = fuel_runtime();
    let before = rt.state().checkpoint();
    for level in [json!(-1), json!(256), json!(1.5), Value::Null] {
        let image = json!({"proj":{}, "factories":[{"mechanics":[
            {"type":"factorio:recipe","instances":[],"enumerate_modules":[["speed",0]]},
            {"type":"factorio:mining","instances":[],"enumerate_modules":[["speed",level]]}
        ]}]});
        let err = read(&mut rt, &image).unwrap_err().to_string();
        assert!(err.contains("mechanics.1.enumerate_modules.0.1"), "{err}");
        assert_eq!(rt.state().checkpoint(), before);
    }

    let named = json!({"proj":{}, "factories":[{"target":[[{
        "Item":{"id":"ore","quality":"polished"}
    },1]]}]});
    let doc = migrate_old_project(&named, None, &[], None).unwrap();
    assert_eq!(
        doc["projects"][0]["scopes"][0]["targets"][0]["flow"]["flow"]["Item"]["quality"],
        "polished"
    );
}

#[test]
fn legacy_locked_burner_inlet_cannot_be_widened_on_import() {
    let mut rt = fuel_runtime();
    let before = rt.state().checkpoint();
    for (kind, field, device) in [
        ("recipe", "machine", "burn"),
        ("mining", "machine", "drill"),
        ("boiler", "boiler", "boil"),
        ("reactor", "reactor", "core"),
    ] {
        let err = read(&mut rt, &legacy_with_fuel(kind, field, device, 135))
            .unwrap_err()
            .to_string();
        for text in ["instances.0.fuel", device, "oil", "135", "温度"] {
            assert!(err.contains(text), "{text} absent from {err}");
        }
        assert_eq!(rt.state().checkpoint(), before);
    }
}

#[test]
fn explicit_legacy_fuel_needs_matching_data_to_distinguish_item_and_liquid() {
    for mut rt in [Runtime::new(), fuel_runtime()] {
        let before = rt.state().checkpoint();
        let err = read(
            &mut rt,
            &legacy_with_fuel("recipe", "machine", "missing", 35),
        )
        .unwrap_err()
        .to_string();
        for text in ["instances.0.fuel", "missing", "oil", "游戏数据"] {
            assert!(err.contains(text), "{text} absent from {err}");
        }
        assert_eq!(rt.state().checkpoint(), before);
    }
}

#[test]
fn exact_legacy_fuels_keep_temperature_or_grade_according_to_machine() {
    let mut rt = fuel_runtime();
    let liquid = Fuel::Fluid {
        fluid: "oil".into(),
        temperature: Some(35.into()),
    };
    for (kind, field, machine) in [
        ("mining", "machine", "drill"),
        ("boiler", "boiler", "boil"),
        ("reactor", "reactor", "core"),
    ] {
        read(&mut rt, &legacy_with_fuel(kind, field, machine, 35)).unwrap();
        let (_, factory) = rt
            .state()
            .project_rows()
            .last()
            .unwrap()
            .factories()
            .next()
            .unwrap();
        assert_eq!(factory.row(0).content.references().fuel, Some(&liquid));
    }
    for (machine, second, expected) in [
        ("burn", 35, liquid.clone()),
        ("fixed", 35, liquid.clone()),
        ("thermal", 35, liquid),
        (
            "solid",
            1,
            Fuel::Item {
                item: IdWithQuality::new("oil", "rare"),
            },
        ),
    ] {
        read(
            &mut rt,
            &legacy_with_fuel("recipe", "machine", machine, second),
        )
        .unwrap();
        let (_, factory) = rt
            .state()
            .project_rows()
            .last()
            .unwrap()
            .factories()
            .next()
            .unwrap();
        assert_eq!(factory.row(0).content.references().fuel, Some(&expected));
    }
}
