//! A suggested production row must be a single structural edit, including
//! machine selection and any change to the implicit quality ceiling.
#[path = "support/edit_project.rs"]
mod edit_project;
use edit_project::P;
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{IdWithQuality, Location};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::preset::{NewMechanic, PrototypeRole};
use metatorio_factorio_model::FactoryId;
use metatorio_factorio_project::{
    AppDocument, AppMessage, DocumentUpdate, HistoryAction, PlanningAction, ScopeAction,
    SettingAction,
};
use metatorio_runtime::*;
use serde_json::json;

const UNIVERSE: FactoryId = FactoryId(3);
const F: FactoryId = edit_project::F;
const U: FactoryId = UNIVERSE;

fn catalog() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "planet":{"home":{}},
        "item":{"gear":{"stack_size":10}},
        "assembling-machine":{
            "first":{"crafting_categories":["crafting"],"crafting_speed":1},
            "fast":{"crafting_categories":["crafting"],"crafting_speed":2}
        },
        "recipe":{"stamp":{"enabled":true,"energy_required":1,"ingredients":[],
            "results":[{"type":"item","name":"gear","amount":1}]}}
    }))
    .unwrap()
}

fn runtime() -> Runtime {
    let mut project = edit_project::project("catalog", UNIVERSE, []);
    project.planning.machine_preferences = vec!["first".into()];
    let mut rt = Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap();
    rt.install_context("catalog".into(), catalog()).unwrap();
    rt
}

fn create(scope: FactoryId, location: Option<Location>, initial: MechanicAction) -> AppMessage {
    preset(scope, location, vec![initial])
}

fn preset(scope: FactoryId, location: Option<Location>, fields: Vec<MechanicAction>) -> AppMessage {
    let mechanic = NewMechanic {
        kind: MechanicKind::Recipe,
        fields,
    };
    let msg = AppMessage::edit(
        P,
        scope,
        metatorio_factorio_project::ScopeAction::place(mechanic, location),
    );
    serde_json::from_value(json!(msg)).unwrap()
}

fn choose() -> MechanicAction {
    MechanicAction::Select(SelectionEdit::Recipe(IdWithQuality::new("stamp", "rare")))
}

#[test]
fn inserts_a_configured_row_in_one_publication_and_one_history_step() {
    // Both table origins accept the same relative and explicit placements.
    for (scope, location) in [
        (F, None),
        (F, Some(Location::space())),
        (U, None),
        (U, Some(Location::planet("home"))),
    ] {
        let mut rt = runtime();
        let request = create(scope, location.clone(), choose());
        let guard = rt.edit_guard(P).unwrap();
        let before = rt.state().read_snapshot();
        let receipt = rt.dispatch_checked(&guard, request.clone()).unwrap();
        assert_eq!(rt.state().revision(), before.revision() + 1);
        assert_eq!(receipt.created.mechanics.len(), 1);
        let id = receipt.created.mechanics[0];
        let frame = rt.state().read_snapshot();
        let rows = frame.scope(P, scope).unwrap();
        assert_eq!(rows.len(), 1);
        let row = rows.row(0);
        assert_eq!(row.id, id);
        assert_eq!(row.location, location.as_ref());
        assert_eq!(
            row.content.recipe,
            Some(&IdWithQuality::new("stamp", "rare"))
        );
        // Preferences outrank the faster alternative, as in scalar selection.
        assert_eq!(row.content.machine, Some(&IdWithQuality::from("first")));
        assert_eq!(before.scope(P, scope).unwrap().len(), 0);
        let DocumentUpdate::Full { document } = rt.sync_document(Some(before.revision())).update
        else {
            panic!("insertion sent an in-place row update")
        };
        assert_eq!(document, frame.editor_document());
        let project = &document.projects[0];
        let table = project
            .scopes
            .iter()
            .find(|table| table.id == scope)
            .unwrap();
        let published = &table.mechanics[0];
        assert_eq!(published.id, id);
        assert_eq!(published.location, location);
        assert_eq!(
            published.mechanic.recipe,
            Some(IdWithQuality::new("stamp", "rare"))
        );
        assert_eq!(
            published.mechanic.machine,
            Some(IdWithQuality::from("first"))
        );
        assert_eq!(
            rt.dispatch_checked(&guard, request).unwrap_err().code,
            "stale-edit"
        );
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        assert_eq!(
            rt.state().read_snapshot().export_document(),
            before.export_document()
        );
        rt.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Redo,
        })
        .unwrap();
        assert_eq!(rt.state().read_snapshot().editor_document(), document);
        assert_eq!(
            rt.state().read_snapshot().export_document(),
            frame.export_document()
        );
    }
}

#[test]
fn initial_machine_preserves_effective_preference_quality_on_a_blank_row() {
    // The default is first@normal. A local preference selects fast@rare
    // on this owner only. The newly allocated row has no user-held quality.
    for (owner, location) in [(F, None), (U, Some(Location::space()))] {
        let mut rt = runtime();
        for action in [
            PlanningAction::RemoveMachinePreference {
                machine: "first".into(),
            },
            PlanningAction::AddMachinePreference {
                machine: IdWithQuality::new("fast", "rare"),
            },
        ] {
            rt.dispatch(AppMessage::Settings {
                project: P,
                target: Some(owner),
                action: SettingAction::Planning(action),
            })
            .unwrap();
        }
        rt.dispatch(create(
            owner,
            location,
            MechanicAction::Select(SelectionEdit::Recipe("stamp".into())),
        ))
        .unwrap();
        let scope = rt.state().read_scope(P, owner).unwrap();
        assert_eq!(
            scope.row(0).content.machine,
            Some(&IdWithQuality::new("fast", "rare"))
        );
    }
}

#[test]
fn a_blank_slot_uses_the_installed_quality_chain_even_with_a_stale_preference() {
    for (target, location) in [(F, None), (U, Some(Location::space()))] {
        let mut rt = runtime();
        // Retain the ID from the project preference, but neither its old
        // grade nor the blank row's placeholder exists in this catalog.
        let store = PrototypeStore::load(&json!({
            "quality":{"rare":{"level":2}},
            "assembling-machine":{
                "first":{"crafting_categories":["crafting"],"crafting_speed":1},
                "fast":{"crafting_categories":["crafting"],"crafting_speed":2}
            },
            "recipe":{"stamp":{"enabled":true,"energy_required":1,"ingredients":[],"results":[]}}
        }))
        .unwrap();
        rt.install_context("catalog".into(), store).unwrap();
        rt.dispatch(create(target, location.clone(), choose()))
            .unwrap();
        let expected = IdWithQuality::new("first", "rare");
        assert_eq!(
            rt.state()
                .read_scope(P, target)
                .unwrap()
                .row(0)
                .content
                .machine,
            Some(&expected)
        );

        rt.dispatch(AppMessage::Settings {
            project: P,
            target: Some(target),
            action: SettingAction::Planning(PlanningAction::RemoveMachinePreference {
                machine: "first".into(),
            }),
        })
        .unwrap();
        let added = rt.dispatch(preset(target, location, vec![])).unwrap();
        let id = added.created.mechanics[0];
        let rows = rt.state().read_scope(P, target).unwrap();
        let store = rt.context_store(P).unwrap();
        let preview = rows.preview_local_edit(store, id, choose()).unwrap();
        let expected = IdWithQuality::new("fast", "rare");
        assert_eq!(preview.machine, Some(expected.clone()));
        assert!(preview.issues.is_empty(), "{:?}", preview.issues);
        rt.dispatch(AppMessage::Edit {
            project: P,
            target,
            action: ScopeAction::Mechanic {
                mechanic: id,
                action: choose(),
            },
        })
        .unwrap();
        assert_eq!(
            rt.state()
                .read_scope(P, target)
                .unwrap()
                .row(1)
                .content
                .machine,
            Some(&expected)
        );
    }
}

#[test]
fn failed_selection_neither_publishes_a_blank_nor_consumes_its_key() {
    for (scope, location) in [(F, None), (U, Some(Location::space()))] {
        let mut rt = runtime();
        let guard = rt.edit_guard(P).unwrap();
        let before = rt.state().read_snapshot();
        // The item exists. Failure is the incompatible field on the newly
        // created recipe, after row allocation in the private World.
        let invalid = create(
            scope,
            location.clone(),
            MechanicAction::Select(SelectionEdit::Item(IdWithQuality::from("gear"))),
        );
        assert!(rt.dispatch_checked(&guard, invalid).is_err());
        let invalid_site = create(scope, Some(Location::planet("")), choose());
        assert!(rt.dispatch_checked(&guard, invalid_site).is_err());
        let mut wire = json!(create(scope, location.clone(), choose()));
        // Malformed locations must still fail at the wire boundary.
        wire["action"]["action"]["add-mechanic"]["location"] = json!({"kind":"unknown"});
        assert!(serde_json::from_value::<AppMessage>(wire).is_err());
        assert_eq!(rt.state().revision(), before.revision());
        assert_eq!(
            rt.state().read_snapshot().export_document(),
            before.export_document()
        );
        assert!(rt.state().history_status().workspace.undo.is_none());
        let request = create(scope, location, choose());
        let expected = runtime().dispatch(request.clone()).unwrap();
        let actual = rt.dispatch_checked(&guard, request.clone()).unwrap();
        assert_eq!(actual.created.mechanics, expected.created.mechanics);

        let guard = rt.edit_guard(P).unwrap();
        rt.install_context("catalog".into(), catalog()).unwrap();
        assert_eq!(
            rt.dispatch_checked(&guard, request).unwrap_err().code,
            "stale-edit"
        );
        assert_eq!(rt.state().read_scope(P, scope).unwrap().len(), 1);
    }
}

#[test]
fn a_preset_is_atomic_and_explicit_devices_override_preferences_in_either_order() {
    use MechanicAction::*;
    for (scope, site) in [(F, None), (U, Some(Location::space()))] {
        let mut rt = runtime();
        let pinned = rt.state().checkpoint();
        let guard = rt.edit_guard(P).unwrap();
        let device = IdWithQuality::new("fast", "rare");
        let machine = Select(SelectionEdit::Machine(device.clone()));
        for fields in [
            vec![
                machine.clone(),
                choose(),
                Select(SelectionEdit::Item("gear".into())),
            ],
            vec![
                choose(),
                machine.clone(),
                Select(SelectionEdit::Machine("first".into())),
            ],
            vec![
                choose(),
                machine.clone(),
                Select(SelectionEdit::Recipe("stamp".into())),
            ],
        ] {
            let bad = preset(scope, site.clone(), fields);
            assert!(rt.dispatch_checked(&guard, bad).is_err());
            assert_eq!(rt.state().checkpoint(), pinned);
        }
        let add = preset(scope, site, vec![choose(), machine.clone()]);
        let receipt = rt.dispatch_checked(&guard, add).unwrap();
        let id = receipt.created.mechanics[0];
        let row = || rt.state().read_scope(P, scope).unwrap().row(0).editor_row();
        let created = row();
        assert_eq!(created.mechanic.machine.as_ref(), Some(&device));
        let replace = |fields| {
            AppMessage::edit(
                P,
                scope,
                metatorio_factorio_project::ScopeAction::replace(
                    id,
                    NewMechanic {
                        kind: MechanicKind::Recipe,
                        fields,
                    },
                ),
            )
        };
        assert!(
            !rt.dispatch(replace(vec![machine, choose()]))
                .unwrap()
                .changed
        );
        assert!(rt.dispatch(replace(vec![choose()])).unwrap().changed);
        assert_eq!(
            rt.state()
                .read_scope(P, scope)
                .unwrap()
                .row(0)
                .content
                .machine
                .unwrap()
                .id,
            "first"
        );
        rt.undo().unwrap();
        assert_eq!(
            rt.state().read_scope(P, scope).unwrap().row(0).editor_row(),
            created
        );
        rt.undo().unwrap();
        assert!(rt.state().read_scope(P, scope).unwrap().is_empty());
    }
}

#[test]
fn a_provider_choice_is_required_for_both_insert_and_in_place_replacement() {
    for (scope, location) in [(F, None), (U, Some(Location::space()))] {
        let mut rt = runtime();
        let recipe = rt
            .dispatch(create(scope, location.clone(), choose()))
            .unwrap()
            .created
            .mechanics[0];
        let guard = rt.edit_guard(P).unwrap();
        let before = rt.state().read_snapshot();
        for fields in [
            Vec::new(),
            vec![MechanicAction::Select(SelectionEdit::Machine(
                "first".into(),
            ))],
            vec![MechanicAction::Select(SelectionEdit::Process(
                Default::default(),
            ))],
        ] {
            let new = NewMechanic {
                kind: MechanicKind::Process,
                fields,
            };
            for action in [
                metatorio_factorio_project::ScopeAction::place(new.clone(), location.clone()),
                metatorio_factorio_project::ScopeAction::replace(recipe, new),
            ] {
                assert!(
                    rt.dispatch_checked(&guard, AppMessage::edit(P, scope, action))
                        .is_err()
                );
                assert!(before.is_current(rt.state()));
            }
        }
        let fresh = metatorio_factorio_project::ScopeAction::place(
            NewMechanic::new(MechanicKind::Recipe),
            location,
        );
        let id = rt
            .dispatch_checked(&guard, AppMessage::edit(P, scope, fresh))
            .unwrap()
            .created
            .mechanics[0];
        assert_eq!(id.0, recipe.0 + 1);
    }
}

#[test]
fn replacing_a_recipe_with_cargo_and_back_reuses_the_site_and_quality_index() {
    use metatorio_core::process::orbital_export;
    let mut rt = runtime();
    let home = Location::planet("home");
    let receipt = rt
        .dispatch(create(U, Some(home.clone()), choose()))
        .unwrap();
    let id = receipt.created.mechanics[0];
    let edit = |new: NewMechanic| {
        AppMessage::edit(
            P,
            U,
            metatorio_factorio_project::ScopeAction::replace(id, new),
        )
    };
    let limit = |rt: &Runtime| rt.effective_quality_limit(P, Some(U)).unwrap();
    let snapshot = rt.state().read_snapshot();
    let before = snapshot.scope(P, U).unwrap().row(0).editor_row();
    assert_eq!(limit(&rt).as_deref(), Some("rare"));
    let export = |item| {
        edit(
            NewMechanic::new(MechanicKind::Process)
                .with(MechanicAction::Select(SelectionEdit::Process(
                    orbital_export().into(),
                )))
                .with(MechanicAction::Select(SelectionEdit::Item(item))),
        )
    };
    for bad in ["unknown".into(), IdWithQuality::new("gear", "retired")] {
        assert!(rt.dispatch(export(bad)).is_err());
        assert!(snapshot.is_current(rt.state()));
    }
    rt.dispatch(export("gear".into())).unwrap();
    // Raising a limit is persistent. After the rare reference disappears
    // an explicit reduction must stick, even on this same World entity.
    assert_eq!(limit(&rt).as_deref(), Some("rare"));
    rt.dispatch(AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<metatorio_factorio_project::settings::fields::QualityLimit>(Some(
            "normal".into(),
        )),
    })
    .unwrap();
    assert_eq!(limit(&rt).as_deref(), Some("normal"));
    let shipped = rt.state().read_snapshot();
    let row = shipped.scope(P, U).unwrap().row(0).editor_row();
    assert_eq!(row.location, Some(home));
    assert_eq!(row.id, id);
    assert_eq!(row.mechanic.item, Some("gear".into()));
    assert!(row.mechanic.machine.is_none());
    assert_eq!(row.mechanic.kind, MechanicKind::Process);
    assert_eq!(row.mechanic.process, Some(orbital_export()));
    assert_eq!(row.mechanic.peer, Some(Location::space()));
    let reload = Runtime::from_document(shipped.export_document()).unwrap();
    assert_eq!(
        reload.state().read_scope(P, U).unwrap().row(0).editor_row(),
        row
    );
    rt.dispatch(edit(NewMechanic::new(MechanicKind::Recipe).with(choose())))
        .unwrap();
    assert_eq!(limit(&rt).as_deref(), Some("rare"));
    assert_eq!(
        rt.state().read_scope(P, U).unwrap().row(0).editor_row(),
        before
    );
}

#[test]
fn trial_templates_match_the_world_including_inference_and_unbound_choices() {
    use metatorio_factorio_project::validate::{MechanicOptions, MechanicPicker};
    let machine = MechanicPicker::Prototype(PrototypeRole::Machine);
    let process = MechanicPicker::Prototype(PrototypeRole::Process);
    let cargo = NewMechanic::new(MechanicKind::Process).with(MechanicAction::Select(
        SelectionEdit::Process(metatorio_core::process::orbital_drop().into()),
    ));
    let home = Location::planet("home");
    for (scope, site) in [(F, None), (U, Some(&home))] {
        let mut rt = runtime();
        let guard = rt.edit_guard(P).unwrap();
        let template = NewMechanic::new(MechanicKind::Recipe).with(choose());
        let state = rt.state().read_snapshot();
        let rows = state.scope(P, scope).unwrap();
        let store = rt.context_store_by_id("catalog").unwrap();
        let proposed = rows
            .inspect_template(store, site, template.clone(), |c| c.values())
            .unwrap();
        assert_eq!(proposed.machine, Some("first".into()));
        let choices = rows
            .template_options(store, site, template.clone(), machine)
            .unwrap();
        let empty = NewMechanic::new(MechanicKind::Process);
        assert_eq!(
            rows.template_options(store, site, empty.clone(), process)
                .unwrap(),
            Some(MechanicOptions::Process)
        );
        assert!(rows.inspect_template(store, site, empty, |_| ()).is_err());
        assert!(
            rows.inspect_template(store, site, cargo.clone(), |_| ())
                .is_err()
        );
        let item = MechanicPicker::Prototype(PrototypeRole::Item);
        let payload = rows.template_options(store, site, cargo.clone(), item);
        if scope == F {
            assert!(payload.is_err())
        } else {
            assert_eq!(payload.unwrap(), None)
        }
        assert!(
            rows.template_options(store, Some(&Location::space()), cargo.clone(), item)
                .is_err()
        );
        let bad = template
            .clone()
            .with(MechanicAction::Select(SelectionEdit::Item("gear".into())));
        assert!(rows.template_options(store, site, bad, machine).is_err());
        assert!(state.is_current(rt.state()) && rows.is_empty());
        let edit = AppMessage::edit(
            P,
            scope,
            metatorio_factorio_project::ScopeAction::place(template, site.cloned()),
        );
        let added = rt.dispatch_checked(&guard, edit).unwrap().created.mechanics[0];
        let now = rt.state().read_scope(P, scope).unwrap().row(0);
        assert_eq!(now.id, added);
        assert_eq!(now.content.values(), proposed);
        assert_eq!(
            machine
                .options(rt.context_store_by_id("catalog").unwrap(), now.content)
                .unwrap(),
            choices
        );
        assert!(rows.is_empty());
    }
}
