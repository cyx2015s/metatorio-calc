//! Public registration and edit APIs, including catalog changes after import.
use metatorio_ecs::World;
use metatorio_runtime::{
    LocalSettings, ProjectDocument, SettingKey,
    settings::{Definition, Setting, SettingField, SettingImpact, builtin_settings, fields},
};
use serde_json::json;
use std::collections::BTreeSet;

fn project() -> ProjectDocument {
    serde_json::from_value(json!({
        "settings":{
           "all_accessible":true, "milestones":[{"node":{"Item":"ore"},"unlocked":false}],
           "infinite_levels":[{"tech":"mining","level":3}], "ignore_productivity":false,
           "mining_productivity":0.2,"recipe_productivity":[{"recipe":"r","productivity":1}],
           "major_quality":"rare","quality_limit":"epic","time_scale":"hours",
           "reactor_neighbours":{"core":2},"orbital_transport_costs":{"rocket_export_per_kg":73}
        },
        "planning":{
           "preserve_existing_mechanics":false,"ignore_surface_conditions":true,
           "alternative_count":5,"machine_preferences":[{"id":"furnace","quality":"rare"}],
           "enumerate_modules":[{"id":"efficiency","quality":"normal"}],
           "enumerate_beacons":[{"strategy":"custom","module_config":{"modules":[],"beacons":[]}}]
        }
    }))
    .unwrap()
}

#[test]
fn native_and_generated_controls_use_the_same_actions_and_backend_fields() {
    use metatorio_runtime::{
        AppMessage, FactoryId, ProjectId, Runtime, SettingAction, analysis::AnalysisScope,
    };
    let p = ProjectId(1);
    let target = AnalysisScope::Factory(FactoryId(2));
    let document = project();
    let planning = json!(document.planning);
    let settings = json!(document.settings);
    let mut groups = BTreeSet::new();
    for group in fields::CATALOG.chunk_by(|a, b| a.group == b.group) {
        assert!(
            groups.insert(group[0].group),
            "a group is split in the editor"
        );
    }
    for field in fields::CATALOG {
        let name = field.field.name();
        let value = planning.get(name).or_else(|| settings.get(name)).unwrap();
        assert_eq!(field.planning, planning.get(name).is_some(), "{name}");
        assert_eq!(field.label, field.field.label());
        assert_eq!(field.toggle.is_some(), value.is_boolean(), "{name}");
        let Some(toggle) = &field.toggle else {
            continue;
        };
        let wire = json!(field);
        assert_eq!(
            wire["toggle"],
            json!({"title": toggle.title,"help": toggle.help})
        );
        let mut r = Runtime::from_document(
            serde_json::from_value(json!({
                "projects":[{"id":1,"factories":[{"id":2}]}]
            }))
            .unwrap(),
        )
        .unwrap();
        for on in [true, false] {
            let action: SettingAction = serde_json::from_value(json!({
                "set-value":{"field":name,"value":on}
            }))
            .unwrap();
            assert_eq!(action, (toggle.edit)(on));
            r.dispatch(AppMessage::Settings {
                project: p,
                target: Some(target),
                action,
            })
            .unwrap();
            let scope = r.state().read_scope(p, target).unwrap();
            assert_eq!(scope.local_fields().collect::<Vec<_>>(), [field.field]);
            let effective = builtin_settings()
                .resolve(r.state().world(), scope.entity())
                .unwrap();
            assert_eq!((toggle.read)(&effective), on);
            // The portable layer must still resolve to the same settings.
            let restored =
                metatorio_runtime::RuntimeState::new(r.state().read_snapshot().export_document())
                    .unwrap();
            assert_eq!(
                restored.resolved_settings(p, Some(target)).unwrap(),
                effective
            );
        }
    }
}

#[test]
fn direct_edit_schema_and_decoder_accept_the_same_fields_and_demand_named_values() {
    use metatorio_runtime::SettingAction;
    let schema = json!(schemars::schema_for!(SettingAction));
    let alternatives = schema["oneOf"].as_array().unwrap();
    let offered = alternatives
        .iter()
        .find_map(|a| a["properties"]["set-value"]["oneOf"].as_array())
        .unwrap();
    let names: BTreeSet<_> = offered
        .iter()
        .map(|v| v["properties"]["field"]["const"].as_str().unwrap())
        .collect();
    let doc = project();
    let settings = json!(doc.settings);
    let planning = json!(doc.planning);
    for entry in fields::CATALOG {
        let field = entry.field.name();
        let value = planning.get(field).or_else(|| settings.get(field)).unwrap();
        let wire = json!({"set-value":{"field":field,"value":value}});
        let action = serde_json::from_value::<SettingAction>(wire.clone());
        assert_eq!(action.is_ok(), names.contains(field), "{field}");
        if let Ok(action) = action {
            assert_eq!(json!(action), wire);
        }
    }
    for payload in [
        json!(["all_accessible", true]),
        json!({"field":"quality_limit"}),
        json!({"field":"quality_limit","value":null,"typo":1}),
        json!({"field":"alternative_count","value":0}),
        json!({"field":"mining_productivity","value":-0.5}),
        json!({"field":"all_accessible","value":1}),
        json!({"field":"orbital_transport_costs","value":[]}),
        json!({"field":"orbital_transport_costs","value":{"rocket_expor_per_kg":2}}),
        // Row-based collections cannot be replaced even with an empty list.
        json!({"field":"machine_preferences","value":[]}),
        json!({"field":"milestones","value":[]}),
        json!({"field":"infinite_levels","value":[]}),
        json!({"field":"recipe_productivity","value":[]}),
        json!({"field":"enumerate_modules","value":[]}),
        json!({"field":"enumerate_beacons","value":[]}),
        json!({"field":"unsupported","value":1}),
    ] {
        assert!(
            serde_json::from_value::<SettingAction>(json!({"set-value":payload})).is_err(),
            "{payload}"
        );
    }
}

#[test]
fn every_project_field_has_a_column_and_a_reversible_projection() {
    let registry = builtin_settings();
    let doc = project();
    let settings = json!(doc.settings);
    let planning = json!(doc.planning);
    let names: BTreeSet<_> = settings
        .as_object()
        .unwrap()
        .keys()
        .chain(planning.as_object().unwrap().keys())
        .map(String::as_str)
        .collect();
    assert_eq!(registry.keys().len(), names.len());
    assert_eq!(
        registry
            .keys()
            .map(SettingKey::name)
            .collect::<BTreeSet<_>>(),
        names
    );

    let mut world = World::default();
    let parent = world.spawn();
    let child = world.spawn();
    registry
        .write_project(&mut world, parent, &doc.settings, &doc.planning)
        .unwrap();
    registry
        .write_scope(&mut world, child, parent, &LocalSettings::default())
        .unwrap();
    let full = registry.project(&world, parent).unwrap();
    assert_eq!(full.settings, doc.settings);
    assert_eq!(full.planning, doc.planning);
    assert_eq!(registry.resolve(&world, child).unwrap(), full);
    assert!(registry.overrides(&world, child).unwrap().is_empty());
    assert!(registry.project(&world, child).is_err());
    let layer = registry.overrides(&world, parent).unwrap();
    assert_eq!(layer.iter().count(), names.len());
    for record in json!(layer).as_array().unwrap() {
        let key = record["field"].as_str().unwrap();
        let value = settings.get(key).or_else(|| planning.get(key)).unwrap();
        assert_eq!(record.get("value"), Some(value), "{key}");
    }
    registry
        .write_scope(&mut world, child, parent, &layer)
        .unwrap();
    assert!(registry.project(&world, child).is_err());
    let sibling = world.spawn();
    assert!(
        registry
            .write_scope(&mut world, sibling, child, &LocalSettings::default())
            .is_err()
    );
    assert!(
        registry
            .write_project(&mut world, child, &doc.settings, &doc.planning)
            .is_err()
    );
    let defaults = ProjectDocument::default();
    registry
        .write_project(&mut world, parent, &defaults.settings, &defaults.planning)
        .unwrap();
    assert_eq!(registry.resolve(&world, child).unwrap(), full);
    let encoded = serde_json::to_string(&registry.overrides(&world, child).unwrap()).unwrap();
    assert_eq!(
        serde_json::from_str::<LocalSettings>(&encoded).unwrap(),
        layer
    );
}

#[test]
fn a_real_link_follows_only_its_parent_and_preserves_local_null_false_and_empty() {
    let r = builtin_settings();
    let mut world = World::default();
    let (p, f, u) = (world.spawn(), world.spawn(), world.spawn());
    let mut doc = project();
    let expected = |doc: &ProjectDocument| {
        let mut settings = doc.settings.clone();
        let mut planning = doc.planning.clone();
        settings.all_accessible = false;
        settings.quality_limit = None;
        planning.machine_preferences.clear();
        metatorio_runtime::ResolvedSettings {
            settings,
            planning,
            ..Default::default()
        }
    };
    let local=r.parse_layer(r#"[{"field":"all_accessible","value":false},{"value":null,"field":"quality_limit"},{"field":"machine_preferences","value":[]}]"#).unwrap();
    r.write_project(&mut world, p, &doc.settings, &doc.planning)
        .unwrap();
    r.write_scope(&mut world, f, p, &local).unwrap();
    r.write_scope(&mut world, u, p, &LocalSettings::default())
        .unwrap();
    assert!(
        matches!(world.get::<Setting<fields::MajorQuality>>(f),Some(Setting::Inherit(id)) if *id==p)
    );
    assert!(matches!(
        world.get::<Setting<fields::QualityLimit>>(f),
        Some(Setting::Own(value)) if value.is_none()
    ));
    assert_eq!(r.resolve(&world, f).unwrap(), expected(&doc));
    let next = r.overrides(&world, f).unwrap();
    assert_eq!(next.value::<fields::QualityLimit>(), Some(&None));
    assert!(
        next.value::<fields::MachinePreferences>()
            .unwrap()
            .is_empty()
    );
    assert!(!next.contains(fields::EnumerateModules::KEY));
    assert_eq!(
        next.get(fields::AllAccessible::KEY)
            .unwrap()
            .get::<fields::IgnoreProductivity>(),
        None
    );

    doc.settings.major_quality = "epic".into();
    doc.settings.ignore_productivity = true;
    doc.settings.quality_limit = Some("legendary".into());
    r.write_project(&mut world, p, &doc.settings, &doc.planning)
        .unwrap();
    assert_eq!(r.resolve(&world, f).unwrap(), expected(&doc));
    assert_eq!(r.resolve(&world, u).unwrap(), r.project(&world, p).unwrap());
    assert_eq!(r.overrides(&world, f).unwrap(), local);
    r.write_scope(&mut world, f, p, &LocalSettings::default())
        .unwrap();
    assert_eq!(r.resolve(&world, f).unwrap(), r.resolve(&world, u).unwrap());

    assert!(r.write_scope(&mut world, f, u, &local).is_err());
    assert!(r.write_scope(&mut world, f, f, &local).is_err());
    assert!(r.overrides(&world, f).unwrap().is_empty());
    assert!(world.despawn(p));
    let replacement = world.spawn();
    r.write_project(&mut world, replacement, &doc.settings, &doc.planning)
        .unwrap();
    assert!(r.resolve(&world, f).is_err());
    assert!(r.overrides(&world, u).is_err());
    assert!(r.write_scope(&mut world, f, p, &local).is_err());
    r.write_scope(&mut world, f, replacement, &local).unwrap();
    assert_eq!(r.resolve(&world, f).unwrap(), expected(&doc));
}

#[test]
fn compare_the_effective_fields_separately_from_ownership() {
    let r = builtin_settings();
    let doc = project();
    let local=r.parse_layer(r#"[{"field":"major_quality","value":"rare"},{"field":"time_scale","value":"seconds"}]"#).unwrap();
    let mut before = World::default();
    let p = before.spawn();
    let f = before.spawn();
    r.write_project(&mut before, p, &doc.settings, &doc.planning)
        .unwrap();
    r.write_scope(&mut before, f, p, &LocalSettings::default())
        .unwrap();
    let mut own = before.clone();
    r.write_scope(&mut own, f, p, &local).unwrap();
    let (stored, diffs) = r.component_changes(&before, &own, f).unwrap();
    assert!(stored);
    assert_eq!(diffs.len(), 2);
    assert!(diffs.iter().all(|c| c.ownership_changed));
    let major = diffs
        .iter()
        .find(|c| c.key == fields::MajorQuality::KEY)
        .unwrap();
    assert!(!major.value_changed);
    let time = diffs
        .iter()
        .find(|c| c.key == fields::TimeScale::KEY)
        .unwrap();
    assert!(time.value_changed && !time.impact.planning() && !time.impact.solve());
    let mut changed = doc.clone();
    changed.settings.major_quality = "normal".into();
    changed.planning.alternative_count = Some(changed.planning.alternative_count.unwrap() + 1);
    let mut reconfigured = own.clone();
    r.write_project(&mut reconfigured, p, &changed.settings, &changed.planning)
        .unwrap();
    let (stored, diffs) = r.component_changes(&own, &reconfigured, f).unwrap();
    assert!(!stored);
    assert_eq!(diffs.len(), 1);
    assert!(matches!(diffs[0].key, fields::AlternativeCount::KEY));
    assert!(diffs[0].impact.planning() && !diffs[0].impact.solve());
    let mut access = changed.clone();
    access.planning.ignore_surface_conditions = false;
    let mut locked = reconfigured.clone();
    r.write_project(&mut locked, p, &access.settings, &access.planning)
        .unwrap();
    let (stored, diffs) = r.component_changes(&reconfigured, &locked, f).unwrap();
    assert!(!stored);
    assert_eq!(diffs.len(), 1);
    assert!(diffs[0].impact.accessibility() && diffs[0].impact.solve());
}

// A plugin field uses a new marker, not another enum case. This field is
// intentionally the same payload type as Factorio's mining productivity.
struct StressLimit;
impl SettingField for StressLimit {
    type Value = f64;
    const DEFINITION: Definition<f64> = Definition::<f64>::new(
        "demo.stress_limit",
        "应力上限",
        SettingImpact::Solve,
        || 100.0,
    )
    .validate(|x| x.is_finite() && *x >= 0.);
}

#[test]
fn raw_world_comparison_preserves_partial_eq_even_for_a_shared_nan() {
    let mut registry = builtin_settings().clone();
    registry.register::<StressLimit>().unwrap();
    let mut w = World::default();
    let owner = w.spawn();
    let p = project();
    registry
        .write_project(&mut w, owner, &p.settings, &p.planning)
        .unwrap();
    // External users of component_changes can build unchecked Worlds.
    // Both the raw built-in and the plugin retain the usual NaN != NaN.
    w.insert_linked(owner, Setting::<StressLimit>::own(f64::NAN));
    w.insert_linked(owner, Setting::<fields::MiningProductivity>::own(f64::NAN));
    let (stored, changes) = registry.component_changes(&w, &w.clone(), owner).unwrap();
    assert!(stored);
    assert_eq!(changes.len(), 2);
    assert!(
        changes
            .iter()
            .all(|d| d.value_changed && !d.ownership_changed)
    );
}

#[test]
fn independent_plugin_field_requires_explicit_registration() {
    let mut r = builtin_settings().clone();
    let value = r#"[{"field":"demo.stress_limit","value":20.5}]"#;
    assert!(r.parse_layer(value).is_err());
    assert!(serde_json::from_str::<LocalSettings>(value).is_err());
    r.register::<StressLimit>().unwrap();
    assert!(r.register::<StressLimit>().is_err());
    let key = r.find("demo.stress_limit").unwrap();
    assert_eq!(key.label(), "应力上限");
    assert_eq!(key.impact(), SettingImpact::Solve);
    let mut world = World::default();
    let p = world.spawn();
    let child = world.spawn();
    let doc = project();
    r.write_project(&mut world, p, &doc.settings, &doc.planning)
        .unwrap();
    r.write_scope(&mut world, child, p, &LocalSettings::default())
        .unwrap();
    assert_eq!(
        *Setting::<StressLimit>::resolve(&world, child).unwrap(),
        100.
    );
    assert!(r.set::<StressLimit>(&mut world, p, 200.).unwrap());
    assert_eq!(
        *Setting::<StressLimit>::resolve(&world, child).unwrap(),
        200.
    );
    let layer = r.parse_layer(value).unwrap();
    r.write_scope(&mut world, child, p, &layer).unwrap();
    assert_eq!(
        *Setting::<StressLimit>::resolve(&world, child).unwrap(),
        20.5
    );
    assert_eq!(r.resolve(&world, child).unwrap().extensions, layer);
    assert_eq!(
        r.project(&world, p)
            .unwrap()
            .extensions
            .value::<StressLimit>(),
        Some(&200.)
    );
    assert_eq!(
        *Setting::<fields::MiningProductivity>::resolve(&world, child).unwrap(),
        0.2
    );
    let v = serde_json::to_string(&r.overrides(&world, child).unwrap()).unwrap();
    assert_eq!(r.parse_layer(&v).unwrap(), layer);
    for v in [f64::NAN, f64::INFINITY, -1.] {
        assert!(r.set::<StressLimit>(&mut world, child, v).is_err());
    }
    assert_eq!(
        *Setting::<StressLimit>::resolve(&world, child).unwrap(),
        20.5
    );
    assert!(
        builtin_settings()
            .write_scope(&mut world, child, p, &layer)
            .is_err()
    );
    assert_eq!(r.overrides(&world, child).unwrap(), layer);
    let mut file = metatorio_runtime::AppDocument::default();
    let mut project = doc;
    project
        .scopes
        .push(metatorio_runtime::StoredScope::Factory(Default::default()));
    project.factories_mut().next_back().unwrap().overrides = layer;
    file.projects.push(project);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("not-registered.metatorio");
    assert!(metatorio_runtime::write_document_file(&file, &path).is_err());
    assert!(!path.exists());
}

#[test]
fn missing_value_is_not_a_saved_null_and_duplicates_are_not_last_writer_wins() {
    for text in [
        r#"[{"field":"quality_limit"}]"#,
        r#"[{"field":"time_scale","value":null}]"#,
        r#"[{"field":"quality_limit","value":null,"ignored":1}]"#,
        r#"[["quality_limit",null]]"#,
        r#"[{"field":"quality_limit","value":null},{"field":"quality_limit","value":"epic"}]"#,
    ] {
        assert!(
            serde_json::from_str::<LocalSettings>(text).is_err(),
            "{text}"
        );
        assert!(builtin_settings().parse_layer(text).is_err(), "{text}");
    }
}

#[test]
fn project_file_reader_checks_both_defaults_and_local_settings_before_converting() {
    use metatorio_runtime::ProjectImport;
    for version in ["2", r#"{"game":"factorio","requires":["scoped-settings"]}"#] {
        let raw =
            |project: &str| format!(r#"{{"schema_version":{version},"projects":[{{{project}}}]}}"#);
        for bad in [
            r#""settings":{"all_accessable":true}"#,
            r#""planning":{"alternative_count":2,"alternative_count":3}"#,
            r#""settings":{"major_quality":null}"#,
            r#""planning":{"alternative_count":4.9}"#,
            r#""settings":{"reactor_neighbours":{"n":2,"\u006e":1}}"#,
            r#""universes":[{"overrides":[{"field":"all_accessable","value":false}]}]"#,
            r#""factories":[{"overrides":[{"field":"machine_preferences","value":[{"id":"a","quality":"rare","rank":2}]}]}]"#,
            r#""factories":[{"overrides":[{"field":"alternative_count","value":4.9}]}]"#,
            r#""factories":[{"overrides":[{"field":"quality_limit","value":"epic","value":null}]}]"#,
            r#""factories":[{"overrides":[{"field":"quality_limit"}]}]"#,
        ] {
            assert!(
                ProjectImport::parse(&raw(bad)).is_err(),
                "v{version}: {bad}"
            );
        }
        let ok = raw(
            r#""settings":{"quality_limit":null,"mining_productivity":1},"planning":{"alternative_count":4}"#,
        );
        let d = ProjectImport::parse(&ok).unwrap().into_document().unwrap();
        let p = &d.projects[0];
        assert_eq!(p.settings.quality_limit, None);
        assert_eq!(p.settings.mining_productivity, 1.);
        assert_eq!(p.planning.alternative_count, Some(4));
    }
}

#[test]
#[cfg(target_pointer_width = "64")]
fn large_integers_never_pass_through_a_float_in_the_rust_reader() {
    let raw = r#"{"schema_version":{"game":"factorio","requires":["scoped-settings"]},"projects":[{"planning":{"alternative_count":9007199254740993},"factories":[{"overrides":[{"field":"alternative_count","value":9007199254740995}]}]}]}"#;
    let document = metatorio_runtime::ProjectImport::parse(raw)
        .unwrap()
        .into_document()
        .unwrap();
    let p = &document.projects[0];
    assert_eq!(p.planning.alternative_count, Some(9_007_199_254_740_993));
    let local = &p.factories().next().unwrap().overrides;
    assert_eq!(
        local.value::<fields::AlternativeCount>(),
        Some(&Some(9_007_199_254_740_995))
    );
    assert!(
        serde_json::to_string(&local)
            .unwrap()
            .contains("9007199254740995")
    );
    let maximum = r#"[{"field":"alternative_count","value":18446744073709551615}]"#;
    let value = builtin_settings().parse_layer(maximum).unwrap();
    assert_eq!(
        value.value::<fields::AlternativeCount>(),
        Some(&Some(usize::MAX))
    );
}

#[test]
fn custom_layer_and_project_input_enforce_the_same_named_shape() {
    let registry = builtin_settings();
    for bad in [
        r#"[{"field":"orbital_transport_costs","value":[]}]"#,
        r#"[{"field":"machine_preferences","value":[{"id":"x","quality":"rare","rank":3}]}]"#,
    ] {
        assert!(registry.parse_layer(bad).is_err(), "{bad}");
        assert!(serde_json::from_str::<LocalSettings>(bad).is_err(), "{bad}");
    }
    // Only raw entry points can recover duplicate keys or a rounded-to-zero number.
    for bad in [
        r#"[{"field":"reactor_neighbours","value":{"a":1,"\u0061":3}}]"#,
        r#"[{"field":"mining_productivity","value":1e-500}]"#,
    ] {
        assert!(registry.parse_layer(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_wider_registry_cannot_mask_tracked_settings() {
    let mut host = builtin_settings().clone();
    host.register::<StressLimit>().unwrap();
    let layer=host.parse_layer(r#"[{"field":"demo.stress_limit","value":400},{"field":"major_quality","value":"legendary"}]"#).unwrap();
    let doc = project();
    let mut before = World::default();
    let p = before.spawn();
    let f = before.spawn();
    host.write_project(&mut before, p, &doc.settings, &doc.planning)
        .unwrap();
    host.write_scope(&mut before, f, p, &LocalSettings::default())
        .unwrap();
    let mut after = before.clone();
    host.write_scope(&mut after, f, p, &layer).unwrap();
    let (_, all) = host.component_changes(&before, &after, f).unwrap();
    assert_eq!(all.len(), 2);
    let (_, changes) = builtin_settings()
        .component_changes(&before, &after, f)
        .unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].key, fields::MajorQuality::KEY);
    assert!(changes[0].value_changed);
}

#[test]
fn foreign_settings_are_rejected_before_an_import_starts() {
    use metatorio_runtime::ProjectId;
    use metatorio_runtime::{AppDocument, Runtime, RuntimeError, RuntimeState};

    let mut provider = builtin_settings().clone();
    provider.register::<StressLimit>().unwrap();
    let foreign = provider
        .parse_layer(r#"[{"field":"demo.stress_limit","value":42}]"#)
        .unwrap();
    let initial: AppDocument = serde_json::from_value(json!({"projects":[{"id":1}]})).unwrap();
    let accepts_error =
        |error: RuntimeError| assert!(error.to_string().contains("demo.stress_limit"));

    for universe in [false, true] {
        let mut batch: AppDocument = serde_json::from_value(json!({"projects":[
            {"id":1}, {"id":100,"factories":[{"id":101}],"universes":[{"id":102}]}
        ]}))
        .unwrap();
        if universe {
            batch.projects[1].universes_mut().next().unwrap().overrides = foreign.clone();
        } else {
            batch.projects[1].factories_mut().next().unwrap().overrides = foreign.clone();
        }
        accepts_error(RuntimeState::new(batch.clone()).unwrap_err());
        let Err(error) = Runtime::from_document(batch.clone()) else {
            panic!("unregistered layer was accepted")
        };
        accepts_error(error);

        let mut state = RuntimeState::new(initial.clone()).unwrap();
        state.import_projects(initial.clone()).unwrap();
        state.undo().unwrap();
        let before = state.checkpoint();
        let snapshot = state.read_snapshot();
        accepts_error(state.import_projects(batch).unwrap_err());
        assert_eq!(state.checkpoint(), before);
        assert!(snapshot.is_current(&state));
        let owner = snapshot.project(ProjectId(1)).unwrap().entity();
        assert_eq!(state.read_project(ProjectId(1)).unwrap().entity(), owner);
        assert!(std::ptr::eq(
            snapshot.world().get::<ProjectId>(owner).unwrap(),
            state.world().get::<ProjectId>(owner).unwrap()
        ));

        // A rejected batch neither consumed the first project's ID nor cleared redo.
        state.redo().unwrap();
        assert_eq!(state.project_rows().len(), 2);
        state.import_projects(initial.clone()).unwrap();
        assert_eq!(state.project_rows().nth(2).unwrap().id().0, 3);
    }
}

#[test]
fn resetting_and_detaching_fields_reject_unregistered_keys_atomically() {
    use metatorio_runtime::{
        AppMessage, FactoryId, ProjectId, RuntimeState, ScopeAction, UniverseId,
        analysis::AnalysisScope,
    };
    let mut state = RuntimeState::new(
        serde_json::from_value(json!({"projects":[{
            "id":1, "factories":[{"id":2}], "universes":[{"id":3}]
        }]}))
        .unwrap(),
    )
    .unwrap();
    for target in [
        AnalysisScope::Factory(FactoryId(2)),
        AnalysisScope::Universe(UniverseId(3)),
    ] {
        let issue = |action| AppMessage::edit(ProjectId(1), target, action);
        let keys = vec![fields::TimeScale::KEY, StressLimit::KEY];
        let before = state.read_snapshot();
        let error = state
            .dispatch(issue(ScopeAction::LocalizeSettings {
                fields: keys.clone(),
            }))
            .unwrap_err();
        assert!(error.to_string().contains("demo.stress_limit"));
        assert!(before.is_current(&state));
        assert!(
            state
                .dispatch(issue(ScopeAction::LocalizeSettings {
                    fields: vec![fields::TimeScale::KEY]
                }))
                .unwrap()
                .changed
        );
        let after = state.read_snapshot();
        let error = state
            .dispatch(issue(ScopeAction::InheritSettings { fields: keys }))
            .unwrap_err();
        assert!(error.to_string().contains("demo.stress_limit"));
        assert!(after.is_current(&state));
        state.undo().unwrap();
        state.redo().unwrap();
        assert!(
            state
                .dispatch(issue(ScopeAction::InheritSettings {
                    fields: vec![fields::TimeScale::KEY]
                }))
                .unwrap()
                .changed
        );
    }
}

#[test]
fn offline_noop_preserves_the_link_but_explicit_equal_writes_pin_it() {
    use metatorio_runtime::{
        AppMessage, FactoryId, PlanningAction, ProjectId, RuntimeState, ScopeAction, SettingAction,
        UniverseId, analysis::AnalysisScope,
    };
    let project = ProjectId(1);
    for target in [
        AnalysisScope::Factory(FactoryId(2)),
        AnalysisScope::Universe(UniverseId(3)),
    ] {
        let doc = serde_json::from_value(json!({"projects":[{
            "id":1, "factories":[{"id":2}], "universes":[{"id":3}],
            "settings":{"mining_productivity":0.25},
            "planning":{"enumerate_modules":[{"id":"speed","quality":"rare"}]}
        }]}))
        .unwrap();
        let mut state = RuntimeState::new(doc).unwrap();
        let owner = state.project_entity(project).unwrap();
        let child = state.scope_entity(project, target).unwrap();
        let local = |action| AppMessage::Settings {
            project,
            target: Some(target),
            action,
        };
        let remove = |grade| {
            local(SettingAction::Planning(
                PlanningAction::RemoveEnumeratedModule {
                    module: metatorio_core::IdWithQuality::new("speed", grade),
                },
            ))
        };
        let before = state.checkpoint();
        assert!(!state.dispatch(remove("normal")).unwrap().changed);
        assert_eq!(state.checkpoint(), before);
        assert!(matches!(
            state.world().get::<Setting<fields::EnumerateModules>>(child),
            Some(Setting::Inherit(parent)) if *parent == owner
        ));

        // A real incremental removal can intentionally mask the parent with an empty list.
        assert!(state.dispatch(remove("rare")).unwrap().changed);
        assert!(matches!(
            state.world().get::<Setting<fields::EnumerateModules>>(child),
            Some(Setting::Own(items)) if items.is_empty()
        ));
        state.undo().unwrap();
        for command in [
            local(SettingAction::replace::<fields::MiningProductivity>(0.25)),
            AppMessage::edit(
                project,
                target,
                ScopeAction::LocalizeSettings {
                    fields: vec![fields::EnumerateModules::KEY],
                },
            ),
        ] {
            assert!(state.dispatch(command.clone()).unwrap().changed);
            assert!(!state.dispatch(command).unwrap().changed);
        }
        let scope = state.read_scope(project, target).unwrap();
        assert_eq!(scope.local_fields().count(), 2);
        assert_eq!(
            *scope.setting::<fields::MiningProductivity>().unwrap(),
            0.25
        );
        assert_eq!(
            scope.setting::<fields::EnumerateModules>().unwrap()[0].quality,
            "rare"
        );
    }
}

#[test]
fn offline_list_commands_obey_the_same_checks_before_changing_history() {
    use metatorio_runtime::{
        AppMessage, FactoryId, PlanningAction, ProjectId, RuntimeState, ScopeAction, SettingAction,
        UniverseId, analysis::AnalysisScope,
    };
    let project = ProjectId(1);
    let mut state = RuntimeState::new(serde_json::from_value(json!({"projects":[{
        "id":1, "factories":[{"id":2}], "universes":[{"id":3}], "planning":{"enumerate_beacons":[{}]}
    }]})).unwrap()).unwrap();
    let set = |name: &str| SettingAction::SetInfiniteTechLevel {
        level: metatorio_runtime::InfiniteTechLevel {
            tech: name.to_owned(),
            level: 3,
        },
    };
    state
        .dispatch(AppMessage::Settings {
            project,
            target: None,
            action: set("drill"),
        })
        .unwrap();
    state.undo().unwrap();
    let before = state.checkpoint();
    let view = state.read_snapshot();
    let mut plan = metatorio_runtime::AutoBeaconPlan::default();
    plan.module_config
        .beacons
        .push(metatorio_core::BeaconConfig {
            beacon: "test".into(),
            share: f64::NAN,
            ..Default::default()
        });
    for action in [
        set(""),
        SettingAction::SetRecipeProductivity {
            productivity: Default::default(),
        },
        SettingAction::Planning(PlanningAction::SetEnumeratedBeacon { beacon: 0, plan }),
    ] {
        for target in [
            None,
            Some(AnalysisScope::Factory(FactoryId(2))),
            Some(AnalysisScope::Universe(UniverseId(3))),
        ] {
            assert!(
                state
                    .dispatch(AppMessage::Settings {
                        project,
                        target,
                        action: action.clone()
                    })
                    .is_err()
            );
        }
    }
    assert_eq!(state.checkpoint(), before);
    assert!(view.is_current(&state));
    let held = view.project(project).unwrap();
    let live = state.read_project(project).unwrap();
    assert_eq!(held.entity(), live.entity());
    assert!(std::ptr::eq(
        held.setting::<fields::InfiniteLevels>().unwrap(),
        live.setting::<fields::InfiniteLevels>().unwrap()
    ));
    assert!(std::ptr::eq(
        held.setting::<fields::EnumerateBeacons>().unwrap(),
        live.setting::<fields::EnumerateBeacons>().unwrap()
    ));
    state.redo().unwrap();
    let target = AnalysisScope::Factory(FactoryId(2));
    state
        .dispatch(AppMessage::edit(
            project,
            target,
            ScopeAction::LocalizeSettings {
                fields: vec![fields::InfiniteLevels::KEY],
            },
        ))
        .unwrap();
    assert_eq!(
        state
            .setting::<fields::InfiniteLevels>(project, Some(target))
            .unwrap()[0]
            .tech,
        "drill"
    );
}

#[test]
fn project_defaults_cannot_serialize_nonfinite_numbers_as_null() {
    use metatorio_runtime::{AppDocument, RuntimeState, write_document_file};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project.metatorio");
    let valid = AppDocument {
        projects: vec![project()],
        ..Default::default()
    };
    write_document_file(&valid, &path).unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut state = RuntimeState::new(valid.clone()).unwrap();
    let mut world = World::default();
    let parent = world.spawn();
    let registry = builtin_settings();
    let p = &valid.projects[0];
    registry
        .write_project(&mut world, parent, &p.settings, &p.planning)
        .unwrap();
    let active = registry.project(&world, parent).unwrap();
    for i in 0..4 {
        let mut invalid = valid.clone();
        let p = &mut invalid.projects[0];
        p.settings.all_accessible = false;
        match i {
            0 => p.settings.mining_productivity = f64::NAN,
            1 => p.settings.orbital_transport_costs.item_flow_penalty_per_sec = f64::INFINITY,
            2 => p.settings.recipe_productivity[0].productivity = f64::NAN,
            _ => p.planning.enumerate_beacons[0].module_config.beacons.push(
                metatorio_core::BeaconConfig {
                    share: f64::NEG_INFINITY,
                    ..Default::default()
                },
            ),
        }
        assert!(
            registry
                .write_project(&mut world, parent, &p.settings, &p.planning)
                .is_err()
        );
        assert_eq!(registry.project(&world, parent).unwrap(), active);
        assert!(RuntimeState::new(invalid.clone()).is_err());
        assert!(state.import_projects(invalid.clone()).is_err());
        assert!(write_document_file(&invalid, &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    assert_eq!(state.read_snapshot().export_document(), valid);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn repairable_old_defaults_can_be_preserved_and_cleaned_one_at_a_time() {
    use metatorio_runtime::{
        AppDocument, AppMessage, ProjectId, ProjectImport, RuntimeState, SettingAction,
        write_document_file,
    };
    let doc=ProjectImport::parse(r#"{"schema_version":2,"projects":[{"id":1,
        "planning":{"alternative_count":0},
        "settings":{"recipe_productivity":[{"recipe":"","productivity":1},{"recipe":"bad","productivity":-1}]}
    }]}"#).unwrap().into_document().unwrap();
    let mut state = RuntimeState::new(doc.clone()).unwrap();
    let path = tempfile::tempdir().unwrap();
    let file = path.path().join("old.metatorio");
    write_document_file(&state.read_snapshot().export_document(), &file).unwrap();
    assert_eq!(
        ProjectImport::read(&file).unwrap().into_document().unwrap(),
        AppDocument {
            origin: Default::default(),
            ..doc.clone()
        }
    );
    let project = ProjectId(1);
    for recipe in ["", "bad"] {
        state
            .dispatch(AppMessage::Settings {
                project,
                target: None,
                action: SettingAction::RemoveRecipeProductivity {
                    recipe: recipe.into(),
                },
            })
            .unwrap();
    }
    assert!(
        state
            .setting::<fields::RecipeProductivity>(project, None)
            .unwrap()
            .is_empty()
    );
    state.undo().unwrap();
    state.undo().unwrap();
    assert_eq!(state.export_project(project).unwrap(), doc.projects[0]);

    // The same file on an installed game must be no harder to repair than
    // the offline copy, even while another malformed default remains.
    let mut runtime = mounted(doc.clone());
    for recipe in ["", "bad"] {
        let action = SettingAction::RemoveRecipeProductivity {
            recipe: recipe.into(),
        };
        assert!(
            runtime
                .dispatch(AppMessage::Settings {
                    project,
                    target: None,
                    action
                })
                .unwrap()
                .changed
        );
    }
    assert!(
        runtime
            .state()
            .setting::<fields::RecipeProductivity>(project, None)
            .unwrap()
            .is_empty()
    );
    runtime.undo().unwrap();
    runtime.undo().unwrap();
    assert_eq!(
        runtime.state().export_project(project).unwrap(),
        doc.projects[0]
    );
}

fn mounted(document: metatorio_runtime::AppDocument) -> metatorio_runtime::Runtime {
    use metatorio_data::store::PrototypeStore;
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "assembling-machine":{"press":{"crafting_categories":["crafting"],"crafting_speed":1.0}},
        "module":{"speed":{"category":"speed","tier":1,"effect":{"speed":0.5}}},
        "technology":{"current":{"enabled":true}}
    }))
    .unwrap();
    let mut runtime = metatorio_runtime::Runtime::from_document(document).unwrap();
    runtime
        .install_context("replacement".into(), store)
        .unwrap();
    runtime.set_active_context(Some("replacement".into()));
    runtime
}

#[test]
fn mounted_cleanup_matches_the_visible_key_even_after_a_mod_or_quality_disappears() {
    use metatorio_core::IdWithQuality;
    use metatorio_runtime::{
        AppMessage, FactoryId, InfiniteTechLevel, PlanningAction::*, ProjectId, RecipeProductivity,
        SettingAction::*, UniverseId, analysis::AnalysisScope,
    };
    let project = ProjectId(1);
    let machine = IdWithQuality::new("press", "lost");
    let module = IdWithQuality::new("speed", "lost");
    let factory = AnalysisScope::Factory(FactoryId(2));
    let universe = AnalysisScope::Universe(UniverseId(3));
    for target in [None, Some(factory), Some(universe)] {
        let mut r = mounted(serde_json::from_value(json!({"projects":[{
            "id":1, "context_id":"replacement", "factories":[{"id":2}], "universes":[{"id":3}],
            "settings":{
                "infinite_levels":[{"tech":"old-tech","level":3}],
                "recipe_productivity":[{"recipe":"old-recipe","productivity":0.5}]
            },
            "planning":{
                "machine_preferences":[machine,{"id":"press","quality":"normal"}],
                "enumerate_modules":[module,{"id":"speed","quality":"normal"},{"id":"old","quality":"normal"}]
            }
        }]})).unwrap());
        let edit = |action| AppMessage::Settings {
            project,
            target,
            action,
        };
        let remove_module = |id, quality| {
            Planning(RemoveEnumeratedModule {
                module: IdWithQuality::new(id, quality),
            })
        };
        let before = r.state().read_snapshot();
        for action in [
            RemoveRecipeProductivity {
                recipe: "old-recpe".into(),
            },
            RemoveInfiniteTechLevel {
                tech: "old-tec".into(),
            },
            Planning(RemoveMachinePreference {
                machine: IdWithQuality::new("press", "lost-typo"),
            }),
            remove_module("speed", "lost-typo"),
            remove_module("old", "lost"),
            SetRecipeProductivity {
                productivity: RecipeProductivity {
                    recipe: "old-recipe".into(),
                    productivity: 0.9,
                },
            },
            SetInfiniteTechLevel {
                level: InfiniteTechLevel {
                    tech: "old-tech".into(),
                    level: 9,
                },
            },
            Planning(AddMachinePreference {
                machine: machine.clone(),
            }),
            Planning(ReorderMachinePreference {
                machine: machine.clone(),
                position: 1,
            }),
            Planning(AddEnumeratedModule {
                module: module.clone(),
            }),
        ] {
            assert!(r.dispatch(edit(action)).is_err());
            assert!(before.is_current(r.state()));
        }
        // The current catalog knows this name, so removal is idempotent.
        assert!(
            !r.dispatch(edit(RemoveInfiniteTechLevel {
                tech: "current".into()
            }))
            .unwrap()
            .changed
        );
        assert!(before.is_current(r.state()));

        let removals = [
            RemoveRecipeProductivity {
                recipe: "old-recipe".into(),
            },
            RemoveInfiniteTechLevel {
                tech: "old-tech".into(),
            },
            Planning(RemoveMachinePreference {
                machine: machine.clone(),
            }),
            remove_module("speed", "lost"),
            // This second removal must see the detached list.
            remove_module("old", "normal"),
        ];
        for action in &removals {
            assert!(r.dispatch(edit(action.clone())).unwrap().changed);
            let after = r.state().read_snapshot();
            // The old key is now absent, even if the parent still contains it.
            assert!(r.dispatch(edit(action.clone())).is_err());
            assert!(after.is_current(r.state()));
        }
        for view in [None, Some(factory), Some(universe)] {
            let repaired = target.is_none() || target == view;
            let state = r.state();
            assert_eq!(
                state
                    .setting::<fields::RecipeProductivity>(project, view)
                    .unwrap()
                    .is_empty(),
                repaired
            );
            assert_eq!(
                state
                    .setting::<fields::InfiniteLevels>(project, view)
                    .unwrap()
                    .is_empty(),
                repaired
            );
            let machines = state
                .setting::<fields::MachinePreferences>(project, view)
                .unwrap();
            let modules = state
                .setting::<fields::EnumerateModules>(project, view)
                .unwrap();
            if repaired {
                assert_eq!(machines, &[IdWithQuality::new("press", "normal")]);
                assert_eq!(modules, &[IdWithQuality::new("speed", "normal")]);
            } else {
                assert_eq!(machines[0], machine);
                assert_eq!(modules[0], module);
                assert_eq!(modules.len(), 3);
            }
        }
        for _ in &removals {
            r.undo().unwrap();
        }
        for child in [factory, universe] {
            assert_eq!(
                r.state()
                    .read_scope(project, child)
                    .unwrap()
                    .local_fields()
                    .count(),
                0
            );
        }
        assert_eq!(
            r.state()
                .setting::<fields::EnumerateModules>(project, target)
                .unwrap()
                .len(),
            3
        );
        assert!(
            r.dispatch(edit(remove_module("speed", "lost-typo")))
                .is_err()
        );
        for _ in &removals {
            r.redo().unwrap();
        }
        assert_eq!(
            r.state()
                .setting::<fields::EnumerateModules>(project, target)
                .unwrap(),
            &[IdWithQuality::new("speed", "normal")]
        );
    }
}
