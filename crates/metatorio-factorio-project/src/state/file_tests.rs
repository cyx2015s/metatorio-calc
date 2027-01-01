//! File decoding, identity repair, migration and live resolution.
use super::*;
use crate::{
    ProjectImport,
    migrate::{migrate_old_project, migrate_old_project_with_notices},
};
use serde_json::json;
#[test]
fn old_table_ids_and_links_are_rebased_together_before_the_first_edit() {
    use serde_json::json;
    let id = 9_007_199_254_740_993u64;
    let old = json!({
        "schema_version":{"game":"factorio","requires":["ordered-scopes","extension-records"]},
        "projects":[{"id":7,"scopes":[
            {"universe":{"id":id,"mechanics":[{"id":12,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":{"type":"boiler"}}}]}},
            {"factory":{"id":id,"mechanics":[{"id":12,"mechanic":{"type":"mining"}}]}},
            {"factory":{"id":1}}
        ],"row_annotations":[{"kind":"display","key":"test.notes@1","json":"{}",
            "owner":{"target":{"factory":id},"mechanic":12,"occurrence":0},
            "links":[{"target":{"universe":id},"mechanic":12,"occurrence":0},null]}]}]
    });
    let input: AppDocument = serde_json::from_value(old).unwrap();
    let project = &input.projects[0];
    let [first, second, other] = project.scopes.as_slice() else {
        panic!()
    };
    assert_eq!((first.id, other.id), (FactoryId(id), FactoryId(1)));
    assert_ne!(second.id, first.id);
    assert_ne!(second.id, other.id);
    assert_eq!(project.row_annotations[0].owner.target, second.id);
    assert_eq!(
        project.row_annotations[0].links[0].unwrap().target,
        first.id
    );
    let document = crate::RuntimeState::new(input)
        .unwrap()
        .read_snapshot()
        .export_document();
    let encoded = serde_json::to_value(&document).unwrap();
    let decoded = ProjectImport::parse(&encoded.to_string())
        .unwrap()
        .into_document()
        .unwrap();
    assert_eq!(decoded, document);
}

#[test]
fn migrate_old_project_keeps_first_factory_planning_preference() {
    let old = json!({
        "name": "legacy",
        "proj": {},
        "factories": [
            {
                "name": "f1",
                "mechanics": [{
                    "type": "factorio:recipe",
                    "alternative_count": 2,
                    "machine_preferences": [["assembling-machine-2", 0]],
                    "enumerate_modules": [["speed-module", 0]],
                    "instances": []
                }]
            },
            {
                "name": "f2",
                "mechanics": [{
                    "type": "factorio:recipe",
                    "alternative_count": 5,
                    "machine_preferences": [["assembling-machine-3", 0]],
                    "enumerate_modules": [["productivity-module", 0]],
                    "instances": []
                }]
            }
        ]
    });

    let migrated = migrate_old_project(&old, Some("ctx"), &["normal".into()], None).unwrap();
    let planning = &migrated["projects"][0]["planning"];
    assert_eq!(planning["alternative_count"], 2);
    assert_eq!(
        planning["machine_preferences"][0]["id"],
        "assembling-machine-2"
    );
    let app: AppDocument = serde_json::from_value(migrated).unwrap();
    assert!(!app.origin.is_legacy());
    let p = &app.projects[0];
    assert!(p.factories().next().unwrap().overrides.is_empty());
    let state = crate::RuntimeState::new(app.clone()).unwrap();
    let local = state.resolved_settings(p.id, Some(p.scopes[1].id)).unwrap();
    assert_eq!(local.planning.alternative_count, Some(5));
    assert_eq!(
        local.planning.machine_preferences[0].id,
        "assembling-machine-3"
    );
    assert_eq!(
        local.planning.enumerate_modules[0].id,
        "productivity-module"
    );
}

#[test]
fn disjoint_legacy_fields_merge_and_only_incompatible_templates_need_review() {
    let old = json!({"proj":{}, "factories":[
        {"name":"first","factory":{"major_quality":1},"mechanics":[
            {"type":"factorio:recipe","instances":[],"alternative_count":2},
            {"type":"factorio:mining","instances":[],"enumerate_modules":[["a",0]]}
        ]},
        {"name":"second","factory":{"major_quality":0},"mechanics":[
            {"type":"factorio:recipe","instances":[],"enumerate_modules":[],"alternative_count":4},
            {"type":"factorio:mining","instances":[],"alternative_count":5}
        ]}
    ]});
    let q = &["normal".into(), "rare".into()];
    let (app, notices) = migrate_old_project_with_notices(&old, None, q, None).unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].code, "legacy-planning-conflict");
    assert!(notices[0].message.contains("second"));
    assert!(notices[0].message.contains("alternative_count"));
    assert!(!notices[0].message.contains("enumerate_modules"));
    assert!(migrate_old_project(&old, None, q, None).is_err());
    let p = &app.projects[0];
    assert_eq!(p.settings.major_quality, "rare");
    assert_eq!(p.planning.enumerate_modules[0].id, "a");
    assert_eq!(p.planning.alternative_count, Some(2));
    let state = crate::RuntimeState::new(app.clone()).unwrap();
    let local = state.resolved_settings(p.id, Some(p.scopes[1].id)).unwrap();
    assert_eq!(local.settings.major_quality, "normal");
    assert_eq!(local.planning.alternative_count, Some(4));
    assert!(local.planning.enumerate_modules.is_empty());
    // Notices belong to the legacy input. Saving the converted values
    // writes a current document that must not request migration again.
    assert!(app.origin.is_legacy());
    let encoded = serde_json::to_string(&app).unwrap();
    let reopened = ProjectImport::parse(&encoded)
        .unwrap()
        .into_document()
        .unwrap();
    assert_eq!(reopened, AppDocument::from_projects(app.projects));
}

#[test]
fn a_factory_can_mix_ambient_and_explicit_coordinates() {
    use metatorio_core::{DualVar, Resource};
    for resource in [
        Resource::from(DualVar::heat()),
        Resource::new(Location::space().named("port"), DualVar::heat()),
    ] {
        let edit = AppMessage::edit(
            ProjectId(1),
            FactoryId(2),
            ScopeAction::Target(TargetAction::add(resource, 1.0)),
        );
        let wire = serde_json::to_string(&edit).unwrap();
        let decoded = serde_json::from_str::<AppMessage>(&wire).unwrap();
        assert_eq!(decoded, edit);
        crate::validate::offline(&decoded).unwrap();
    }
}

#[test]
fn scope_tags_do_not_hide_unrecognized_mechanic_fields() {
    let input = r#"{"schema_version":{"game":"factorio","requires":["ordered-scopes"]},"projects":[{"scopes":[
            {"universe":{"id":1,"mechanics":[{"mechanic":{"type":"local","mechanic":{"type":"mining"}}}]}},
            {"factory":{"id":1,"mechanics":[{"mechanic":{"type":"recipe"}}]}}
        ]}]}"#;
    ProjectImport::parse(input).unwrap();
    let mut state = RuntimeState::default();
    let mut load = |value| state.import_file(ProjectImport::from_value(value)?, None, None);
    load(serde_json::from_str(input).unwrap()).unwrap();
    for kind in ["recipe", "local", "mining"] {
        let bad = input.replace(
            &format!(r#""type":"{kind}""#),
            &format!(r#""type":"{kind}","extra":42"#),
        );
        assert!(ProjectImport::parse(&bad).is_err(), "{kind}");
        let decoded = serde_json::from_str(&bad).unwrap();
        assert!(load(decoded).is_err(), "{kind}");
    }
}
