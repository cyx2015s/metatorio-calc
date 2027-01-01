//! Boundaries shared by desktop and headless file operations.
use metatorio_factorio_model::ProjectId;
use metatorio_factorio_project::ProjectImport;
use metatorio_factorio_project::ScopeAction;
use metatorio_factorio_project::{
    AppDocument, ProjectDocument, RuntimeState, settings::fields, write_document_file,
};
use std::fs;

mod offshore;
mod persisted;

#[test]
fn bom_legacy_and_typed_documents_append_without_changing_existing_projects() {
    let mut runtime = RuntimeState::new(sample()).unwrap();
    let old =
        ProjectImport::parse("\u{feff}{\"proj\":{},\"factories\":[],\"name\":\"legacy\"}").unwrap();
    assert!(old.is_legacy());
    runtime.import_file(old, None, None).unwrap();
    let mut saved = sample();
    saved.projects[0].name = "typed".into();
    let json = serde_json::to_string(&saved).unwrap();
    let modern = ProjectImport::parse(&format!("\u{feff}{json}")).unwrap();
    assert!(!modern.is_legacy());
    runtime.import_file(modern, None, None).unwrap();
    let projects: Vec<_> = runtime.project_rows().collect();
    assert_eq!(projects.len(), 3);
    assert_eq!(
        runtime.export_project(projects[0].id()).unwrap(),
        sample().projects[0]
    );
    assert_eq!(projects[1].name(), "legacy");
    assert_eq!(projects[2].name(), "typed");
    assert_ne!(projects[0].id(), projects[1].id());
    assert_ne!(projects[0].id(), projects[2].id());
    assert_ne!(projects[1].id(), projects[2].id());
}

fn sample() -> AppDocument {
    AppDocument {
        projects: vec![ProjectDocument {
            id: ProjectId(1),
            name: "合金".into(),
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[test]
fn a_sibling_file_must_not_be_used_as_scratch_storage() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("test.json");
    let sibling = dir.path().join("test.json.tmp");
    fs::write(&sibling, "previous recovery file").unwrap();
    fs::write(&dest, "old").unwrap();
    write_document_file(&sample(), &dest).unwrap();
    assert_eq!(
        fs::read_to_string(sibling).unwrap(),
        "previous recovery file"
    );
    assert_eq!(
        serde_json::from_slice::<AppDocument>(&fs::read(dest).unwrap()).unwrap(),
        sample()
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn failed_replacement_leaves_the_destination_and_no_scratch_file() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("test.json");
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("keep"), "unchanged").unwrap();
    assert!(write_document_file(&sample(), &dest).is_err());
    assert_eq!(fs::read_to_string(dest.join("keep")).unwrap(), "unchanged");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn duplicate_keys_are_rejected_before_migration_or_overwriting_a_budget() {
    for text in [
        r#"{"projects":[{"id":9}],"projects":[{"id":10}]}"#,
        r#"{"projects":[{"id":9,"factories":[{"id":10,"budgets":[{"metric":"machines","max":0,"max":10}]}]}]}"#,
        r#"{"projects":[{"id":9,"factories":[{"id":10,"budgets":[{
          "metric":{"linear":{"version":1,"id":"n:k","label":"load","unit":"kW","assumptions":[],
          "terms":[{"measure":{"machine":{"id":"mill","quality":"normal"}},"factor":2,"factor":0.01}]}},
          "max":1}]}]}]}"#,
        r#"{"projects":[{"settings":{"reactor_neighbours":{"reactor":0,"reactor":4}}}]}"#,
        r#"{"projects":[{"settings":{"reactor_neighbours":{"reactor":0,"\u0072eactor":4}}}]}"#,
        r#"{"projects":[{"settings":{"reactor_neighbours":{"\ud83c\udf0c":0,"🌌":4}}}]}"#,
        r#"{"proj":{"recipe_productivity":{"r":1.0,"\u0072":2.0}},"factories":[]}"#,
        r#"{"proj":{},"factories":[{"target":[["Electricity",2]],"target":[]}]}"#,
        r#"{"schema_version":1,"projects":[{"settings":{"marked_inaccessible":["x"],"marked_inaccessible":[]}}]}"#,
        r#"{"schema_version":1,"projects":[{"factories":[{"mechanics":[{"mechanic":{"type":"boiler","mode":"x","mode":null}}]}]}]}"#,
        r#"{"projects":[{"factories":[{"mechanics":[{"mechanic":{"type":"recipe","type":"mining"}}]}]}]}"#,
        r#"{"projects":[{"factories":[{"mechanics":[{"mechanic":{"fuel":{"fluid":"oil","kind":"fluid","k\u0069nd":"fluid"},"type":"recipe"}}]}]}]}"#,
        r#"{"projects":[{"universes":[{"mechanics":[{"mechanic":{"type":"local","mechanic":{"type":"recipe","machine":{"quality":"normal","id":"a","id":"b"}}}}]}]}]}"#,
    ] {
        assert!(ProjectImport::parse(text).is_err(), "accepted {text}");
    }
}

#[test]
fn escaped_and_late_keys_are_compared_per_object_and_after_decoding() {
    let names = (0..300)
        .map(|i| format!(r#""n{i}":1"#))
        .collect::<Vec<_>>()
        .join(",");
    let file = |last: &str| {
        format!(
            r#"{{"pr\u006Fjects":[{{"settings":{{"reactor_neighbours":{{{names},{last}}}}},"factories":[{{"name":"\"n0\":3, 1e-500, \\n","mechanics":[{{"mechanic":{{"machine":{{"id":"n1","quality":"normal"}},"type":"recipe"}}}},{{"mechanic":{{"type":"recipe"}}}}]}}]}},{{"settings":{{"reactor_neighbours":{{"n0":2}}}}}}]}}"#
        )
    };
    let mut runtime = RuntimeState::default();
    runtime
        .import_file(
            ProjectImport::parse(&file(r#""n\u00330x":3"#)).unwrap(),
            None,
            None,
        )
        .unwrap();
    let mut projects = runtime.project_rows();
    let first = projects
        .next()
        .unwrap()
        .setting::<fields::ReactorNeighbours>()
        .unwrap();
    let second = projects
        .next()
        .unwrap()
        .setting::<fields::ReactorNeighbours>()
        .unwrap();
    assert_eq!(first["n30x"], 3);
    assert_eq!(second["n0"], 2);
    assert!(ProjectImport::parse(&file(r#""n\u00330":3"#)).is_err());
}

#[test]
fn typed_setting_errors_point_to_the_original_unsorted_override() {
    for scope in ["factories", "universes"] {
        let input = serde_json::json!({"schema_version":{"game":"factorio","requires":["scoped-settings"]},"projects":[{},{
            scope:[{},{"overrides":[
                {"field":"quality_limit","value":null},
                {"field":"machine_preferences","value":[{"id":"mill","quality":"rare","rank":7}]}
            ]}]
        }]});
        let mut runtime = RuntimeState::default();
        let from_text = ProjectImport::parse(&input.to_string()).err().unwrap();
        let from_value = ProjectImport::from_value(input)
            .and_then(|file| runtime.import_file(file, None, None))
            .unwrap_err();
        let path = format!("projects[1].{scope}[1].overrides[1]");
        for error in [from_text, from_value] {
            let message = error.to_string();
            assert!(message.contains(&path), "{message}");
            assert!(message.contains("machine_preferences.0.rank"), "{message}");
        }
    }
}

#[test]
fn flow_tags_and_escaped_names_keep_the_same_path_after_multiple_entries() {
    let source = r#"{"projects":[{"factories":[{"mechanics":[
        {"mechanic":{"type":"recipe","fuel":{"kind":"item","item":{"id":"oil","quality":"normal"}}}},
        {"mechanic":{"type":"boiler","heat_temperature":null}},
        {"mech\u0061nic":{"fuel":{"fluid":"oil","kind":"fluid"},"type":"recipe"}}
    ]}]}]}"#;
    ProjectImport::parse(source).unwrap();
    let bad = source.replace(
        r#""fluid":"oil""#,
        r#""fluid":"oil","it\u0065m":{"id":"coal","quality":"normal"}"#,
    );
    let path = "projects.0.factories.0.mechanics.2.mechanic.fuel.item";
    let file = ProjectImport::parse(&bad).err().unwrap().to_string();
    assert!(file.contains(path), "{file}");
    let mut rt = RuntimeState::default();
    let from_value = ProjectImport::from_value(serde_json::from_str(&bad).unwrap())
        .and_then(|file| rt.import_file(file, None, None))
        .unwrap_err()
        .to_string();
    assert_eq!(from_value, file);
}

#[test]
fn unknown_constraints_are_rejected_before_import_from_either_source() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unknown.metatorio");
    let mut rt = RuntimeState::new(sample()).unwrap();
    let before = rt.checkpoint();
    for (project, field) in [
        (
            json!({"required_extensions":{"third:heat":1}}),
            "required_extensions",
        ),
        (
            json!({"factories":[{"budget":[{"metric":"machines","max":0}]}]}),
            "factories.0.budget",
        ),
        (
            json!({"universes":[{"targets":[{"station":"west"}]}]}),
            "universes.0.targets.0.station",
        ),
        (
            json!({"universes":[{"targets":[{"flow":{"location":{"kind":"space","station":"north"}}}]}]}),
            "flow.location.station",
        ),
        (
            json!({"universes":[{"target_expressions":[{"terms":[
                {"flow":{"flow":"Heat","station":"north"}}
            ]}]}]}),
            "target_expressions.0.terms.0.flow.station",
        ),
        (
            json!({"factories":[{"mechanics":[{"mechanic":{
                "type":"boiler","heat_temperatur":500
            }}]}]}),
            "factories.0.mechanics.0.mechanic.heat_temperatur",
        ),
        (
            json!({"factories":[{"mechanics":[{"mechanic":{
                "type":"recipe","machine":{"id":"mill","quality":"normal","tier":3}
            }}]}]}),
            "mechanic.machine.tier",
        ),
        (
            json!({"universes":[{"mechanics":[{"mechanic":{
                "type":"local","mechanic":{"type":"mining","fuel":{"kind":"fluid","fluid":"oil","grade":4}}
            }}]}]}),
            "universes.0.mechanics.0.mechanic.mechanic.fuel.grade",
        ),
        (
            json!({"universes":[{"mechanics":[{"mechanic":{
                "type":"rocket-export","location":{"kind":"space","station":"north"}
            }}]}]}),
            "mechanic.location.station",
        ),
    ] {
        let value = json!({"schema_version":2,"projects":[{"name":"valid"},project]});
        let text = value.to_string();
        fs::write(&path, &text).unwrap();
        for result in [
            ProjectImport::read(&path).and_then(|file| rt.import_file(file, None, None)),
            ProjectImport::from_value(value).and_then(|file| rt.import_file(file, None, None)),
        ] {
            let error = result.unwrap_err().to_string();
            // Strict readers report the offending field separately from its
            // parent. The archive scanner reports a dotted path in one piece.
            let path = error
                .replace('[', ".")
                .replace(']', "")
                .replace(": unknown field `", ".");
            assert!(
                path.contains("projects.1.") && path.contains(field),
                "{error}"
            );
        }
        assert_eq!(rt.checkpoint(), before);
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn positional_envelopes_do_not_bypass_tagged_mechanism_checks() {
    let good = r#"[2,[[1,"project",{},{},null,[
        [2,"factory",{},[],[],[],[
            [3,true,{"type":"recipe","module_config":[[],[]],"recipe":["gear","normal"]}]
        ]]
    ],[
        [4,"universe",[[5,true,{"type":"local","mechanic":{"type":"mining"}}]]]
    ]]]]"#;
    ProjectImport::parse(good).unwrap();
    let positional = good.replace(
        r#"{"type":"recipe","module_config":[[],[]],"recipe":["gear","normal"]}"#,
        r#"["recipe",["gear","normal"],["mill","normal"],{}]"#,
    );
    ProjectImport::parse(&positional).unwrap();
    let unknown = positional.replace(r#"["mill","normal"],{}"#, r#"["mill","normal"],{"tier":3}"#);
    let error = ProjectImport::parse(&unknown).err().unwrap().to_string();
    assert!(error.contains("tier"), "{error}");
    let from_value = ProjectImport::from_value(serde_json::from_str(&unknown).unwrap())
        .and_then(|file| RuntimeState::default().import_file(file, None, None))
        .unwrap_err()
        .to_string();
    assert_eq!(from_value, error);
    for (source, replacement) in [
        (
            r#""recipe":["gear","normal"]"#,
            r#""recipe":{"id":"gear","quality":"normal","tier":4}"#,
        ),
        (r#""type":"mining""#, r#""type":"mining","tier":4"#),
    ] {
        let error = ProjectImport::parse(&good.replace(source, replacement))
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("tier"), "{error}");
    }
}

#[test]
fn known_old_fields_and_empty_legacy_templates_stay_readable() {
    let mut rt = RuntimeState::default();
    let text = r#"{"schema_version":1,"projects":[{
        "settings":{"marked_accessible":[],"marked_inaccessible":[],"tech_milestones":[]},
        "factories":[{
        "settings":{"major_quality":"rare"},
        "mechanics":[
            {"mechanic":{"type":"fluid-fuel","fluid":"oil"}},
            {"mechanic":{"type":"boiler","heat_temperature":null,"mode":null,"fuel_temperature":null}},
            {"mechanic":{"type":"mining","fuel_temperature":null},
             "planning":{"alternative_count":1,"enumerate_modules":[],"enumerate_beacons":[],"machine_preferences":[]}}
        ]
    }]}]}"#;
    rt.import_file(ProjectImport::parse(text).unwrap(), None, None)
        .unwrap();
    let first = rt.project_rows().next().unwrap();
    assert_eq!(first.setting::<fields::MajorQuality>().unwrap(), "rare");
    let old = r#"{"proj":{},"factories":[{"mechanics":[
        {"type":"third:machine","instances":[]},
        {"type":"factorio:recipe","instances":[{"machine":["old",0]}]}
    ]}]}"#;
    rt.import_file(ProjectImport::parse(old).unwrap(), None, None)
        .unwrap();
    let legacy = rt.project_rows().nth(1).unwrap();
    let (_, factory) = legacy.factories().next().unwrap();
    assert_eq!(factory.len(), 1);
    assert_eq!(factory.row(0).content.machine.unwrap().id, "old");
}

#[test]
fn removed_v1_overrides_are_not_equivalent_to_empty_defaults() {
    use serde_json::json;
    for (project, path) in [
        (
            json!({"settings":{"marked_inaccessible":[{"Item":"coal"}]}}),
            "settings.marked_inaccessible",
        ),
        (
            json!({"factories":[{"mechanics":[{"planning":{"alternative_count":2}}]}]}),
            "mechanics.0.planning",
        ),
        (
            json!({"factories":[{"mechanics":[{"mechanic":{"type":"fluid-fuel","fluid":"oil","temperature":20}}]}]}),
            "mechanic.temperature",
        ),
        (
            json!({"factories":[{"mechanics":[{"mechanic":{"type":"boiler","mode":"heat-fluid-inside"}}]}]}),
            "mechanic.mode",
        ),
    ] {
        let value = json!({"schema_version":1,"projects":[project]});
        let error = ProjectImport::parse(&value.to_string())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(path), "{error}");
    }
}

#[test]
fn legacy_migration_cannot_drop_an_unsupported_machine() {
    use serde_json::json;
    let mut rt = RuntimeState::new(sample()).unwrap();
    let before = rt.checkpoint();
    for bad in [
        json!({"type":"third:kiln","instances":[{"heat":10}]}),
        json!({"type":"third:kiln","instances":{"heat":10}}),
        json!({"type":"factorio:fluid-fuel","instances":[{"fluid":"oil","temperature":20}]}),
        json!({"instances":[{}]}),
    ] {
        let fuel = bad["type"] == "factorio:fluid-fuel";
        let old = json!({"proj":{},"factories":[{},{"mechanics":[bad]}]});
        let e = ProjectImport::from_value(old)
            .and_then(|file| rt.import_file(file, None, None))
            .unwrap_err()
            .to_string();
        assert!(e.contains("factories.1.mechanics.0"), "{e}");
        if fuel {
            assert!(e.contains("instances.0.temperature"), "{e}");
        }
        assert_eq!(rt.checkpoint(), before);
    }
}

const JS_MAX: u64 = (1 << 53) - 1;

/// A published address must be safe for the desktop and unique among
/// siblings. Generated IDs must skip all of these numbers, including those
/// which were explicitly reused under another parent or in another role.
fn stable_ids(state: &RuntimeState) -> std::collections::HashSet<u64> {
    use std::collections::HashSet;
    fn siblings<K: Into<u64>>(used: &mut HashSet<u64>, keys: impl Iterator<Item = K>) {
        let mut seen = HashSet::new();
        for id in keys.map(Into::into) {
            assert!((1..=JS_MAX).contains(&id), "unsafe document ID {id}");
            assert!(seen.insert(id), "duplicate sibling ID {id}");
            used.insert(id);
        }
    }
    let doc = state.read_snapshot().editor_document();
    let mut used = HashSet::new();
    siblings(&mut used, doc.projects.iter().map(|p| p.id));
    for project in &doc.projects {
        siblings(&mut used, project.scopes.iter().map(|s| s.id));
        for table in &project.scopes {
            siblings(&mut used, table.mechanics.iter().map(|r| r.id));
            siblings(&mut used, table.targets.iter().map(|r| r.row.id));
            siblings(&mut used, table.external_inputs.iter().map(|r| r.row.id));
            siblings(&mut used, table.target_expressions.iter().map(|r| r.id));
            for expression in &table.target_expressions {
                siblings(&mut used, expression.terms.iter().map(|t| t.row.id));
            }
        }
    }
    used
}

#[test]
fn import_resolves_sibling_and_nested_collisions_before_recording_history() {
    let input = r#"{"projects":[
      {"id":10,"factories":[
        {"id":11,"targets":[{"id":12},{"id":12}],"external_inputs":[{"id":13,"flow":"Heat"},{"id":13,"flow":"Electricity"}],
         "target_expressions":[{"id":14,"terms":[{"id":15},{"id":15,"flow":"Heat"}]}],
         "mechanics":[{"id":16},{"id":16}]},
        {"id":11,"name":"second"},{"name":"no id"}],
       "universes":[
        {"id":17,"targets":[{"id":12},{"id":18}],
         "external_inputs":[{"id":13,"flow":{"location":{"kind":"space"},"flow":"Electricity"},"penalty":1}],
         "target_expressions":[{"id":14,"terms":[{"id":15},{"id":15,"flow":{"location":{"kind":"space"},"flow":"Heat"}}]}],
         "mechanics":[{"id":16},{"id":16}]},
        {"id":17}]},
      {"id":19,"factories":[{"id":20}]}]}"#;
    let mut runtime = RuntimeState::new(sample()).unwrap();
    runtime
        .import_file(ProjectImport::parse(input).unwrap(), None, None)
        .unwrap();
    stable_ids(&runtime);
    let snapshot = runtime.read_snapshot();
    let mut projects = snapshot.project_rows().skip(1);
    let p = projects.next().unwrap();
    assert_eq!(p.id().0, 10);
    let mut factories = p.factories();
    let (factory_id, factory) = factories.next().unwrap();
    assert_eq!(factory_id.0, 11);
    assert_eq!(p.scopes().len(), 5);
    assert_eq!(factories.next().unwrap().1.name(), "second");
    let (universe_id, universe) = p.factories().nth(3).unwrap();
    assert_eq!(universe_id.0, 17);
    for scope in [factory, universe] {
        assert_eq!(scope.target_id(0).unwrap().0, 12);
        assert_eq!(scope.external_input_id(0).unwrap().0, 13);
        assert_eq!(scope.expression_id(0).unwrap().0, 14);
        assert_eq!(scope.term_id(0, 0).unwrap().0, 15);
        assert_eq!(scope.row_id(0).unwrap().0, 16);
        assert_ne!(scope.term_id(0, 1).unwrap().0, 15);
        assert_ne!(scope.row_id(1).unwrap().0, 16);
    }
    assert_ne!(factory.target_id(1).unwrap().0, 12);
    assert_ne!(factory.external_input_id(1).unwrap().0, 13);
    assert_eq!(universe.target_id(1).unwrap().0, 18);
    let next = projects.next().unwrap();
    assert_eq!(next.id().0, 19);
    let (extra, _) = next.factories().next().unwrap();
    assert_eq!(extra.0, 20);
    let repaired = snapshot.export_document();
    runtime.undo().unwrap();
    assert_eq!(runtime.read_snapshot().export_document(), sample());
    runtime.redo().unwrap();
    assert_eq!(runtime.read_snapshot().export_document(), repaired);
    let mut fresh = RuntimeState::default();
    fresh
        .import_file(
            ProjectImport::parse(&serde_json::to_string(&repaired).unwrap()).unwrap(),
            None,
            None,
        )
        .unwrap();
    assert_eq!(fresh.read_snapshot().export_document(), repaired);
}

#[test]
fn high_ids_cannot_exhaust_the_allocator_or_alias_javascript_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("range.metatorio");
    let input = serde_json::json!({"projects":[
        {"id":JS_MAX,"factories":[
            {"id":JS_MAX-1},{"id":JS_MAX+1},{"id":JS_MAX+2},{"id":u64::MAX},
            {"id":8,"target_expressions":[{"id":9,"terms":[{"id":u64::MAX}]}]}
        ]},
        {"id":10,"universes":[{"id":u64::MAX}]}
    ]});
    fs::write(&path, input.to_string()).unwrap();
    let mut state = RuntimeState::new(sample()).unwrap();
    let issued = state.allocate_id::<u64>();
    state
        .import_projects(
            metatorio_factorio_project::ProjectImport::read(&path)
                .unwrap()
                .into_document()
                .unwrap(),
        )
        .unwrap();
    let mut ids = stable_ids(&state);
    {
        let mut imported = state.project_rows().skip(1);
        let project = imported.next().unwrap();
        assert_eq!(project.id().0, JS_MAX);
        let factories: Vec<_> = project.factories().map(|(id, _)| id.0).collect();
        assert_eq!(factories[0], JS_MAX - 1);
        assert_eq!(factories[4], 8);
        assert_eq!(imported.next().unwrap().id().0, 10);
    }
    assert!(ids.insert(issued));
    for _ in 0..12 {
        let id = state.allocate_id::<u64>();
        assert!(id <= JS_MAX && ids.insert(id));
    }
}

#[test]
fn automatic_terms_and_subsequent_edits_share_the_same_safe_id_space() {
    use metatorio_factorio_model::{FactoryId, TargetExpressionId};
    use metatorio_factorio_project::{AppMessage, ProjectImport, TargetExpressionAction};
    let mut state = RuntimeState::default();
    let input = serde_json::json!({"projects":[{"id":1,"factories":[
        {"id":2,"target_expressions":[{"id":JS_MAX}]}
    ]}]});
    state
        .import_projects(
            ProjectImport::parse(&input.to_string())
                .unwrap()
                .into_document()
                .unwrap(),
        )
        .unwrap();
    let add_term = |flow: metatorio_core::DualVar| {
        AppMessage::edit(
            ProjectId(1),
            FactoryId(2),
            ScopeAction::TargetExpression(TargetExpressionAction::AddTerm {
                expression: TargetExpressionId(JS_MAX),
                id: None,
                resource: flow.into(),
                coefficient: 1.0,
            }),
        )
    };
    let first_term = |state: &RuntimeState| {
        state
            .read_scope(ProjectId(1), FactoryId(2))
            .unwrap()
            .term_id(0, 0)
            .unwrap()
    };
    let mut control = state.clone();
    let action = || add_term(metatorio_core::DualVar::electricity());
    // Rejected edits must not consume an ID, even at the safe integer limit.
    assert!(
        state
            .dispatch(add_term(metatorio_core::DualVar::default()))
            .is_err()
    );
    let created = state.dispatch(action()).unwrap().created;
    assert_eq!(
        created.target_terms,
        control.dispatch(action()).unwrap().created.target_terms
    );
    let first = first_term(&state);
    assert_eq!(created.target_terms, [first]);
    let ids = stable_ids(&state);
    assert!(!ids.contains(&state.allocate_id::<u64>()));
    state.undo().unwrap();
    state.dispatch(action()).unwrap();
    assert_ne!(first, first_term(&state));
    stable_ids(&state);
}

#[test]
fn allocations_skip_reserved_ids_even_when_the_cursor_reaches_the_sparse_range() {
    let pivot = 1u64 << 52;
    let input = serde_json::json!({"projects":[
        {"id":pivot-1,"factories":[
            {"id":pivot},{"id":pivot+1},{"id":pivot+3},{},{"id":pivot+3}
        ],"universes":[{"id":pivot+4}]},
        {"id":pivot+5}
    ]});
    let mut state = RuntimeState::default();
    state
        .import_projects(
            ProjectImport::parse(&input.to_string())
                .unwrap()
                .into_document()
                .unwrap(),
        )
        .unwrap();
    let mut ids = stable_ids(&state);
    {
        let mut projects = state.project_rows();
        let project = projects.next().unwrap();
        let (factory, _) = project.factories().nth(2).unwrap();
        let (universe, _) = project.factories().last().unwrap();
        assert_eq!(factory.0, pivot + 3);
        assert_eq!(universe.0, pivot + 4);
        assert_eq!(projects.next().unwrap().id().0, pivot + 5);
    }
    let issued = state.allocate_id::<u64>();
    assert!(ids.insert(issued));
    state.undo().unwrap();
    let pending = state.allocate_id::<u64>();
    assert!(ids.insert(pending));
    state.redo().unwrap();
    assert!(ids.insert(state.allocate_id::<u64>()));
}

#[test]
fn explicit_edit_ids_cannot_steal_later_ids_or_bypass_the_allocator() {
    use metatorio_factorio_model::{
        ExternalInputId, FactoryId, RuntimeError, TargetExpressionId, TargetId, TargetTermId,
    };
    use metatorio_factorio_project::{
        AppMessage, ExpressionTerm, ExternalInputAction, TargetAction, TargetExpressionAction,
    };
    let mut state = RuntimeState::new(
        serde_json::from_str(r#"{"projects":[{"id":1,"factories":[{"id":2}]}]}"#).unwrap(),
    )
    .unwrap();
    let edit = |action| AppMessage::edit(ProjectId(1), FactoryId(2), action);
    let term = |(i, id)| ExpressionTerm {
        id: Some(TargetTermId(id)),
        resource: metatorio_core::DualVar::custom(format!("initial-{i}")).into(),
        coefficient: 1.0,
    };
    let add = edit(ScopeAction::TargetExpression(TargetExpressionAction::Add {
        id: Some(TargetExpressionId(3)),
        constant: 1.,
        terms: [0, 4, 4, u64::MAX, JS_MAX]
            .into_iter()
            .enumerate()
            .map(term)
            .collect(),
    }));
    let created = state.dispatch(add).unwrap().created;
    assert_eq!(created.target_expressions, [TargetExpressionId(3)]);
    assert_eq!(created.target_terms[1].0, 4);
    assert_eq!(created.target_terms[4].0, JS_MAX);
    let mut ids = stable_ids(&state);
    let add_term = |id| {
        edit(ScopeAction::TargetExpression(
            TargetExpressionAction::AddTerm {
                expression: TargetExpressionId(3),
                id: Some(TargetTermId(id)),
                resource: metatorio_core::DualVar::custom(format!("new-{id}")).into(),
                coefficient: 1.,
            },
        ))
    };
    assert!(matches!(
        state.dispatch(add_term(4)),
        Err(RuntimeError::DuplicateId(_))
    ));
    // The factory already owns number 2. Its expression can still use it.
    assert_eq!(
        state.dispatch(add_term(2)).unwrap().created.target_terms,
        [TargetTermId(2)]
    );
    for id in [0, u64::MAX] {
        let created = state.dispatch(add_term(id)).unwrap().created;
        assert!(ids.insert(created.target_terms[0].0));
    }
    let target = edit(ScopeAction::Target(TargetAction::Add {
        id: Some(TargetId(25)),
        resource: metatorio_core::DualVar::electricity().into(),
        amount: 0.0,
    }));
    assert_eq!(
        state.dispatch(target.clone()).unwrap().created.targets,
        [TargetId(25)]
    );
    let before = state.checkpoint();
    assert!(matches!(
        state.dispatch(target),
        Err(RuntimeError::DuplicateId(_))
    ));
    assert_eq!(state.checkpoint(), before);
    let input = edit(ScopeAction::ExternalInput(ExternalInputAction::Add {
        id: Some(ExternalInputId(u64::MAX)),
        resource: metatorio_core::DualVar::electricity().into(),
        penalty: 1.0,
    }));
    state.dispatch(input).unwrap();
    let ids = stable_ids(&state);
    assert!(!ids.contains(&state.allocate_id::<u64>()));
}

#[test]
fn trusted_in_memory_documents_keep_internal_ids_outside_the_file_contract() {
    let doc = AppDocument::from_projects(
        serde_json::from_value(serde_json::json!([
            {"id":1,"scopes":[{"id":2,"mechanics":[{"id":u64::MAX}]}]}
        ]))
        .unwrap(),
    );
    let mut state = RuntimeState::new(doc.clone()).unwrap();
    let factory = state
        .read_scope(ProjectId(1), metatorio_factorio_model::FactoryId(2))
        .unwrap();
    assert_eq!(
        factory.row_id(0),
        Some(metatorio_factorio_model::MechanicId(u64::MAX))
    );
    assert_eq!(state.read_snapshot().export_document(), doc);
    assert_eq!(state.allocate_id::<u64>(), 3);
}
