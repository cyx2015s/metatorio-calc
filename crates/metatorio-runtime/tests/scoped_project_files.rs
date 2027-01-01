//! Required behavior is a property of the payload, independent of the
//! editor release, enabled tools and the provenance of detached DTOs.
use metatorio_runtime::settings::{SettingField as _, fields};
use metatorio_runtime::{
    AppDocument, ProjectId, ProjectImport, Runtime, SettingKey, write_document_file,
};
use serde_json::{Value, json};
use std::fs;

fn read_json(file: &std::path::Path) -> Value {
    serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
}

/// The capability list describes the saved payload. Its order is immaterial.
fn assert_requires(file: &Value, extra: &[&str]) {
    let header = &file["schema_version"];
    assert_eq!(header["game"], "factorio");
    let mut actual: Vec<_> = header["requires"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    let mut expected = extra.to_vec();
    expected.extend(["ordered-scopes", "unified-factories"]);
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected);
}

fn parse(input: &Value) -> AppDocument {
    ProjectImport::parse(&input.to_string())
        .unwrap()
        .into_document()
        .unwrap()
}

fn current(mut document: AppDocument) -> AppDocument {
    document.origin = Default::default();
    document
}

fn mixed() -> Value {
    json!({"schema_version":{"game":"factorio","requires":["scoped-settings"]},"projects":[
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
        assert!(!saved.origin.is_legacy());
        write_document_file(&saved, &file).unwrap();
        let written = read_json(&file);
        assert_requires(
            &written,
            match id {
                41 => &[],
                51 => &["scoped-settings", "prototype-milestones"],
                _ => &["scoped-settings"],
            },
        );
        assert_eq!(
            ProjectImport::read(&file).unwrap().into_document().unwrap(),
            saved
        );
    }
    // Removing the last override removes the requirement. No migration
    // mutates the file DTO or the workspace history to manage these bits.
    write_document_file(&document, &file).unwrap();
    assert_requires(
        &read_json(&file),
        &["scoped-settings", "prototype-milestones"],
    );
    assert_eq!(parse(&read_json(&file)), current(parse(&mixed())));
    document.projects.truncate(1);
    write_document_file(&document, &file).unwrap();
    assert_requires(&read_json(&file), &[]);
    assert_eq!(parse(&read_json(&file)), current(document.clone()));
    let bytes = fs::read(&file).unwrap();
    document.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .settings
        .legacy_major_quality = "epic".into();
    assert!(write_document_file(&document, &file).is_err());
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn explicit_machine_limit_and_local_unlimited_survive_save_and_reopen() {
    use metatorio_runtime::{AppMessage, FactoryId, SettingAction};

    let unrestricted = json!([{"field":"alternative_count","value":null}]);
    let old = parse(
        &json!({"schema_version":{"game":"factorio","requires":["scoped-settings"]},"projects":[{
            "id":1,"planning":{"alternative_count":3},
            "factories":[{"id":2},{"id":3,"overrides":unrestricted}],
            "universes":[{"id":4},{"id":5,"overrides":unrestricted}]
        }]}),
    );
    assert!(!old.origin.is_legacy());
    let project = ProjectId(1);
    let check = |rt: &Runtime, limit: usize| {
        let value = |scope| {
            *rt.state()
                .setting::<fields::AlternativeCount>(project, scope)
                .unwrap()
        };
        assert_eq!(value(None), Some(limit));
        for (scope, expected) in [
            (FactoryId(2), Some(limit)),
            (FactoryId(3), None),
            (FactoryId(4), Some(limit)),
            (FactoryId(5), None),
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
    assert_requires(&file, &["scoped-settings"]);
    assert_eq!(file["projects"][0]["planning"]["alternative_count"], 3);
    let scopes = &file["projects"][0]["scopes"];
    assert_eq!(scopes[1]["overrides"], unrestricted);
    assert_eq!(scopes[3]["overrides"], unrestricted);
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
    let local = p.factories().next().unwrap();
    assert!(local.overrides.contains(fields::QualityLimit::KEY));
    assert!(local.overrides.contains(fields::Milestones::KEY));
    let mut r = Runtime::new();
    r.import_document_value(raw).unwrap();
    let resolved = r
        .state()
        .resolved_settings(p.id, Some(local.id.into()))
        .unwrap();
    assert!(resolved.settings.quality_limit.is_none());
    assert!(resolved.settings.milestones.is_empty());
    assert_eq!(resolved.settings.mining_productivity, 1.);
    assert_eq!(p.settings.quality_limit.as_deref(), Some("epic"));
    assert_eq!(p.settings.milestones.len(), 1);
    assert_eq!(p.id.0, 51);
    assert_eq!(local.id.0, 52);
    assert_eq!(doc.projects[2].factories().last().unwrap().id.0, 62);

    assert_eq!(r.document_for_save(ProjectId(51)).unwrap().projects[0], *p);
    assert!(
        ProjectImport::parse(r#"{"proj":{},"factories":[]}"#)
            .unwrap()
            .into_document()
            .is_err()
    );
}

// TODO(cleanup): 73bc9742 新增第 21 项设置 `connections` 后此用例未同步更新（当前仅覆盖 20 项，
// 断言 `SettingKey::ALL` 失败）；后续与冗余测试清理一并评估并删除。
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
        {"field":"process_filters","value":[{"provider":"sorter","revision":3,"facets":{"drive":"quiet"}}]},
        {"field":"orbital_links","value":[]},
        {"field":"enumerate_modules","value":[]},
        {"field":"enumerate_beacons","value":[{"strategy":"custom","module_config":{
            "modules":[{"id":"speed","quality":"normal"}],"beacons":[]
        }}]}
    ]);
    let doc = parse(
        &json!({"schema_version":{"game":"factorio","requires":["scoped-settings","process-filters","inventory-sites"]},"projects":[{"id":10,
            "factories":[{"id":11,"overrides":overrides}],
            "universes":[{"id":12,"overrides":overrides}]
        }]}),
    );
    let project = &doc.projects[0];
    let layer = &project.factories().next().unwrap().overrides;
    assert_eq!(layer, &project.factories().last().unwrap().overrides);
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
fn old_per_kind_milestones_are_protected_but_new_addresses_require_a_declaration() {
    let legacy = json!({"schema_version":{"game":"factorio","requires":[]},"projects":[{
        "id":1,"settings":{"milestones":[{"node":{"Entity":"shore-basket"},"unlocked":true}]},
        "factories":[{"id":2}]
    }]});
    let runtime = Runtime::from_document(parse(&legacy)).unwrap();
    assert!(
        runtime
            .state()
            .import_notices(ProjectId(1))
            .iter()
            .any(|n| n.code == "prototype-milestones")
    );
    let mut copy = json!(runtime.document_for_save(ProjectId(1)).unwrap());
    assert_requires(&copy, &["prototype-milestones"]);
    let reopened = parse(&copy);
    let milestone = &reopened.projects[0].settings.milestones[0];
    assert_eq!(
        milestone.node,
        metatorio_core::Accessible::entity("shore-basket".into())
    );
    assert!(milestone.unlocked);
    copy["schema_version"]["requires"]
        .as_array_mut()
        .unwrap()
        .retain(|name| name != "prototype-milestones");
    reject_both(&copy.to_string());
}

#[test]
fn nonempty_layers_require_a_declaration_for_both_kinds_of_scope() {
    for scope in ["factories", "universes"] {
        for v in [
            None,
            Some(json!(1)),
            Some(json!(2)),
            Some(json!({"game":"factorio","requires":[]})),
        ] {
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
fn published_inputs_keep_notices_through_both_paths() {
    let id = ProjectId(42);
    for version in [None, Some(1), Some(2)] {
        let mut old =
            json!({"projects":[{"id":id,"factories":[{"id":43}],"universes":[{"id":44}]}]});
        if let Some(v) = version {
            old["schema_version"] = json!(v);
        }
        let source = parse(&old);
        assert!(source.origin.is_legacy());
        let detached = Runtime::from_document(source.clone()).unwrap();
        let mut runtime = Runtime::new();
        runtime
            .import_project_file(ProjectImport::parse(&old.to_string()).unwrap())
            .unwrap();
        let notices = runtime.state().import_notices(id);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].code, "format-upgrade");
        assert_eq!(notices, detached.state().import_notices(id));
        let expected = current(source);
        assert_eq!(detached.document_for_save(id).unwrap(), expected);
        assert_eq!(runtime.document_for_save(id).unwrap(), expected);
        assert_eq!(parse(&json!(expected)), expected);
    }
}

#[test]
fn unsupported_experiments_and_false_capability_claims_fail_before_import() {
    // Keep the payload valid even for a released reader. Rejection
    // must not depend on finding an override or any extension record.
    for n in 3..=9 {
        reject_both(&json!({"schema_version":n,"projects":[{"id":1}]}).to_string());
    }
    let mut bad = mixed();
    for header in [
        json!(null),
        json!({"game":"dsp","requires":["scoped-settings"]}),
        json!({"game":"factorio","requires":[]}),
        json!({"game":"factorio","requires":["scoped-settings","future"]}),
        json!({"game":"factorio","requires":["scoped-settings","scoped-settings"]}),
        json!({"game":"factorio","requires":["scoped-settings"],"new":true}),
    ] {
        bad["schema_version"] = header;
        reject_both(&bad.to_string());
    }
}

#[test]
fn gross_item_flow_is_required_even_if_a_default_is_temporarily_shadowed() {
    let project = |id: u64, default: f64, factory: f64, universe: f64| {
        let local = |id: u64, rate: f64| {
            json!({"id":id,"overrides":[{
                "field":"orbital_transport_costs","value":{"item_flow_penalty_per_sec":rate}
            }]})
        };
        json!({"id":id,"settings":{"orbital_transport_costs":{"item_flow_penalty_per_sec":default}},
            "factories":[local(id+1,0.),local(id+2,factory)],
            "universes":[local(id+3,0.),local(id+4,universe)]})
    };
    let input = json!({"schema_version":{"game":"factorio","requires":["gross-item-flow","scoped-settings"]},"projects":[
        project(10,0.125,0.,0.), project(20,0.,2.,0.), project(30,0.,0.,3.),
        project(40,0.25,0.5,0.75), project(50,0.,0.,0.)
    ]});
    let runtime = Runtime::from_document(parse(&input)).unwrap();
    for id in [10, 20, 30, 40, 50] {
        let doc = runtime.document_for_save(ProjectId(id)).unwrap();
        let mut wire = json!(doc);
        assert_eq!(doc, parse(&wire));
        assert!(runtime.state().import_notices(ProjectId(id)).is_empty());
        if id == 50 {
            assert_requires(&wire, &["scoped-settings"]);
        } else {
            assert_requires(&wire, &["scoped-settings", "gross-item-flow"]);
            wire["schema_version"]["requires"] =
                json!(["scoped-settings", "ordered-scopes", "unified-factories"]);
            reject_both(&wire.to_string());
        }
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
    assert_requires(&json!(saved), &["inactive-zero-terms", "gross-item-flow"]);
    let f = saved.projects[0].factories().next().unwrap();
    assert_eq!(f.external_inputs[0].penalty, 2.);
    assert_eq!(f.target_expressions[0].terms[0].coefficient, 3.);
}

#[test]
fn no_hidden_missing_duplicate_or_invalid_settings() {
    let project = |entries: &str| {
        format!(
            r#"{{"schema_version":{{"game":"factorio","requires":["scoped-settings"]}},"projects":[{{"factories":[{{"overrides":[{entries}]}}]}}]}}"#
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
        let input = json!({"schema_version":{"game":"factorio","requires":["scoped-settings","extension-records"]},"projects":[{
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
        let rt = Runtime::from_document(doc.clone()).unwrap();
        let saved = rt.document_for_save(ProjectId(1)).unwrap();
        assert_eq!(saved, current(doc));
        assert_eq!(parse(&json!(saved)), saved);
        let editor = rt.state().read_snapshot().editor_document();
        let p = &editor.projects[0];
        let table = &p.scopes[0];
        let layer = &table.overrides;
        assert_eq!(
            table.inspection_settings.raw("demo.settings@2"),
            Some(opaque)
        );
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
    let input = r#"[{"game":"factorio","requires":["scoped-settings"]},[[1,"project",{},{},null,[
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
    assert_eq!(
        doc.projects[0].factories().next().unwrap().mechanics[0]
            .id
            .0,
        3
    );
    assert_eq!(
        doc.projects[0].factories().last().unwrap().mechanics[0]
            .id
            .0,
        5
    );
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
fn old_factory_quality_differences_migrate_once_and_never_shadow_a_local_setting() {
    let legacy = |a, b| {
        json!({"schema_version":2, "projects":[{"id":11, "factories":[
            {"id":12, "settings":{"major_quality":a}},
            {"id":13, "settings":{"major_quality":b}},
            {"id":14}
        ]}]})
    };
    let same = parse(&legacy("rare", "rare"));
    assert_requires(&json!(same), &[]);
    let choices = parse(&legacy("rare", "epic"));
    assert_requires(&json!(choices), &["scoped-settings"]);
    let p = &choices.projects[0];
    assert_eq!(p.settings.major_quality, "rare");
    assert!(
        p.factories()
            .map(|f| f.overrides.is_empty())
            .eq([true, false, true])
    );
    let rt = Runtime::from_document(choices.clone()).unwrap();
    let values = rt
        .state()
        .read_project(p.id)
        .unwrap()
        .scopes()
        .map(|(_, scope)| scope.setting::<fields::MajorQuality>().unwrap().as_str());
    assert!(values.eq(["rare", "epic", "rare"]));
    assert!(
        p.factories()
            .all(|f| f.settings.legacy_major_quality.is_empty())
    );
    let mut encoded = serde_json::to_value(&choices).unwrap();
    assert_eq!(parse(&encoded), current(choices));
    encoded["projects"][0]["scopes"][1]["settings"]["major_quality"] = json!("rare");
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
    assert!(!view.export_document().origin.is_legacy());
}

#[test]
fn launch_choice_migrates_in_the_file_reader_and_survives_world_export() {
    for (kind, collection, suffix, choice) in [
        ("factory", "factories", "", "weight"),
        ("universe", "universes", "/mechanic", "slots"),
    ] {
        let mut row = json!({"type":"item-launch","weight_mode":choice == "weight",
            "item":{"id":"satellite","quality":"normal"}});
        if kind == "universe" {
            row =
                json!({"type":"local","location":{"kind":"planet","name":"nauvis"},"mechanic":row});
        }
        let mut old = json!({"schema_version":2,"projects":[{"id":1,collection:[{
            "id":2,"mechanics":[{"id":11,"enabled":false,"mechanic":row}]
        }]}]});
        let legacy_path = format!("/projects/0/{collection}/0/mechanics/0/mechanic{suffix}");
        let current_path = "/projects/0/scopes/0/mechanics/0/mechanic/activity";
        let rt = Runtime::from_document(parse(&old)).unwrap();
        let saved = rt.document_for_save(ProjectId(1)).unwrap();
        let mut by_value = Runtime::new();
        by_value.import_document_value(old.clone()).unwrap();
        assert_eq!(by_value.document_for_save(ProjectId(1)).unwrap(), saved);
        let mut current = json!(saved);
        assert!(!saved.origin.is_legacy());
        assert_requires(&current, &["launch-selection"]);
        let launch = current.pointer(current_path).unwrap();
        assert_eq!(launch["launch"], choice);
        assert!(launch.get("weight_mode").is_none());
        assert_eq!(parse(&current), saved);

        let mut missing = current.clone();
        missing["schema_version"]["requires"] = json!(["ordered-scopes", "unified-factories"]);
        reject_both(&missing.to_string());
        for val in [
            json!(true),
            json!(null),
            json!({"silo":2}),
            json!({"silo":"small","extra":true}),
        ] {
            let mut bad = current.clone();
            bad.pointer_mut(current_path).unwrap()["launch"] = val;
            reject_both(&bad.to_string());
        }
        let mut bad = old.clone();
        bad["schema_version"] = json!({"game":"factorio","requires":["launch-selection"]});
        reject_both(&bad.to_string());
        old.pointer_mut(&legacy_path).unwrap()["weight_mode"] = json!("weight");
        reject_both(&old.to_string());

        // Keep a valid v2 envelope so a mismatched launch field, not the
        // new scope layout, is what the released reader must reject.
        old.pointer_mut(&legacy_path).unwrap()["weight_mode"] = json!(choice == "weight");
        old.pointer_mut(&legacy_path).unwrap()["launch"] = json!(choice);
        reject_both(&old.to_string());
        for selection in [json!(choice), json!({"silo":"small"})] {
            current.pointer_mut(current_path).unwrap()["launch"] = selection;
            assert_eq!(json!(parse(&current)), current);
            *old.pointer_mut(&legacy_path).unwrap() =
                current.pointer(current_path).unwrap().clone();
            reject_both(&old.to_string());
        }
    }
}
