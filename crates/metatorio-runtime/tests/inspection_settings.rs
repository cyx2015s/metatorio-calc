//! An external inspector registers one field without editing any runtime list.
use metatorio_core::mechanic::MechanicKind;
use metatorio_factorio_model::{FactoryId, MechanicId, ProductionEntry, ProjectId};
use metatorio_factorio_project::{
    AppDocument, AppMessage, DocumentUpdate, FactoryDocument, MechanicListAction, ProjectDocument,
    RuntimeCommand, RuntimeState, ScopeAction, settings,
};
use metatorio_factorio_project::{
    message::InspectionAction as Action,
    settings::{Definition, InspectionRegistry, Setting, SettingField, SettingImpact},
};
use metatorio_runtime::*;
use serde_json::json;

const KEY: &str = "example.top@1";
const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: FactoryId = FactoryId(3);
const BIG: u64 = 9_007_199_254_740_993;

struct Top;
impl SettingField for Top {
    type Value = u64;
    const DEFINITION: Definition<u64> =
        Definition::new(KEY, "展示记录数", SettingImpact::Display, || 5).validate(|n| *n > 0);
}
#[test]
fn installing_controls_invalidates_an_unpublished_edit_base_even_without_a_wire_change() {
    let mut state = RuntimeState::new(doc()).unwrap();
    let before = state.read_snapshot();
    let checkpoint = state.checkpoint();
    state.attach_inspectors(&registered()).unwrap();
    let now = state.read_snapshot();
    assert_eq!(before.revision(), now.revision());
    assert_eq!(before.export_document(), now.export_document());
    assert!(!before.is_current(&state));
    assert_ne!(checkpoint, state.checkpoint());
    assert!(
        state
            .edit_components(&before, "stale", |_| panic!("old authority"))
            .is_err()
    );
    let installed = state.checkpoint();
    state.attach_inspectors(&registered()).unwrap();
    assert_eq!(state.checkpoint(), installed);
    assert!(now.is_current(&state));
}

fn registered() -> InspectionRegistry {
    let mut r = InspectionRegistry::default();
    r.register::<Top>().unwrap();
    assert!(r.register::<Top>().is_err());
    r
}
fn doc() -> AppDocument {
    AppDocument::from_projects(vec![ProjectDocument {
        id: P,
        scopes: [F, U]
            .map(|id| FactoryDocument {
                id,
                ..Default::default()
            })
            .into(),
        ..Default::default()
    }])
}
fn message(target: Option<FactoryId>, action: Action) -> AppMessage {
    AppMessage::Inspection {
        project: P,
        target,
        field: KEY.into(),
        action,
    }
}
fn set(target: Option<FactoryId>, n: u64) -> AppMessage {
    message(
        target,
        Action::Set {
            json: n.to_string(),
        },
    )
}
fn values(r: &Runtime) -> [u64; 3] {
    [None, Some(F), Some(U)].map(|scope| *r.state().setting::<Top>(P, scope).unwrap())
}

#[test]
fn inspection_defaults_bind_to_real_projects_and_survive_history_and_file_transfers() {
    let mut r = Runtime::with_document_and_inspectors(doc(), registered()).unwrap();
    r.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    r.set_active_context(Some("game".into()));
    let a = r.factory_snapshot(P, FactoryId(2)).unwrap();
    let u = r.factory_snapshot(P, FactoryId(3)).unwrap();
    assert_eq!(values(&r), [5, 5, 5]);
    let base = r.state().read_snapshot();
    r.dispatch(set(None, 12)).unwrap();
    assert_eq!(values(&r), [12; 3]);
    let receipt = r.dispatch(message(Some(F), Action::Localize)).unwrap();
    assert!(receipt.changed);
    assert!(
        !receipt
            .commands
            .iter()
            .any(|c| matches!(c, RuntimeCommand::Recompute { .. }))
    );
    let captured = r.edit_guard(P).unwrap();
    r.dispatch(set(None, BIG)).unwrap();
    assert_eq!(values(&r), [BIG, 12, BIG]);
    assert!(
        r.dispatch_checked(&captured, message(Some(F), Action::Reset))
            .is_err()
    );
    assert_eq!(base.export_document(), doc());
    assert_eq!(base.project(P).unwrap().setting::<Top>().unwrap(), &5);
    assert!(
        !r.state()
            .read_snapshot()
            .export_document()
            .origin
            .is_legacy()
    );
    assert!(a.current(&r));
    assert!(u.current(&r));
    for s in [F, U] {
        let scope = r.state().read_scope(P, s).unwrap();
        assert_eq!(scope.solve_version(), 0);
        assert_eq!(scope.planning_version(), 0);
        assert_eq!(
            scope.inspection_settings().get::<Top>(),
            (s == F).then_some(&12)
        );
        let snap = r.settings_snapshot(P, Some(s)).unwrap();
        assert_eq!(
            snap.selected.extensions.value::<Top>(),
            Some(if s == F { &12 } else { &BIG })
        );
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("extension.metatorio");
    r.save_document_file(P, &path).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    let wire: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        wire["schema_version"],
        json!({"game":"factorio","requires":["extension-records","ordered-scopes","unified-factories"]})
    );
    assert_eq!(
        wire["projects"][0]["inspection_settings"][KEY],
        BIG.to_string()
    );
    let saved = r.state().read_snapshot();
    let mut offline = Runtime::new();
    offline.load_document_file(&path).unwrap();
    assert_eq!(
        offline.state().read_snapshot().export_document(),
        saved.export_document()
    );
    let unbound = offline
        .state()
        .read_project(P)
        .unwrap()
        .inspection_settings();
    assert_eq!(unbound.raw(KEY), Some("9007199254740993"));
    assert_eq!(unbound.get::<Top>(), None);
    let before = offline.state().checkpoint();
    assert!(offline.dispatch(set(None, 4)).is_err());
    assert_eq!(before, offline.state().checkpoint());
    offline.save_document_file(P, &path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
    let mut again =
        Runtime::with_document_and_inspectors(AppDocument::default(), registered()).unwrap();
    again.load_document_file(&path).unwrap();
    assert_eq!(values(&again), [BIG, 12, BIG]);
    let copy = again.state().clone();
    let p = copy.project_entity(P).unwrap();
    assert!(
        matches!(copy.world().get::<Setting<Top>>(copy.scope_entity(P,U).unwrap()),Some(Setting::Inherit(e)) if *e==p)
    );
    assert!(!again.state().world().contains(p));
    again.dispatch(message(Some(F), Action::Reset)).unwrap();
    again.dispatch(message(None, Action::Reset)).unwrap();
    assert_eq!(values(&again), [5; 3]);
    assert_eq!(again.state().read_snapshot().export_document(), doc());
    again.undo().unwrap();
    assert_eq!(values(&again), [BIG; 3]);
    again.undo().unwrap();
    assert_eq!(values(&again), [BIG, 12, BIG]);
    assert_eq!(
        again.state().export_project(P).unwrap(),
        saved.export_project(P).unwrap()
    );
    again.redo().unwrap();
    assert_eq!(values(&again), [BIG; 3]);
}

#[test]
fn malformed_or_uninstalled_options_never_partially_publish() {
    let mut r = Runtime::with_document_and_inspectors(doc(), registered()).unwrap();
    let old = r.state().checkpoint();
    let entity = r.state().scope_entity(P, F);
    let mut later = doc();
    later.projects.push(later.projects[0].clone());
    later.projects[1]
        .factories_mut()
        .last()
        .unwrap()
        .inspection_settings = serde_json::from_value(json!({KEY:"0"})).unwrap();
    assert!(r.import_projects(later.clone()).is_err());
    for raw in ["0", "-1", "null", "[]", "1.5", r#"{"x":1,"x":2}"#] {
        assert!(
            r.dispatch(message(Some(U), Action::Set { json: raw.into() }))
                .is_err()
        );
    }
    assert_eq!(r.state().checkpoint(), old);
    assert_eq!(r.state().scope_entity(P, F), entity);
    assert_eq!(r.state().read_snapshot().export_document(), doc());
    for x in [
        r#"{"example.top@1":"1","example.top@1":"2"}"#,
        r#"{"example.top@1":"[1,]"}"#,
        r#"{"field":"1"}"#,
        r#"{"example.top@1":42}"#,
    ] {
        assert!(
            serde_json::from_str::<settings::InspectionSettings>(x).is_err(),
            "{x}"
        );
    }
    let mut raw = serde_json::to_value(later).unwrap();
    raw["schema_version"]["requires"] = json!(["ordered-scopes", "unified-factories"]);
    assert!(r.import_document_value(raw).is_err());
    assert_eq!(r.state().checkpoint(), old);
}

#[test]
fn an_inspector_cannot_install_a_hidden_constraint_or_round_an_integer() {
    struct Limit;
    impl SettingField for Limit {
        type Value = u64;
        const DEFINITION: Definition<u64> =
            Definition::new("fake.constraint@1", "预算", SettingImpact::Solve, || 1);
    }
    let mut fields = registered();
    assert!(fields.register::<Limit>().is_err());
    struct Float;
    impl SettingField for Float {
        type Value = f64;
        const DEFINITION: Definition<f64> =
            Definition::new("example.float@1", "比率", SettingImpact::Display, || 1.);
    }
    fields.register::<Float>().unwrap();
    let mut d = doc();
    d.projects[0].inspection_settings =
        serde_json::from_value(json!({"example.float@1": BIG.to_string()})).unwrap();
    assert!(Runtime::with_document_and_inspectors(d, fields).is_err());
}

#[test]
fn binding_a_prepared_runtime_invalidates_old_guards_and_normalized_row_bases() {
    let mut initial = doc();
    initial.projects[0].inspection_settings = serde_json::from_value(json!({KEY:" 19 "})).unwrap();
    initial.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .mechanics
        .push(ProductionEntry {
            id: MechanicId(4),
            mechanic: MechanicKind::Generator.default_activity().unwrap().into(),
            ..Default::default()
        });
    let mut r = Runtime::from_document(initial).unwrap();
    let toggle = |enabled| {
        AppMessage::edit(
            P,
            FactoryId(2),
            ScopeAction::MechanicList(MechanicListAction::SetEnabled {
                mechanic: MechanicId(4),
                enabled,
            }),
        )
    };
    let pinned = r.state().read_snapshot();
    let first = r.state().revision();
    r.dispatch(toggle(false)).unwrap();
    let guard = r.edit_guard(P).unwrap();
    let before = r.state().revision();
    r.attach_inspectors(&registered()).unwrap();
    assert!(r.check_edit(&guard, &toggle(true)).is_err());
    for base in [first, before] {
        let DocumentUpdate::Full { document, .. } = r.sync_document(Some(base)).update else {
            panic!("an old reader needs the normalized document");
        };
        assert_eq!(
            document.projects[0].inspection_settings.raw(KEY),
            Some("19")
        );
    }
    assert_eq!(
        pinned.project(P).unwrap().inspection_settings().raw(KEY),
        Some(" 19 ")
    );
    let current = r.edit_guard(P).unwrap();
    r.attach_inspectors(&registered()).unwrap();
    assert_eq!(r.edit_guard(P).unwrap(), current);
    r.undo().unwrap();
    assert!(matches!(
        r.sync_document(Some(current.revision)).update,
        DocumentUpdate::Row { project:P, scope:F, entry, .. }
            if entry.id == MechanicId(4) && entry.enabled && entry.mechanic.input == Some(None)
    ));
    assert_eq!(r.state().setting::<Top>(P, Some(U)).unwrap(), &19);
    r.redo().unwrap();
    let DocumentUpdate::Full { document, .. } = r.sync_document(None).update else {
        panic!("initial sync requires a full document");
    };
    assert_eq!(document, r.state().read_snapshot().editor_document());
    assert_eq!(
        document.projects[0].inspection_settings.raw(KEY),
        Some("19")
    );
}

#[test]
fn a_prepared_workspace_cannot_install_a_foreign_inspector_on_an_empty_host() {
    let mut host = Runtime::from_document(doc()).unwrap();
    let view = host.state().read_snapshot();
    let incoming = RuntimeState::with_document_and_inspectors(doc(), registered()).unwrap();
    assert!(host.replace_workspace(incoming.clone()).is_err());
    assert!(view.is_current(host.state()));
    assert!(
        host.state()
            .read_snapshot()
            .inspection_controls()
            .is_empty()
    );
    assert!(host.dispatch(set(Some(F), 17)).is_err());
    assert!(view.is_current(host.state()));

    host.attach_inspectors(&registered()).unwrap();
    host.replace_workspace(incoming).unwrap();
    host.dispatch(set(Some(F), 17)).unwrap();
    assert_eq!(values(&host), [5, 17, 5]);
}

#[test]
fn embedded_history_rebinds_opaque_values_once_and_rejects_invalid_redo() {
    let mut original = doc();
    original.projects[0].inspection_settings = serde_json::from_value(json!({KEY: "19"})).unwrap();
    original.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .overrides = serde_json::from_value(json!([
        {"field":"quality_limit", "value":null}
    ]))
    .unwrap();
    // The same project needs both scoped settings and opaque extensions.
    let imported = metatorio_factorio_project::ProjectImport::parse(
        &serde_json::to_string(&original).unwrap(),
    )
    .unwrap()
    .into_document()
    .unwrap();
    let mut state = RuntimeState::new(imported).unwrap();
    let owner = state.project_entity(P).unwrap();
    let child = state.scope_entity(P, F).unwrap();
    let mut invalid = doc();
    invalid.projects[0]
        .factories_mut()
        .last()
        .unwrap()
        .inspection_settings = serde_json::from_value(json!({KEY:"0"})).unwrap();
    state.import_projects(invalid).unwrap();
    state.undo().unwrap();
    let before = state.checkpoint();
    assert!(state.attach_inspectors(&registered()).is_err());
    assert_eq!(before, state.checkpoint());
    assert!(state.world().get::<Setting<Top>>(child).is_none());

    // A failed mount must leave the live registry, history, and pending edits intact.
    let mut host = Runtime::with_document_and_inspectors(doc(), registered()).unwrap();
    host.dispatch(set(Some(F), 17)).unwrap();
    let held = host.state().read_snapshot();
    let history = host.state().history_status();
    let stamp = host.edit_guard(P).unwrap();
    assert!(host.replace_workspace(state).is_err());
    assert!(held.is_current(host.state()));
    assert_eq!(history, host.state().history_status());
    assert_eq!(host.edit_guard(P).unwrap(), stamp);
    assert_eq!(values(&host), [5, 17, 5]);
    host.undo().unwrap();
    assert_eq!(values(&host), [5, 5, 5]);
    let mut state = RuntimeState::new(original).unwrap();
    let live = state.project_entity(P).unwrap();
    assert_ne!(owner, live);
    let held = state.read_snapshot();
    state.import_projects(doc()).unwrap();
    state.undo().unwrap();
    state.attach_inspectors(&registered()).unwrap();
    assert_eq!(state.project_entity(P), Some(live));
    assert_eq!(state.setting::<Top>(P, Some(F)).unwrap(), &19);
    let prior = held.project(P).unwrap().inspection_settings();
    assert_eq!(prior.raw(KEY), Some("19"));
    assert_eq!(prior.get::<Top>(), None);
    let rebound = state.read_project(P).unwrap().inspection_settings();
    assert_eq!(rebound.get::<Top>(), Some(&19));
    assert!(
        state
            .attach_inspectors(&InspectionRegistry::default())
            .is_err()
    );
    state.attach_inspectors(&registered()).unwrap();
    state.redo().unwrap();
    state.undo().unwrap();
    assert_eq!(state.setting::<Top>(P, Some(F)).unwrap(), &19);
    let sync = state.sync_document(None);
    let DocumentUpdate::Full { document, .. } = &sync.update else {
        panic!("initial sync requires a full document");
    };
    assert_eq!(document, &state.read_snapshot().editor_document());
    assert_eq!(
        document.projects[0].inspection_settings.raw(KEY),
        Some("19")
    );
    let control = sync.inspection_catalog.first().unwrap();
    assert_eq!(control.field, KEY);
    assert_eq!(control.default_json, "5");
}

#[test]
fn equal_typed_values_can_have_distinct_inspection_payloads() {
    // A provider may compare only its stable identity, ignoring display text.
    #[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
    struct Label(u32, String);
    impl PartialEq for Label {
        fn eq(&self, other: &Self) -> bool {
            self.0 == other.0
        }
    }
    struct Display;
    impl SettingField for Display {
        type Value = Label;
        const DEFINITION: Definition<Label> =
            Definition::new(KEY, "Display", SettingImpact::Display, || {
                Label(1, "a".into())
            });
    }
    let mut registry = InspectionRegistry::default();
    registry.register::<Display>().unwrap();
    let mut r = Runtime::with_document_and_inspectors(doc(), registry).unwrap();
    r.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    r.set_active_context(Some("game".into()));
    let before = r.factory_snapshot(P, F).unwrap();
    r.dispatch(message(Some(U), Action::Localize)).unwrap();
    let put = |target| {
        message(
            target,
            Action::Set {
                json: r#"[1,"b"]"#.into(),
            },
        )
    };
    assert!(r.dispatch(put(None)).unwrap().changed);
    assert!(before.current(&r));
    assert!(!before.inspections_current(&r));
    let label = |scope| {
        r.state()
            .setting::<Display>(P, Some(scope))
            .unwrap()
            .1
            .as_str()
    };
    assert_eq!([label(F), label(U)], ["b", "a"]);
    assert!(r.dispatch(put(Some(U))).unwrap().changed);
    let saved = r.document_for_save(P).unwrap();
    assert_eq!(saved, r.state().read_snapshot().export_document());
    r.undo().unwrap();
    assert_eq!(r.state().setting::<Display>(P, Some(U)).unwrap().1, "a");
    r.redo().unwrap();
    assert_eq!(r.document_for_save(P).unwrap(), saved);
    assert_eq!(r.state().setting::<Display>(P, Some(U)).unwrap().1, "b");
}

#[test]
fn reports_observe_only_their_effective_inspection_fields() {
    let mut r = Runtime::with_document_and_inspectors(doc(), registered()).unwrap();
    r.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    r.set_active_context(Some("game".into()));
    let f = r.factory_snapshot(P, F).unwrap();
    let u = r.factory_snapshot(P, U).unwrap();
    r.dispatch(message(Some(F), Action::Localize)).unwrap();
    assert!(f.inspections_current(&r));
    r.dispatch(set(None, BIG)).unwrap();
    assert!(f.inspections_current(&r));
    assert!(!u.inspections_current(&r));
    assert!(f.current(&r) && u.current(&r));
    assert_eq!(u.inspection_settings().value::<Top>(), Some(&5));
    r.dispatch(message(Some(F), Action::Reset)).unwrap();
    assert!(!f.inspections_current(&r));
    assert!(f.current(&r));
}

#[test]
fn editing_one_inspector_never_clones_another_plugins_column() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    static COPIES: AtomicUsize = AtomicUsize::new(0);
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Notes(Vec<u64>);
    impl Clone for Notes {
        fn clone(&self) -> Self {
            COPIES.fetch_add(1, Relaxed);
            Self(self.0.clone())
        }
    }
    impl SettingField for Notes {
        type Value = Self;
        const DEFINITION: Definition<Self> =
            Definition::new("extra.notes@1", "Notes", SettingImpact::Display, || {
                Notes(vec![0])
            });
    }

    let mut registry = registered();
    registry.register::<Notes>().unwrap();
    let mut initial = doc();
    let layer = json!({"extra.notes@1": "[1,2,3]", "missing.notes@1": " [ 9007199254740993 ] "});
    let p = &mut initial.projects[0];
    p.inspection_settings = serde_json::from_value(layer.clone()).unwrap();
    p.factories_mut().next().unwrap().inspection_settings =
        serde_json::from_value(layer.clone()).unwrap();
    let mut r = Runtime::with_document_and_inspectors(initial, registry).unwrap();
    let pinned = r.state().read_snapshot();
    COPIES.store(0, Relaxed);
    assert!(r.dispatch(set(None, 19)).unwrap().changed);
    assert!(
        r.dispatch(message(Some(F), Action::Localize))
            .unwrap()
            .changed
    );
    assert!(!r.dispatch(set(Some(F), 19)).unwrap().changed);
    assert!(r.dispatch(set(Some(U), 23)).unwrap().changed);
    assert_eq!(values(&r), [19, 19, 23]);
    assert!(r.dispatch(message(Some(F), Action::Reset)).unwrap().changed);
    assert!(r.dispatch(message(None, Action::Reset)).unwrap().changed);
    assert_eq!(COPIES.load(Relaxed), 0);
    assert_eq!(values(&r), [5, 5, 23]);

    let old = pinned.project(P).unwrap();
    let live = r.state().read_project(P).unwrap();
    assert_eq!(live.inspection_settings(), old.inspection_settings());
    let local = live.scope(F).unwrap().inspection_settings();
    assert_eq!(serde_json::to_value(local).unwrap(), layer);
}

#[test]
fn explicit_default_and_negative_zero_survive_inheritance_and_history() {
    struct Offset;
    impl SettingField for Offset {
        type Value = f64;
        const DEFINITION: Definition<f64> =
            Definition::new(KEY, "Offset", SettingImpact::Display, || 0.);
    }
    let mut fields = InspectionRegistry::default();
    fields.register::<Offset>().unwrap();
    let mut r = Runtime::with_document_and_inspectors(doc(), fields).unwrap();
    let put = |raw: &str| message(None, Action::Set { json: raw.into() });
    assert!(r.dispatch(put("0.0")).unwrap().changed);
    let explicit = r.state().read_snapshot().export_document();
    assert_eq!(
        json!(explicit)["schema_version"],
        json!({"game":"factorio","requires":["extension-records","ordered-scopes","unified-factories"]})
    );
    assert!(!explicit.projects[0].inspection_settings.is_empty());
    assert!(
        r.dispatch(message(Some(U), Action::Localize))
            .unwrap()
            .changed
    );
    assert!(r.dispatch(put("-0.0")).unwrap().changed);
    assert!(!r.dispatch(put(" -0.00 ")).unwrap().changed);
    let negative = |r: &Runtime, s| {
        r.state()
            .setting::<Offset>(P, Some(s))
            .unwrap()
            .is_sign_negative()
    };
    assert!(negative(&r, F));
    assert!(!negative(&r, U));
    r.undo().unwrap();
    assert!(!negative(&r, F));
    r.redo().unwrap();
    assert!(negative(&r, F));
    r.dispatch(message(Some(U), Action::Reset)).unwrap();
    assert!(negative(&r, U));
    r.dispatch(message(None, Action::Reset)).unwrap();
    assert_eq!(r.state().read_snapshot().export_document(), doc());
    assert!(!negative(&r, U));
}

#[test]
fn numerical_snapshots_do_not_encode_inspectors_until_wire_access() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    static ENCODED: AtomicUsize = AtomicUsize::new(0);
    static CLONED: AtomicUsize = AtomicUsize::new(0);
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct Counter(u64);
    impl Clone for Counter {
        fn clone(&self) -> Self {
            CLONED.fetch_add(1, Relaxed);
            Self(self.0)
        }
    }
    impl serde::Serialize for Counter {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            ENCODED.fetch_add(1, Relaxed);
            serializer.serialize_u64(self.0)
        }
    }
    impl SettingField for Counter {
        type Value = Counter;
        const DEFINITION: Definition<Counter> =
            Definition::new(KEY, "Display", SettingImpact::Display, || Counter(1));
    }

    struct Other;
    impl SettingField for Other {
        type Value = Counter;
        const DEFINITION: Definition<Counter> =
            Definition::new("example.other@1", "Other", SettingImpact::Display, || {
                Counter(2)
            });
    }

    let mut registry = InspectionRegistry::default();
    registry.register::<Counter>().unwrap();
    registry.register::<Other>().unwrap();
    let mut initial = doc();
    let absent = " [ 9007199254740993 ] ";
    let data = json!({KEY: BIG.to_string(), "unavailable.list@1":absent});
    initial.projects[0]
        .factories_mut()
        .next()
        .unwrap()
        .inspection_settings = serde_json::from_value(data.clone()).unwrap();
    let mut r = Runtime::with_document_and_inspectors(initial, registry).unwrap();
    r.install_context(
        "game".into(),
        metatorio_data::store::PrototypeStore::load(&json!({})).unwrap(),
    )
    .unwrap();
    r.set_active_context(Some("game".into()));
    r.dispatch(set(None, 19)).unwrap();

    ENCODED.store(0, Relaxed);
    CLONED.store(0, Relaxed);
    // The panel's ceiling read must not materialize either inspector or the
    // unavailable plugin's raw data. Defaults and local values stay separate.
    for target in [None, Some(F), Some(U)] {
        let _ = r.effective_quality_limit(P, target).unwrap();
        assert_eq!(r.state().setting::<Other>(P, target).unwrap(), &Counter(2));
    }
    let f = r.factory_snapshot(P, FactoryId(2)).unwrap();
    let u = r.factory_snapshot(P, FactoryId(3)).unwrap();
    assert!(f.current(&r) && u.current(&r));
    let local = &r.state().read_scope(P, F).unwrap().inspection_settings();
    assert_eq!(local.get::<Counter>(), Some(&Counter(BIG)));
    assert_eq!(local.raw("unavailable.list@1"), Some(absent));
    assert_eq!(
        f.selected.extensions.value::<Counter>(),
        Some(&Counter(BIG))
    );
    assert_eq!(u.selected.extensions.value::<Counter>(), Some(&Counter(19)));
    // Twenty 512-row preview windows over the same scope. Materializing
    // either numerical route or a full analysis must not copy a payload.
    for _ in 0..20 {
        let page = r.settings_task(P, Some(F)).unwrap().resolve().unwrap();
        assert_eq!(
            page.selected.extensions.value::<Counter>(),
            Some(&Counter(BIG))
        );
    }
    let job = r.factory_task(P, FactoryId(2)).unwrap().resolve().unwrap();
    let located = r.factory_task(P, FactoryId(3)).unwrap().resolve().unwrap();
    assert_eq!(
        located.selected.extensions.value::<Counter>(),
        Some(&Counter(19))
    );
    let analysis = r.factory_task(P, U).unwrap().resolve().unwrap();
    assert_eq!(CLONED.load(Relaxed), 0);
    assert_eq!(
        job.selected.extensions.value::<Counter>(),
        Some(&Counter(BIG))
    );
    assert_eq!(
        analysis.inspection_settings().value::<Counter>(),
        Some(&Counter(19))
    );
    assert_eq!(ENCODED.load(Relaxed), 0);

    assert_eq!(serde_json::to_value(local).unwrap(), data);
    assert_eq!(local.raw(KEY), Some("9007199254740993"));
    assert_eq!(serde_json::to_value(local).unwrap(), data);
    assert_eq!(ENCODED.load(Relaxed), 1);

    // An in-memory export can cross hosts without going through a JSON file.
    // The receiver must not trust the sender's concrete setting type.
    let opaque = RuntimeState::new(r.state().read_snapshot().export_document()).unwrap();
    let layer = opaque.read_scope(P, F).unwrap().inspection_settings();
    assert_eq!(layer.get::<Counter>(), None);
    assert_eq!(serde_json::to_value(&layer).unwrap(), data);
    let rebound = Runtime::with_document_and_inspectors(
        opaque.read_snapshot().export_document(),
        registered(),
    )
    .unwrap();
    let layer = rebound
        .state()
        .read_scope(P, F)
        .unwrap()
        .inspection_settings();
    assert_eq!(layer.get::<Top>(), Some(&BIG));
    assert_eq!(layer.get::<Counter>(), None);
    assert_eq!(serde_json::to_value(layer).unwrap(), data);

    // A replacement gets a new value. Holding a job across the edit and
    // history navigation cannot change what that worker observes.
    let frozen = job.selected.extensions.value::<Counter>().unwrap();
    r.dispatch(set(Some(F), 23)).unwrap();
    assert_eq!(
        r.state().setting::<Counter>(P, Some(F)).unwrap(),
        &Counter(23)
    );
    assert_eq!(frozen, &Counter(BIG));
    r.undo().unwrap();
    assert_eq!(r.state().setting::<Counter>(P, Some(F)).unwrap(), frozen);
    r.redo().unwrap();
    assert_eq!(
        r.state().setting::<Counter>(P, Some(F)).unwrap(),
        &Counter(23)
    );
    assert_eq!(frozen, &Counter(BIG));
    assert_eq!(CLONED.load(Relaxed), 0);
}

#[test]
fn inspector_controls_follow_the_declared_domain_not_the_default_literal() {
    use metatorio_factorio_project::settings::InspectionEditor;
    struct Flag;
    impl SettingField for Flag {
        type Value = bool;
        const DEFINITION: Definition<bool> =
            Definition::new("example.bool@1", "显示", SettingImpact::Display, || true);
    }
    struct Mode;
    impl SettingField for Mode {
        type Value = Option<bool>;
        const DEFINITION: Definition<Self::Value> = Definition::new(
            "example.mode@1",
            "列模式",
            SettingImpact::Display,
            || Some(true),
        );
    }
    let mut reg = InspectionRegistry::default();
    reg.register::<Flag>().unwrap();
    reg.register::<Mode>().unwrap();
    let controls = reg.controls();
    assert_eq!(controls[0].default_json, controls[1].default_json);
    assert_eq!(controls[0].editor, InspectionEditor::Toggle);
    assert!(matches!(&controls[1].editor,InspectionEditor::Json{presets} if presets.is_empty()));
    let mut reg = InspectionRegistry::default();
    for invalid in [
        [("", 1), ("二", 2)],
        [("一", 1), ("一", 2)],
        [("一", 1), ("二", 1)],
        [("一", 1), ("禁用", 0)],
    ] {
        assert!(reg.register_with_presets::<Top>(invalid).is_err());
        assert!(reg.controls().is_empty());
        assert!(reg.defaults().is_empty());
        assert_eq!(reg.keys().count(), 0);
    }
    reg.register_with_presets::<Top>([("一", 1), ("大整数", BIG)])
        .unwrap();
    reg.register_with_presets::<Mode>([("自动选择", None), ("全部展开", Some(true))])
        .unwrap();
    let catalog = serde_json::to_value(reg.controls()).unwrap();
    assert_eq!(
        catalog[0]["editor"]["json"]["presets"][1]["json"],
        BIG.to_string()
    );
    let presets = &catalog[1]["editor"]["json"]["presets"];
    assert_eq!(presets[0]["json"], "null");
    let mut r = Runtime::with_document_and_inspectors(doc(), reg).unwrap();
    for scope in [F, U] {
        let mode = |action| AppMessage::Inspection {
            project: P,
            target: Some(scope),
            field: "example.mode@1".into(),
            action,
        };
        let read = |r: &Runtime| *r.state().setting::<Mode>(P, Some(scope)).unwrap();
        r.dispatch(mode(Action::Set {
            json: presets[0]["json"].as_str().unwrap().into(),
        }))
        .unwrap();
        assert_eq!(read(&r), None);
        assert_eq!(
            r.state()
                .read_scope(P, scope)
                .unwrap()
                .inspection_settings()
                .raw("example.mode@1"),
            Some("null")
        );
        // A valid value not included in the presets remains editable.
        r.dispatch(mode(Action::Set {
            json: "false".into(),
        }))
        .unwrap();
        assert_eq!(read(&r), Some(false));
        r.undo().unwrap();
        assert_eq!(read(&r), None);
        r.dispatch(mode(Action::Reset)).unwrap();
        assert_eq!(read(&r), Some(true));
    }
}

#[test]
fn inspection_edits_and_rebinding_require_readable_serialized_defaults() {
    fn missing() -> f64 {
        f64::NAN
    }

    #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    enum Display {
        Off,
        Chart {
            #[serde(default = "missing")]
            threshold: f64,
        },
        // A generated output field must not make the next open fail.
        Cached {
            #[serde(default)]
            active: bool,
            #[serde(skip_deserializing)]
            derived: u32,
        },
        Summary {
            #[serde(default)]
            limit: u16,
        },
    }
    struct Mode;
    impl SettingField for Mode {
        type Value = Display;
        const DEFINITION: Definition<Display> =
            Definition::new(KEY, "展示方式", SettingImpact::Display, || Display::Off);
    }

    let mut registry = InspectionRegistry::default();
    registry.register::<Mode>().unwrap();
    let mut r = Runtime::with_document_and_inspectors(doc(), registry.clone()).unwrap();
    let set = |target, raw: &str| message(target, Action::Set { json: raw.into() });
    let before = r.state().checkpoint();
    for raw in [r#"{"Chart":{}}"#, r#"{"Cached":{}}"#] {
        for target in [None, Some(F), Some(U)] {
            assert!(r.dispatch(set(target, raw)).is_err(), "{target:?}: {raw}");
            assert_eq!(r.state().checkpoint(), before);
        }
        // The same source must be recoverable without the plugin. Failed
        // binding must not replace the opaque source or switch workspaces.
        let mut file = doc();
        file.projects[0].inspection_settings = serde_json::from_value(json!({KEY:raw})).unwrap();
        let mut offline = Runtime::from_document(file).unwrap();
        let pinned = offline.state().read_snapshot();
        assert!(offline.attach_inspectors(&registry).is_err(), "{raw}");
        assert!(pinned.is_current(offline.state()));
        assert_eq!(
            offline
                .state()
                .read_project(P)
                .unwrap()
                .inspection_settings()
                .raw(KEY),
            Some(raw)
        );
    }

    // Ordinary omitted defaults still expand and reopen.
    r.dispatch(set(Some(U), r#"{"Summary":{}}"#)).unwrap();
    let saved = serde_json::to_string(&r.document_for_save(P).unwrap()).unwrap();
    let reopened =
        Runtime::with_document_and_inspectors(serde_json::from_str(&saved).unwrap(), registry)
            .unwrap();
    assert_eq!(
        reopened.state().setting::<Mode>(P, Some(U)).unwrap(),
        &Display::Summary { limit: 0 }
    );
}
