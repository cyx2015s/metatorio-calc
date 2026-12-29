//! Keep source versions through import. Publish and save only the current format.
use metatorio_runtime::document::CURRENT_SCHEMA_VERSION;
use metatorio_runtime::settings::{SettingField as _, fields};
use metatorio_runtime::{
    AppDocument, ProjectId, ProjectImport, Runtime, SettingKey, write_document_file,
};
use serde_json::{Value, json};
use std::fs;

fn read_json(file: &std::path::Path) -> Value {
    serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
}

fn parse(input: &Value) -> AppDocument {
    ProjectImport::parse(&input.to_string())
        .unwrap()
        .into_document()
        .unwrap()
}

fn current(mut document: AppDocument) -> AppDocument {
    document.schema_version = CURRENT_SCHEMA_VERSION;
    document
}

fn mixed() -> Value {
    json!({"schema_version":3,"projects":[
        {"id":41,"factories":[{"id":42,"overrides":[]}],"universes":[{"id":43}]},
        {"id":51,"settings":{"quality_limit":"epic","milestones":[{"node":{"Item":"ore"},"unlocked":true}]},
         "factories":[{"id":52,"overrides":[
            {"field":"quality_limit","value":null},
            {"field":"milestones","value":[]},
            {"field":"mining_productivity","value":1}
         ]}]},
        {"id":61,"universes":[{"id":62,"overrides":[
            {"field":"alternative_count","value":6},
            {"field":"reactor_neighbours","value":{"a":0,"b":1}}
        ]}]}
    ]})
}

#[test]
fn individual_saves_and_collections_always_write_the_current_format() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("selection.metatorio");
    let mut document = parse(&mixed());
    let rt = Runtime::from_document(document.clone()).unwrap();
    assert_eq!(
        rt.state().read_snapshot().export_document(),
        current(document.clone())
    );
    for id in [41, 51, 61] {
        let saved = rt.document_for_save(ProjectId(id)).unwrap();
        assert_eq!(saved.schema_version, CURRENT_SCHEMA_VERSION);
        write_document_file(&saved, &file).unwrap();
        let bytes = fs::read(&file).unwrap();
        assert_eq!(bytes, serde_json::to_vec_pretty(&saved).unwrap());
        assert_eq!(
            ProjectImport::read(&file).unwrap().into_document().unwrap(),
            saved
        );
        if id == 41 {
            assert!(!std::str::from_utf8(&bytes).unwrap().contains("overrides"));
        }
    }
    // A caller can graft a scope into an older in-memory snapshot or remove
    // the last override after obtaining a snapshot. Do not trust stale headers.
    document.schema_version = 2;
    write_document_file(&document, &file).unwrap();
    assert_eq!(read_json(&file)["schema_version"], CURRENT_SCHEMA_VERSION);
    assert_eq!(parse(&read_json(&file)), current(parse(&mixed())));
    document.projects.truncate(1);
    document.schema_version = 3;
    write_document_file(&document, &file).unwrap();
    assert_eq!(parse(&read_json(&file)), current(document.clone()));

    let bytes = fs::read(&file).unwrap();
    document.schema_version = CURRENT_SCHEMA_VERSION + 1;
    assert!(write_document_file(&document, &file).is_err());
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn v3_explicit_machine_limit_and_local_unlimited_survive_save_and_reopen() {
    use metatorio_runtime::{
        AppMessage, FactoryId, SettingAction, UniverseId, analysis::AnalysisScope,
    };

    let unrestricted = json!([{"field":"alternative_count","value":null}]);
    let old = parse(&json!({"schema_version":3,"projects":[{
        "id":1,"planning":{"alternative_count":3},
        "factories":[{"id":2},{"id":3,"overrides":unrestricted}],
        "universes":[{"id":4},{"id":5,"overrides":unrestricted}]
    }]}));
    assert_eq!(old.schema_version, 3);
    let project = ProjectId(1);
    let check = |rt: &Runtime, limit: usize| {
        let value = |scope| {
            *rt.state()
                .setting::<fields::AlternativeCount>(project, scope)
                .unwrap()
        };
        assert_eq!(value(None), Some(limit));
        for (scope, expected) in [
            (AnalysisScope::Factory(FactoryId(2)), Some(limit)),
            (AnalysisScope::Factory(FactoryId(3)), None),
            (AnalysisScope::Universe(UniverseId(4)), Some(limit)),
            (AnalysisScope::Universe(UniverseId(5)), None),
        ] {
            assert_eq!(value(Some(scope)), expected, "{scope:?}");
        }
    };
    let mut rt = Runtime::from_document(old.clone()).unwrap();
    assert!(rt.state().import_notices(project).is_empty());
    check(&rt, 3);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("limits.metatorio");
    rt.save_document_file(project, &path).unwrap();
    let file = read_json(&path);
    assert_eq!(file["schema_version"], CURRENT_SCHEMA_VERSION);
    assert_eq!(file["projects"][0]["planning"]["alternative_count"], 3);
    for kind in ["factories", "universes"] {
        assert_eq!(file["projects"][0][kind][1]["overrides"], unrestricted);
    }
    assert_eq!(parse(&file), current(old));
    let mut reopened = Runtime::new();
    reopened.load_document_file(&path).unwrap();
    assert!(reopened.state().import_notices(project).is_empty());
    check(&reopened, 3);
    reopened
        .dispatch(AppMessage::Settings {
            project,
            target: None,
            action: SettingAction::replace::<fields::AlternativeCount>(Some(9)),
        })
        .unwrap();
    check(&reopened, 9);
}

#[test]
fn raw_checked_document_keeps_original_ids_and_explicit_empty_or_null_values() {
    let raw = mixed();
    let doc = parse(&raw);
    let p = &doc.projects[1];
    let local = &p.factories[0].overrides;
    assert!(local.contains(fields::QualityLimit::KEY));
    assert!(local.contains(fields::Milestones::KEY));
    let mut r = Runtime::new();
    r.import_document_value(raw).unwrap();
    let resolved = r
        .state()
        .resolved_settings(p.id, Some(p.factories[0].id.into()))
        .unwrap();
    assert!(resolved.settings.quality_limit.is_none());
    assert!(resolved.settings.milestones.is_empty());
    assert_eq!(resolved.settings.mining_productivity, 1.);
    assert_eq!(p.settings.quality_limit.as_deref(), Some("epic"));
    assert_eq!(p.settings.milestones.len(), 1);
    assert_eq!(p.id.0, 51);
    assert_eq!(p.factories[0].id.0, 52);
    assert_eq!(doc.projects[2].universes[0].id.0, 62);

    assert_eq!(r.document_for_save(ProjectId(51)).unwrap().projects[0], *p);
    assert!(
        ProjectImport::parse(r#"{"proj":{},"factories":[]}"#)
            .unwrap()
            .into_document()
            .is_err()
    );
}

#[test]
fn every_setting_round_trips_in_an_unordered_sparse_layer() {
    let overrides = json!([
        {"field":"solver","value":"highs"},
        {"field":"alternative_count","value":4},
        {"field":"quality_limit","value":null},
        {"field":"milestones","value":[{"node":{"Item":"iron-ore"},"unlocked":false}]},
        {"field":"all_accessible","value":false},
        {"field":"infinite_levels","value":[{"tech":"mining-productivity","level":3}]},
        {"field":"ignore_productivity","value":true},
        {"field":"mining_productivity","value":0.125},
        {"field":"recipe_productivity","value":[{"recipe":"iron-gear-wheel","productivity":0}]},
        {"field":"major_quality","value":"uncommon"},
        {"field":"time_scale","value":"minutes"},
        {"field":"reactor_neighbours","value":{"reactor":0}},
        {"field":"orbital_transport_costs","value":{"orbital_drop_per_stack":4}},
        {"field":"preserve_existing_mechanics","value":true},
        {"field":"ignore_surface_conditions","value":false},
        {"field":"machine_preferences","value":[{"id":"furnace","quality":"normal"}]},
        {"field":"enumerate_modules","value":[]},
        {"field":"enumerate_beacons","value":[{"strategy":"custom","module_config":{
            "modules":[{"id":"speed","quality":"normal"}],"beacons":[]
        }}]}
    ]);
    let doc = parse(&json!({"schema_version":3,"projects":[{"id":10,
        "factories":[{"id":11,"overrides":overrides}],
        "universes":[{"id":12,"overrides":overrides}]
    }]}));
    let project = &doc.projects[0];
    let layer = &project.factories[0].overrides;
    assert_eq!(layer, &project.universes[0].overrides);
    assert!(SettingKey::ALL.iter().all(|key| layer.contains(*key)));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("all.metatorio");
    write_document_file(&doc, &path).unwrap();
    assert_eq!(
        ProjectImport::read(&path).unwrap().into_document().unwrap(),
        current(doc)
    );
}

fn reject_both(text: &str) {
    let mut rt = Runtime::from_document(parse(&mixed())).unwrap();
    let before = rt.state().checkpoint();
    assert!(ProjectImport::parse(text).is_err(), "accepted raw {text}");
    let value = serde_json::from_str(text).unwrap();
    assert!(
        rt.import_document_value(value).is_err(),
        "accepted value {text}"
    );
    assert_eq!(rt.state().checkpoint(), before);
}

#[test]
fn nonempty_layers_require_an_explicit_v3_for_both_kinds_of_scope() {
    for scope in ["factories", "universes"] {
        for v in [None, Some(1), Some(2), Some(CURRENT_SCHEMA_VERSION + 1)] {
            // An otherwise valid first project must not be partially imported.
            let mut value = json!({"projects":[{"name":"other"},{
                scope:[{"overrides":[{"field":"quality_limit","value":null}]}]
            }]});
            if let Some(version) = v {
                value["schema_version"] = json!(version)
            }
            reject_both(&value.to_string());
        }
    }
}

#[test]
fn only_new_documents_default_to_current_while_headerless_input_is_v2() {
    assert_eq!(
        AppDocument::default().schema_version,
        CURRENT_SCHEMA_VERSION
    );
    let plain = json!({"projects":[{"id":42}]});
    assert_eq!(parse(&plain).schema_version, 2);
    assert_eq!(
        serde_json::from_value::<AppDocument>(plain)
            .unwrap()
            .schema_version,
        2
    );
    let id = ProjectId(42);
    for version in 1..=CURRENT_SCHEMA_VERSION {
        let old = json!({"schema_version":version,"projects":[{"id":id,"factories":[{"id":43}],"universes":[{"id":44}]}]});
        let source = parse(&old);
        assert_eq!(source.schema_version, version);
        let detached = Runtime::from_document(source.clone()).unwrap();
        assert!(detached.state().import_notices(id).is_empty());
        let mut runtime = Runtime::new();
        runtime
            .import_project_file(ProjectImport::parse(&old.to_string()).unwrap())
            .unwrap();
        let notices = runtime.state().import_notices(id);
        if version < CURRENT_SCHEMA_VERSION {
            assert_eq!(notices.len(), 1);
            assert_eq!(notices[0].code, "format-upgrade");
        } else {
            assert!(notices.is_empty());
        }
        let expected = current(source);
        assert_eq!(detached.document_for_save(id).unwrap(), expected);
        assert_eq!(runtime.document_for_save(id).unwrap(), expected);
    }
}

#[test]
fn v8_item_flow_rates_warn_once_per_project_even_if_the_default_is_shadowed() {
    let project = |id: u64, default: f64, factory: f64, universe: f64| {
        let local = |id: u64, rate: f64| {
            json!({"id":id,"overrides":[{
                "field":"orbital_transport_costs","value":{"item_flow_penalty_per_sec":rate}
            }]})
        };
        json!({"id":id, "settings":{"orbital_transport_costs":{"item_flow_penalty_per_sec":default}},
            "factories":[local(id+1,0.),local(id+2,factory)],
            "universes":[local(id+3,0.),local(id+4,universe)]})
    };
    let old = json!({"schema_version":8,"projects":[
        project(10,0.125,0.,0.), project(20,0.,2.,0.), project(30,0.,0.,3.),
        project(40,0.25,0.5,0.75), project(50,0.,0.,0.)
    ]});
    let source = parse(&old);
    let detached = Runtime::from_document(source.clone()).unwrap();
    let mut raw = Runtime::new();
    raw.import_project_file(ProjectImport::parse(&old.to_string()).unwrap())
        .unwrap();
    let mut decoded = Runtime::new();
    decoded.import_document_value(old).unwrap();
    for (id, scope) in [
        (10, "项目默认值"),
        (20, "普通工厂覆盖"),
        (30, "宇宙工厂覆盖"),
        (40, "项目默认值、普通工厂覆盖、宇宙工厂覆盖"),
    ] {
        let id = ProjectId(id);
        let notices = raw.state().import_notices(id);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].code, "gross-item-flow-cost");
        assert!(notices[0].message.contains(scope));
        assert_eq!(decoded.state().import_notices(id), notices);
        assert_eq!(detached.state().import_notices(id), notices);
    }
    assert!(detached.state().import_notices(ProjectId(50)).is_empty());
    assert_eq!(
        raw.state().import_notices(ProjectId(50))[0].code,
        "format-upgrade"
    );
    let saved = raw.state().read_snapshot().export_document();
    assert_eq!(saved, current(source));
    let mut reopened = Runtime::new();
    reopened.import_document_value(json!(saved)).unwrap();
    for p in &saved.projects {
        assert!(reopened.state().import_notices(p.id).is_empty());
    }
}

#[test]
fn headerless_item_flow_warning_keeps_both_duplicate_diagnostics_and_zero_term_warning() {
    let old = json!({"projects":[{"id":1,
        "settings":{"orbital_transport_costs":{"item_flow_penalty_per_sec":1}},
        "factories":[{"id":2,"external_inputs":[
            {"id":3,"flow":"Electricity","penalty":1},
            {"id":4,"flow":"Electricity","penalty":2}
        ],"target_expressions":[{"id":5,"constant":1,"terms":[
            {"id":6,"flow":"Electricity","coefficient":1},
            {"id":7,"flow":"Electricity","coefficient":3},
            {"id":8,"flow":"Heat","coefficient":0}
        ]}]}]
    }]});
    let mut rt = Runtime::new();
    rt.import_document_value(old).unwrap();
    let notices = rt.state().import_notices(ProjectId(1));
    for code in [
        "merged-external-price",
        "merged-expression-flow",
        "inactive-zero-term",
        "gross-item-flow-cost",
    ] {
        assert!(notices.iter().any(|d| d.code == code), "{notices:?}");
    }
    let saved = rt.document_for_save(ProjectId(1)).unwrap();
    let f = &saved.projects[0].factories[0];
    assert_eq!(f.external_inputs[0].penalty, 2.);
    assert_eq!(f.target_expressions[0].terms[0].coefficient, 3.);
}

#[test]
fn no_hidden_missing_duplicate_or_invalid_settings() {
    let project = |entries: &str| {
        format!(
            r#"{{"schema_version":3,"projects":[{{"factories":[{{"overrides":[{entries}]}}]}}]}}"#
        )
    };
    for bad in [
        r#"{"field":"quality_limit"}"#,
        r#"{"field":"quality_limit","value":null,"ignored":1}"#,
        r#"{"field":"quality_limit","value":null},{"value":"rare","field":"quality_limit"}"#,
        r#"{"field":"major_quality","value":null}"#,
        r#"{"field":"all_accessible","value":1}"#,
        r#"{"field":"alternative_count","value":0}"#,
        r#"{"field":"mining_productivity","value":-0.01}"#,
        r#"{"field":"recipe_productivity","value":[{"recipe":"gear","productivity":-1}]}"#,
        r#"{"field":"orbital_transport_costs","value":[]}"#,
        r#"{"field":"enumerate_beacons","value":[{"module_config":[]}]}"#,
        r#"{"field":"solver","value":"rust-based"}"#,
        r#"{"value":{"item_flow_penalty_per_sec":1,"hard_cap":0},"field":"orbital_transport_costs"}"#,
        r#"{"field":"machine_preferences","value":[{"id":"kiln","quality":"normal","rank":1}]}"#,
        r#"{"value":[{"module_config":{"modules":[{"id":"speed","quality":"rare","tier":2}]}}],"field":"enumerate_beacons"}"#,
        r#"{"field":"fictional","value":false}"#,
    ] {
        let text = project(bad);
        reject_both(&text);
        // A host may also deserialize the same structure before passing it
        // to RuntimeState::new. Lossy conversion here cannot be repaired there.
        assert!(serde_json::from_str::<AppDocument>(&text).is_err(), "{bad}");
    }

    // Only the raw entry point still has the original number spellings and
    // duplicate JSON members. A decoded Value cannot recover either.
    for bad in [
        r#"{"field":"mining_productivity","value":1e-500}"#,
        r#"{"field":"reactor_neighbours","value":{"x":3,"\u0078":1}}"#,
        r#"{"field":"quality_limit","value":"epic","value":null}"#,
    ] {
        assert!(ProjectImport::parse(&project(bad)).is_err(), "{bad}");
    }
}

#[test]
fn checked_overrides_preserve_defaults_numbers_and_uninstalled_inspectors() {
    let opaque = r#"{"samples" : [9007199254740993, 0.10], "future": null}"#;
    for scope in ["factories", "universes"] {
        let input = json!({"schema_version":4,"projects":[{
            "id":1, "settings":{"quality_limit":"epic","solver":"rust-based"},
            scope:[{"id":2,"inspection_settings":{"demo.settings@2":opaque},"overrides":[
                {"field":"quality_limit","value":null},
                {"field":"orbital_transport_costs","value":{
                    "rocket_export_per_kg":0,"orbital_drop_per_stack":0.1
                }}
            ]}]
        }]});
        let doc = parse(&input);
        assert_eq!(serde_json::from_value::<AppDocument>(input).unwrap(), doc);
        let saved = Runtime::from_document(doc.clone())
            .unwrap()
            .document_for_save(ProjectId(1))
            .unwrap();
        assert_eq!(saved, current(doc));
        assert_eq!(parse(&json!(saved)), saved);
        let p = &saved.projects[0];
        let (layer, inspections) = if let Some(f) = p.factories.first() {
            (&f.overrides, &f.inspection_settings)
        } else {
            let u = &p.universes[0];
            (&u.overrides, &u.inspection_settings)
        };
        assert_eq!(inspections.raw("demo.settings@2"), Some(opaque));
        assert_eq!(layer.value::<fields::QualityLimit>(), Some(&None));
        let costs = layer.value::<fields::OrbitalTransportCosts>().unwrap();
        assert_eq!(costs.rocket_export_per_kg, 0.);
        assert_eq!(costs.orbital_drop_per_stack, 0.1);
        let defaults = &p.settings.orbital_transport_costs;
        assert_eq!(
            costs.orbital_drop_spoil_penalty,
            defaults.orbital_drop_spoil_penalty
        );
        assert_eq!(costs.item_flow_penalty_per_sec, 0.);
    }
}

#[test]
fn positional_documents_keep_the_old_indices_and_check_reordered_tags() {
    let input = r#"[3,[[1,"project",{},{},null,[
        [2,"factory",{},[],[],[],[[3,true,{"type":"recipe"}]],true,false,[],
         [{"value":{"rocket_export_per_kg":2},"field":"orbital_transport_costs"},
          {"field":"quality_limit","value":null}]]
    ],[
        [4,"universe",[[5,true,{"type":"local","mechanic":{"type":"mining"}}]],[],[],[],true,false,[],
         [{"value":[{"tech":"mining","level":2}],"field":"infinite_levels"}]]
    ]]]]"#;
    let doc = ProjectImport::parse(input)
        .unwrap()
        .into_document()
        .unwrap();
    assert_eq!(doc.projects[0].factories[0].mechanics[0].id.0, 3);
    assert_eq!(doc.projects[0].universes[0].mechanics[0].id.0, 5);
    for (a, b) in [
        (
            r#""rocket_export_per_kg":2"#,
            r#""rocket_export_per_kg":2,"extra":42"#,
        ),
        (r#""level":2"#, r#""level":2,"extra":42"#),
        (r#""type":"mining""#, r#""type":"mining","extra":42"#),
        (r#""type":"recipe""#, r#""type":"recipe","extra":42"#),
    ] {
        reject_both(&input.replace(a, b));
    }
}

#[test]
fn old_factory_quality_differences_migrate_once_and_never_shadow_a_v3_setting() {
    let legacy = |a, b| {
        json!({"schema_version":2, "projects":[{"id":11, "factories":[
            {"id":12, "settings":{"major_quality":a}},
            {"id":13, "settings":{"major_quality":b}},
            {"id":14}
        ]}]})
    };
    let same = parse(&legacy("rare", "rare"));
    assert_eq!(same.schema_version, 2);
    let choices = parse(&legacy("rare", "epic"));
    assert_eq!(choices.schema_version, 3);
    let p = &choices.projects[0];
    assert_eq!(p.settings.major_quality, "rare");
    assert!(p.factories[0].overrides.is_empty() && p.factories[2].overrides.is_empty());
    assert_eq!(
        Runtime::from_document(choices.clone())
            .unwrap()
            .state()
            .resolved_settings(p.id, Some(p.factories[1].id.into()))
            .unwrap()
            .settings
            .major_quality,
        "epic"
    );
    assert!(
        p.factories
            .iter()
            .all(|f| f.settings.legacy_major_quality.is_empty())
    );
    let mut encoded = serde_json::to_value(&choices).unwrap();
    assert_eq!(parse(&encoded), choices);
    encoded["projects"][0]["factories"][1]["settings"]["major_quality"] = json!("rare");
    assert!(ProjectImport::parse(&encoded.to_string()).is_err());
    let mut explicit = legacy("rare", "epic");
    explicit["projects"][0]["settings"] = json!({"major_quality":"legendary"});
    let mut raw = Runtime::new();
    raw.import_projects(serde_json::from_value(explicit).unwrap())
        .unwrap();
    let view = raw.state().read_snapshot();
    let p = view.project(ProjectId(11)).unwrap();
    assert_eq!(p.setting::<fields::MajorQuality>().unwrap(), "legendary");
    let fields: Vec<_> = p
        .factories()
        .map(|(_, scope)| {
            let own = scope
                .local_fields()
                .any(|k| k == SettingKey::of::<fields::MajorQuality>());
            (
                scope.setting::<fields::MajorQuality>().unwrap().as_str(),
                own,
            )
        })
        .collect();
    assert_eq!(
        fields,
        [("rare", true), ("epic", true), ("legendary", false)]
    );
    assert_eq!(
        view.export_document().schema_version,
        CURRENT_SCHEMA_VERSION
    );
}

#[test]
fn launch_choice_migrates_in_the_file_reader_and_survives_world_export() {
    let new = metatorio_runtime::document::LAUNCH_SCHEMA_VERSION;
    let row = |old: bool| json!({"type":"item-launch","weight_mode":old,"item":{"id":"satellite","quality":"normal"}});
    let input = json!({"schema_version":2,"projects":[{"id":1,
            "factories":[{"id":2,"mechanics":[{"id":11,"enabled":false,"mechanic":row(true)}]}],
            "universes":[{"id":3,"mechanics":[{"id":12,"enabled":false,"mechanic":{
                "type":"local","location":{"kind":"planet","name":"nauvis"},"mechanic":row(false)
            }}]}]
    }]});
    let factory = "/projects/0/factories/0/mechanics/0/mechanic";
    let universe = "/projects/0/universes/0/mechanics/0/mechanic/mechanic";
    let assert_rejected = |value: &Value| {
        assert!(
            ProjectImport::parse(&value.to_string()).is_err(),
            "file parser accepted {value}"
        );
        assert!(
            Runtime::new().import_document_value(value.clone()).is_err(),
            "value parser accepted {value}"
        );
    };
    for (keep, delete, choice) in [
        (factory, "universes", "weight"),
        (universe, "factories", "slots"),
    ] {
        let mut old = input.clone();
        old["projects"][0][delete] = json!([]);
        let loaded = parse(&old);
        let rt = Runtime::from_document(loaded).unwrap();
        let saved = rt.document_for_save(ProjectId(1)).unwrap();
        let mut current = json!(saved);
        assert_eq!(saved.schema_version, CURRENT_SCHEMA_VERSION);
        let l = current.pointer(keep).unwrap();
        assert_eq!(l["launch"], choice);
        assert!(l.get("weight_mode").is_none());
        assert_eq!(parse(&current), saved);
        let mut v7 = current.clone();
        v7["schema_version"] = json!(new);
        let v7 = parse(&v7);
        assert_eq!(v7.schema_version, new);
        assert_eq!(v7.projects, saved.projects);
        let mut by_value = Runtime::new();
        by_value.import_document_value(old.clone()).unwrap();
        let old_path = old.pointer_mut(keep).unwrap();
        old_path["launch"] = json!("weight");
        assert_rejected(&old);
        let mut bad = current.clone();
        bad["schema_version"] = json!(new - 1);
        assert_rejected(&bad);
        for val in [
            json!(true),
            json!(null),
            json!({"silo":2}),
            json!({"silo":"small","extra":true}),
        ] {
            bad = current.clone();
            bad.pointer_mut(keep).unwrap()["launch"] = val;
            assert_rejected(&bad);
        }
        current.pointer_mut(keep).unwrap()["launch"] = json!({"silo":"small"});
        assert_eq!(json!(parse(&current)), current);
        current["schema_version"] = json!(new - 1);
        assert_rejected(&current);
        let mut bad = input.clone();
        bad.pointer_mut(keep).unwrap()["weight_mode"] = json!("weight");
        assert_rejected(&bad);
        let mut bad = input.clone();
        bad["schema_version"] = json!(new);
        assert_rejected(&bad);
    }
}
