//! A row edit leaves unrelated components, pinned snapshots and peer scopes intact.
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{
    IdWithQuality, Location,
    process::{orbital_drop, orbital_export},
};
use metatorio_factorio_catalog::preset::MechanicAction;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::preset::{ModuleAction, NewMechanic, TemperatureEdit};
use metatorio_factorio_model::{FactoryId, MechanicId, ProjectId};
use metatorio_factorio_project::state::{
    SessionComponent,
    mechanism::{FuelSlot, InstalledModules, Machine},
};
use metatorio_factorio_project::{AppMessage, ProjectAction, RuntimeState, ScopeAction};
use metatorio_runtime::*;
use serde_json::json;

const PROJECT: ProjectId = ProjectId(1);
const FACTORY: FactoryId = FactoryId(2);
const UNIVERSE: FactoryId = FactoryId(3);
const ROW: MechanicId = MechanicId(4);

#[derive(Clone, Debug, PartialEq)]
struct Caption(&'static str);
impl SessionComponent for Caption {}

fn session() -> RuntimeState {
    // Deliberately reuse the same legacy file ID in both scopes.
    let recipe = json!({"type":"recipe", "machine":{"id":"craft", "quality":"normal"},
        "recipe":{"id":"gear", "quality":"normal"},
        "fuel":{"kind":"fluid","fluid":"steam", "temperature":165},
        "module_config":{"modules":[{"id":"speed", "quality":"rare"}]}});
    let mut state = RuntimeState::new(
        serde_json::from_value(json!({
            "projects":[{"id":1,
            "factories":[{"id":2,"mechanics":[{"id":4,"enabled":false,"mechanic":recipe}]}],
            "universes":[{"id":3, "mechanics":[{"id":4,"enabled":false,"mechanic":{
                "type":"local", "location":{"kind":"space"},"mechanic":recipe}}]}]}]
        }))
        .unwrap(),
    )
    .unwrap();
    let frame = state.read_snapshot();
    state
        .edit_components(&frame, "标注", |edit| {
            for (target, label) in [(FACTORY, "ground"), (UNIVERSE, "orbit")] {
                let row = frame.scope(PROJECT, target).unwrap().row_entity(0).unwrap();
                edit.set(row, Caption(label))?;
            }
            Ok(())
        })
        .unwrap();
    state
}

fn universe(action: ScopeAction) -> AppMessage {
    AppMessage::edit(PROJECT, UNIVERSE, action)
}

#[test]
fn editing_a_disabled_rows_temperature_keeps_its_loadout_and_annotation() {
    for (target, other, title) in [(FACTORY, UNIVERSE, "ground"), (UNIVERSE, FACTORY, "orbit")] {
        let mut state = session();
        let frame = state.read_snapshot();
        let old = frame.scope(PROJECT, target).unwrap();
        let entity = old.row_entity(0).unwrap();
        let edit = |action| {
            AppMessage::edit(
                PROJECT,
                target,
                ScopeAction::Mechanic {
                    mechanic: ROW,
                    action,
                },
            )
        };
        let action = edit(MechanicAction::SetTemperature(TemperatureEdit::Fuel(Some(
            500.into(),
        ))));
        let receipt = state.dispatch(action.clone()).unwrap();
        assert!(receipt.changed);
        let now = state.read_scope(PROJECT, target).unwrap();
        assert_eq!(now.row_entity(0), Some(entity));
        assert!(!now.row(0).enabled);
        assert_eq!(now.mechanic_version(ROW), Some(receipt.revision));
        assert_eq!(now.solve_version(), receipt.revision);
        assert_eq!(
            state.read_scope(PROJECT, other).unwrap().solve_version(),
            frame.scope(PROJECT, other).unwrap().solve_version()
        );
        assert_eq!(state.world().get::<Caption>(entity), Some(&Caption(title)));
        assert_eq!(
            old.row(0).content.temperature_fields(None).fuel,
            Some(&Some(165.into()))
        );
        assert_eq!(
            now.row(0).content.temperature_fields(None).fuel,
            Some(&Some(500.into()))
        );
        assert_eq!(now.row(0).content.modules, old.row(0).content.modules);
        assert!(!state.dispatch(action).unwrap().changed);
        assert!(
            state
                .dispatch(edit(MechanicAction::SetTemperature(
                    TemperatureEdit::Input(None)
                )))
                .is_err()
        );
        assert_eq!(state.revision(), receipt.revision);
        state.undo().unwrap();
        assert_eq!(state.production(entity), Some(old.row(0).content));
        state.redo().unwrap();
        assert_eq!(
            state
                .production(entity)
                .unwrap()
                .temperature_fields(None)
                .fuel,
            Some(&Some(500.into()))
        );
        assert_eq!(state.world().get::<Caption>(entity), Some(&Caption(title)));
    }
}

#[test]
fn changing_place_and_replacing_a_disabled_local_keep_the_same_entity() {
    let mut state = session();
    let target = UNIVERSE;
    let before = state.read_snapshot();
    let row = before.scope(PROJECT, target).unwrap();
    let e = row.row_entity(0).unwrap();
    let location = Location::planet("nauvis");
    let move_to = universe(ScopeAction::SetMechanicLocation {
        mechanic: ROW,
        location: Some(location.clone()),
    });
    assert!(state.dispatch(move_to.clone()).unwrap().changed);
    assert!(!state.dispatch(move_to).unwrap().changed);
    assert_eq!(
        state.read_scope(PROJECT, target).unwrap().row(0).location,
        Some(&location)
    );
    assert_eq!(row.row(0).location, Some(&Location::space()));
    assert!(!state.read_scope(PROJECT, target).unwrap().row(0).enabled);
    assert!(
        state
            .dispatch(AppMessage::edit(
                PROJECT,
                UNIVERSE,
                ScopeAction::Mechanic {
                    mechanic: ROW,
                    action: MechanicAction::Select(SelectionEdit::Item(IdWithQuality::new(
                        "part", "normal"
                    )))
                }
            ))
            .is_err()
    );
    let switch = AppMessage::edit(
        PROJECT,
        UNIVERSE,
        metatorio_factorio_project::ScopeAction::replace(
            ROW,
            NewMechanic::new(MechanicKind::Solar),
        ),
    );
    assert!(state.dispatch(switch.clone()).unwrap().changed);
    assert!(!state.dispatch(switch).unwrap().changed);
    assert!(state.world().get::<Machine>(e).is_some());
    assert!(state.world().get::<InstalledModules>(e).is_none());
    assert!(state.world().get::<FuelSlot>(e).is_none());
    assert_eq!(state.world().get::<Caption>(e), Some(&Caption("orbit")));
    assert!(!state.read_scope(PROJECT, target).unwrap().row(0).enabled);
    state.undo().unwrap();
    assert_eq!(state.production(e), Some(row.row(0).content));
    assert_eq!(
        state.read_scope(PROJECT, target).unwrap().row(0).location,
        Some(&location)
    );
    state.undo().unwrap();
    assert_eq!(
        state.read_scope(PROJECT, target).unwrap().row(0).location,
        Some(&Location::space())
    );
    assert_eq!(state.world().get::<Caption>(e), Some(&Caption("orbit")));
}

#[test]
fn editing_one_loadout_preserves_the_other_and_the_pinned_snapshot() {
    let mut state = session();
    let frame = state.read_snapshot();
    let target = FACTORY;
    let peer = UNIVERSE;
    let original = frame.scope(PROJECT, target).unwrap().row(0).content;
    let neighbour = frame.scope(PROJECT, peer).unwrap().row(0).content;
    let action = AppMessage::edit(
        PROJECT,
        FACTORY,
        ScopeAction::Mechanic {
            mechanic: ROW,
            action: MechanicAction::Module(ModuleAction::SetModuleSlot {
                slot: 0,
                module: Some(IdWithQuality::new("other", "normal")),
            }),
        },
    );
    assert!(state.dispatch(action.clone()).unwrap().changed);
    assert!(!state.dispatch(action).unwrap().changed);
    let updated = state.read_scope(PROJECT, target).unwrap().row(0).content;
    let untouched = state.read_scope(PROJECT, peer).unwrap().row(0).content;
    assert_eq!(original.modules.unwrap().modules[0].id, "speed");
    assert_eq!(updated.modules.unwrap().modules[0].id, "other");
    assert_eq!(neighbour, untouched);
    state.undo().unwrap();
    assert_eq!(
        state.read_scope(PROJECT, target).unwrap().row(0).content,
        original
    );
}

fn replace_local(target: FactoryId, kind: MechanicKind, fields: Vec<MechanicAction>) -> AppMessage {
    AppMessage::edit(
        PROJECT,
        target,
        metatorio_factorio_project::ScopeAction::replace(
            ROW,
            NewMechanic {
                kind: kind.into(),
                fields,
            },
        ),
    )
}

const BOTH: [FactoryId; 2] = [FACTORY, UNIVERSE];

#[test]
fn creation_publishes_only_the_final_roles_in_one_guarded_step() {
    for scope in BOTH {
        let mut runtime = Runtime::new();
        runtime.replace_workspace(session()).unwrap();
        let submit = |field| {
            let location = (scope == UNIVERSE).then_some(Location::space());
            AppMessage::edit(
                PROJECT,
                scope,
                metatorio_factorio_project::ScopeAction::place(
                    NewMechanic::new(MechanicKind::Boiler).with(field),
                    location,
                ),
            )
        };
        let before = runtime.state().checkpoint();
        let guard = runtime.edit_guard(PROJECT).unwrap();
        let invalid = submit(MechanicAction::Select(SelectionEdit::Item("ore".into())));
        assert!(runtime.dispatch_checked(&guard, invalid).is_err());
        assert_eq!(runtime.state().checkpoint(), before);
        let machine = IdWithQuality::new("custom", "rare");
        let add = submit(MechanicAction::Select(SelectionEdit::Machine(
            machine.clone(),
        )));
        let receipt = runtime.dispatch_checked(&guard, add.clone()).unwrap();
        let [id] = receipt.created.mechanics.as_slice() else {
            panic!("expected exactly one new row");
        };
        let pinned = runtime.state().read_snapshot();
        let rows = pinned.scope(PROJECT, scope).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.mechanic_version(*id), Some(receipt.revision));
        assert_eq!(rows.solve_version(), receipt.revision);
        let added = rows.row(1);
        assert!(added.enabled);
        assert_eq!(added.id, *id);
        assert_eq!(added.location, rows.row(0).location);
        let fields = added.content;
        assert_eq!(fields.kind, MechanicKind::Boiler);
        assert_eq!(fields.machine, Some(&machine));
        assert_eq!(fields.fuel, Some(&None));
        assert!(fields.modules.is_none());
        assert_eq!(
            runtime.dispatch_checked(&guard, add).unwrap_err().code,
            "stale-edit"
        );
        assert!(pinned.is_current(runtime.state()));
        runtime.undo().unwrap();
        assert_eq!(runtime.state().read_scope(PROJECT, scope).unwrap().len(), 1);
        runtime.redo().unwrap();
        let restored = runtime.state().read_scope(PROJECT, scope).unwrap().row(1);
        assert_eq!(restored.id, *id);
        assert_eq!(restored.location, added.location);
        assert_eq!(restored.content, fields);
    }
}

#[test]
fn new_factories_are_empty_and_explicit_drafts_round_trip_all_roles() {
    let mut state = session();
    let receipt = state
        .dispatch(AppMessage::Project {
            project: PROJECT,
            action: ProjectAction::AddFactory {
                name: "template".into(),
            },
        })
        .unwrap();
    let factory = receipt.created.single_factory().unwrap();
    let target = factory;
    assert!(receipt.created.mechanics.is_empty());
    assert!(state.read_scope(PROJECT, target).unwrap().is_empty());
    let mut drafts = Vec::new();
    for kind in MechanicKind::ALL {
        let before = state.read_snapshot();
        let change = state.dispatch(AppMessage::edit(
            PROJECT,
            factory,
            metatorio_factorio_project::ScopeAction::place(NewMechanic::new(kind), None),
        ));
        if kind == MechanicKind::Process {
            assert!(change.is_err());
            assert!(before.is_current(&state));
            continue;
        }
        let created = change.unwrap().created;
        assert_eq!(created.mechanics.len(), 1);
        drafts.push((kind, created.mechanics[0]));
    }
    assert_eq!(drafts.len() + 1, MechanicKind::ALL.len());
    let saved = json!(state.read_snapshot().export_document());
    let reopened = RuntimeState::new(serde_json::from_value(saved).unwrap()).unwrap();
    for world in [&state, &reopened] {
        let rows = world.read_scope(PROJECT, target).unwrap();
        assert_eq!(drafts.len(), rows.len());
        for (index, &(kind, id)) in drafts.iter().enumerate() {
            let row = rows.row(index);
            assert_eq!(row.id, id);
            assert!(row.enabled && row.location.is_none());
            let wire = kind.default_activity().unwrap();
            assert_eq!(row.content, wire.components());
        }
    }
}

#[test]
fn unbound_legacy_processes_survive_until_the_user_supplies_a_real_selection() {
    // Historical drafts required an explicit empty machine slot. Use the
    // actual archived shape even if today's unconfigured activity changes.
    let old = json!({
        "type":"process",
        "process":{"provider":"","id":"","revision":0},
        "machine":{"id":"","quality":"normal"}
    });
    let file = json!({"projects":[{"id":1,"factories":[{"id":2,"mechanics":[
        {"id":4,"mechanic":old}
    ]}]}]});
    let state = RuntimeState::new(serde_json::from_value(file).unwrap()).unwrap();
    let saved = state.read_snapshot().export_document();
    let mut reopened = RuntimeState::new(serde_json::from_value(json!(saved)).unwrap()).unwrap();
    for target in BOTH {
        let mut fresh = session();
        let snapshot = fresh.read_snapshot();
        let message = replace_local(target, MechanicKind::Process, Vec::new());
        assert!(fresh.dispatch(message).is_err());
        assert!(snapshot.is_current(&fresh));
    }
    let target = FACTORY;
    let row = reopened.read_scope(PROJECT, target).unwrap().row(0);
    assert_eq!(row.content.machine, Some(&IdWithQuality::default()));
    assert_eq!(
        row.content.process,
        Some(&metatorio_core::ProcessKey::default())
    );
    reopened
        .dispatch(replace_local(target, MechanicKind::Recipe, Vec::new()))
        .unwrap();
    assert_eq!(reopened.read_scope(PROJECT, target).unwrap().row(0).id, ROW);
}

fn freight() -> Runtime {
    let mut runtime = Runtime::new();
    runtime.replace_workspace(session()).unwrap();
    let store = metatorio_data::store::PrototypeStore::load(&json!({
        "planet":{"coast":{}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "item":{"cargo":{"stack_size":50,"weight":1000},"other":{"stack_size":100}}
    }))
    .unwrap();
    runtime.install_context("coast".into(), store).unwrap();
    runtime.set_active_context(Some("coast".into()));
    runtime
}

#[test]
fn shipment_bindings_survive_a_reopen_without_the_catalog() {
    let mut runtime = freight();
    let scope = UNIVERSE;
    let planet = Location::planet("coast");
    let item = IdWithQuality::new("cargo", "rare");
    for key in [orbital_export(), orbital_drop()] {
        let select = |item| MechanicAction::Select(SelectionEdit::Item(item));
        let draft = NewMechanic::new(MechanicKind::Process)
            .with(MechanicAction::Select(SelectionEdit::Process(key.into())));
        let shipment = draft.clone().with(select(item.clone()));
        let add = |row: NewMechanic| {
            AppMessage::edit(
                PROJECT,
                scope,
                metatorio_factorio_project::ScopeAction::place(row, Some(planet.clone())),
            )
        };
        let before = runtime.state().checkpoint();
        for bad in [
            AppMessage::edit(
                PROJECT,
                scope,
                metatorio_factorio_project::ScopeAction::place(
                    shipment.clone(),
                    Some(Location::space()),
                ),
            ),
            AppMessage::edit(
                PROJECT,
                scope,
                metatorio_factorio_project::ScopeAction::place(
                    shipment.clone(),
                    Some(Location::planet("")),
                ),
            ),
            AppMessage::edit(
                PROJECT,
                scope,
                metatorio_factorio_project::ScopeAction::place(shipment.clone(), None),
            ),
            AppMessage::edit(
                PROJECT,
                FACTORY,
                metatorio_factorio_project::ScopeAction::place(shipment.clone(), None),
            ),
            add(draft.clone().with(select(IdWithQuality::default()))),
            add(draft.clone().with(select(IdWithQuality::new("cargo", "")))),
            add(draft),
            add(shipment.clone().with(select("other".into()))),
            add(shipment
                .clone()
                .with(MechanicAction::Select(SelectionEdit::Machine(
                    "silo".into(),
                )))),
        ] {
            assert!(runtime.dispatch(bad).is_err());
            assert_eq!(runtime.state().checkpoint(), before);
        }
        let id = runtime.dispatch(add(shipment)).unwrap().created.mechanics[0];
        let move_to = |location| {
            universe(ScopeAction::SetMechanicLocation {
                mechanic: id,
                location: Some(location),
            })
        };
        let change = |item| {
            AppMessage::edit(
                PROJECT,
                scope,
                ScopeAction::Mechanic {
                    mechanic: id,
                    action: select(item),
                },
            )
        };
        let inserted = runtime.state().checkpoint();
        for bad in [
            move_to(Location::planet("")),
            move_to(Location::space()),
            change(IdWithQuality::new("", "rare")),
            change(IdWithQuality::new("cargo", "")),
        ] {
            assert!(runtime.dispatch(bad).is_err());
            assert_eq!(runtime.state().checkpoint(), inserted);
        }
        assert!(runtime.dispatch(change("other".into())).unwrap().changed);
        assert!(runtime.dispatch(change(item.clone())).unwrap().changed);
    }
    let bytes = serde_json::to_vec(&runtime.document_for_save(PROJECT).unwrap()).unwrap();
    let mut reopened = RuntimeState::new(serde_json::from_slice(&bytes).unwrap()).unwrap();
    for world in [runtime.state(), &reopened] {
        let rows = world.read_scope(PROJECT, scope).unwrap();
        assert_eq!(rows.len(), 3);
        for (index, key) in [(1, orbital_export()), (2, orbital_drop())] {
            let row = rows.row(index);
            assert_eq!(row.location, Some(&planet));
            assert_eq!(row.content.process, Some(&key));
            assert_eq!(row.content.item, Some(&item));
            assert_eq!(row.content.peer, Some(&Location::space()));
            assert!(row.content.machine.is_none());
        }
    }
    let id = reopened.read_scope(PROJECT, scope).unwrap().row(1).id;
    reopened
        .dispatch(universe(ScopeAction::Mechanic {
            mechanic: id,
            action: MechanicAction::Select(SelectionEdit::Item("other".into())),
        }))
        .unwrap();
    let edited = reopened.read_scope(PROJECT, scope).unwrap().row(1).content;
    assert_eq!(edited.process, Some(&orbital_export()));
    assert_eq!(edited.item, Some(&"other".into()));
    assert_eq!(edited.peer, Some(&Location::space()));
}

#[test]
fn offline_item_drafts_can_still_select_and_clear_the_same_role_as_cargo() {
    let mut state = session();
    for scope in BOTH {
        let site = (scope == UNIVERSE).then_some(Location::space());
        let draft = metatorio_factorio_project::ScopeAction::place(
            NewMechanic::new(MechanicKind::ItemFuel),
            site,
        );
        let id = state
            .dispatch(AppMessage::edit(PROJECT, scope, draft))
            .unwrap()
            .created
            .mechanics[0];
        for item in [IdWithQuality::new("fuel", "rare"), IdWithQuality::default()] {
            let edit = ScopeAction::Mechanic {
                mechanic: id,
                action: MechanicAction::Select(SelectionEdit::Item(item.clone())),
            };
            assert!(
                state
                    .dispatch(AppMessage::edit(PROJECT, scope, edit))
                    .unwrap()
                    .changed
            );
            let inserted = state.read_scope(PROJECT, scope).unwrap().row(1);
            assert_eq!(inserted.id, id);
            assert_eq!(inserted.content.item, Some(&item));
        }
    }
}

#[test]
fn every_kind_accepts_exactly_its_independently_editable_roles_without_a_catalog() {
    use MechanicAction::*;
    let base = session();
    for kind in MechanicKind::ALL {
        let template = kind.default_activity().unwrap();
        let row = template.components();
        // An empty but present slot is editable even when clearing the value is a no-op.
        for (action, accepts) in [
            // A scripted mode owns its equipment. The machine still has
            // a normal read role, but both must change in one catalog edit.
            (
                Select(SelectionEdit::Machine("machine".into())),
                row.machine.is_some() && row.process.is_none(),
            ),
            (Select(SelectionEdit::Process(Default::default())), false),
            (
                Select(SelectionEdit::Recipe("recipe".into())),
                row.recipe.is_some(),
            ),
            (
                Select(SelectionEdit::Resource("ore".into())),
                row.resource.is_some(),
            ),
            (SetFuel(None), row.fuel.is_some()),
            (
                Module(ModuleAction::SetModuleSlot {
                    slot: 0,
                    module: Some("speed".into()),
                }),
                row.modules.is_some(),
            ),
            (
                Select(SelectionEdit::Item("item".into())),
                row.item.is_some(),
            ),
            (
                Select(SelectionEdit::Fluid("water".into())),
                row.fluid.is_some(),
            ),
            (
                Select(SelectionEdit::Tile("tile".into())),
                row.tile.is_some(),
            ),
            (
                Select(SelectionEdit::Accumulator("cell".into())),
                row.accumulator.is_some(),
            ),
            (SetNeighbours(None), row.neighbours.is_some()),
            (
                SetLaunch(metatorio_core::LaunchChoice::Weight),
                row.launch.is_some(),
            ),
        ] {
            for target in BOTH {
                let mut state = base.clone();
                let before = state.read_snapshot();
                let result = state.dispatch(replace_local(target, kind, vec![action.clone()]));
                assert_eq!(
                    result.is_ok(),
                    accepts,
                    "{target:?} {kind:?} {action:?}: {result:?}"
                );
                if !accepts {
                    assert!(before.is_current(&state));
                    continue;
                }
                let scope = state.read_scope(PROJECT, target).unwrap();
                let current = scope.row(0).content;
                assert_eq!(current.kind, kind);
                assert!(
                    current.to_activity().is_some(),
                    "leaked role from previous kind"
                );
                assert_eq!(
                    scope.row_entity(0),
                    before.scope(PROJECT, target).unwrap().row_entity(0)
                );
            }
        }
    }
}

#[test]
fn replace_commits_once_keeps_entity_and_checks_all_fields_in_order() {
    use MechanicAction::*;
    for target in BOTH {
        let mut rt = Runtime::new();
        rt.replace_workspace(session()).unwrap();
        let pinned = rt.state().read_snapshot();
        let original = pinned.scope(PROJECT, target).unwrap();
        let entity = original.row_entity(0).unwrap();
        let label = pinned.world().get::<Caption>(entity).unwrap();
        let guard = rt.edit_guard(PROJECT).unwrap();
        let change = |last| {
            replace_local(
                target,
                MechanicKind::Boiler,
                vec![
                    Select(SelectionEdit::Machine("boiler".into())),
                    Select(SelectionEdit::Fluid("steam".into())),
                    SetTemperature(TemperatureEdit::Input(Some(165.into()))),
                    last,
                ],
            )
        };
        let heat = |t| SetTemperature(TemperatureEdit::Heat(Some(t)));
        for invalid in [
            change(heat(0.)),
            change(Select(SelectionEdit::Machine("duplicate".into()))),
            change(Select(SelectionEdit::Item("ore".into()))),
            replace_local(target, MechanicKind::Unsupported, vec![]),
        ] {
            assert!(rt.dispatch_checked(&guard, invalid).is_err());
            assert!(pinned.is_current(rt.state()));
            assert_eq!(rt.edit_guard(PROJECT).unwrap(), guard);
        }
        let edit = replace_local(
            target,
            MechanicKind::Boiler,
            vec![
                heat(750.5),
                SetTemperature(TemperatureEdit::Input(Some(165.into()))),
                Select(SelectionEdit::Fluid("steam".into())),
                Select(SelectionEdit::Machine("boiler".into())),
            ],
        );
        assert!(rt.dispatch_checked(&guard, edit.clone()).unwrap().changed);
        let after = rt.state().read_snapshot();
        let scope = after.scope(PROJECT, target).unwrap();
        assert_eq!(scope.row_entity(0), Some(entity));
        assert_eq!(scope.row(0).location, original.row(0).location);
        assert!(!scope.row(0).enabled);
        assert_eq!(after.world().get::<Caption>(entity), Some(label));
        assert!(after.world().get::<InstalledModules>(entity).is_none());
        let updated = scope.row(0).content;
        assert_eq!(updated.kind, MechanicKind::Boiler);
        assert_eq!(updated.machine.unwrap().id, "boiler");
        assert_eq!(updated.fluid.unwrap(), "steam");
        assert_eq!(updated.input, Some(&Some(165.into())));
        assert_eq!(updated.heat, Some(&Some(750.5)));
        assert_eq!(
            rt.dispatch_checked(&guard, edit.clone()).unwrap_err().code,
            "stale-edit"
        );
        assert!(!rt.dispatch(edit.clone()).unwrap().changed);
        assert!(after.is_current(rt.state()));
        rt.undo().unwrap();
        assert_eq!(rt.state().production(entity), Some(original.row(0).content));
        assert_eq!(rt.state().world().get::<Caption>(entity), Some(label));
        assert_eq!(
            rt.dispatch_checked(&guard, edit).unwrap_err().code,
            "stale-edit"
        );
        rt.redo().unwrap();
        assert_eq!(rt.state().production(entity), Some(updated));
    }
}

#[test]
fn replacing_a_machine_with_an_item_route_keeps_only_compatible_bindings() {
    use metatorio_factorio_project::state::mechanism::Item;
    let mut runtime = freight();
    let scope = UNIVERSE;
    let edit = |new: NewMechanic| {
        AppMessage::edit(
            PROJECT,
            scope,
            metatorio_factorio_project::ScopeAction::replace(ROW, new),
        )
    };
    let payload = IdWithQuality::new("cargo", "rare");
    let drop = NewMechanic::new(MechanicKind::Process)
        .with(MechanicAction::Select(SelectionEdit::Process(
            orbital_drop().into(),
        )))
        .with(MechanicAction::Select(SelectionEdit::Item(payload.clone())));
    let initial = runtime.state().read_snapshot();
    let entity = initial
        .scope(PROJECT, scope)
        .unwrap()
        .row_entity(0)
        .unwrap();
    let guard = runtime.edit_guard(PROJECT).unwrap();
    // The other owner has an identically numbered row and no site. The
    // universe row is in space. Neither can host a shipment.
    for target in BOTH {
        let cmd = AppMessage::edit(
            PROJECT,
            target,
            metatorio_factorio_project::ScopeAction::replace(ROW, drop.clone()),
        );
        assert!(runtime.dispatch_checked(&guard, cmd).is_err());
        assert!(initial.is_current(runtime.state()));
    }
    let location = Location::planet("coast");
    runtime
        .dispatch(universe(ScopeAction::SetMechanicLocation {
            mechanic: ROW,
            location: Some(location.clone()),
        }))
        .unwrap();
    let old = runtime.state().read_snapshot();
    let at = old.scope(PROJECT, scope).unwrap();
    let guard = runtime.edit_guard(PROJECT).unwrap();
    let receipt = runtime
        .dispatch_checked(&guard, edit(drop.clone()))
        .unwrap();
    assert!(receipt.changed && receipt.created.mechanics.is_empty());
    let loaded = runtime.state().read_snapshot();
    let cargo = loaded.scope(PROJECT, scope).unwrap();
    assert_eq!(cargo.row_entity(0), Some(entity));
    assert_ne!(cargo.mechanic_version(ROW), at.mechanic_version(ROW));
    let fields = cargo.row(0).content;
    assert_eq!(fields.process, Some(&orbital_drop()));
    assert_eq!(fields.item, Some(&payload));
    assert_eq!(fields.peer, Some(&Location::space()));
    assert_eq!(cargo.row(0).location, Some(&location));
    assert!(!cargo.row(0).enabled);
    assert_eq!(
        loaded.world().get::<Caption>(entity),
        Some(&Caption("orbit"))
    );
    assert!(loaded.world().get::<Machine>(entity).is_none());
    assert!(loaded.world().get::<InstalledModules>(entity).is_none());
    assert!(loaded.world().get::<FuelSlot>(entity).is_none());
    assert_eq!(runtime.state().production(entity), Some(fields));
    assert!(!runtime.dispatch(edit(drop)).unwrap().changed);
    let restore = edit(NewMechanic::new(MechanicKind::Solar));
    assert_eq!(
        runtime
            .dispatch_checked(&guard, restore.clone())
            .unwrap_err()
            .code,
        "stale-edit"
    );
    assert!(loaded.is_current(runtime.state()));
    let failed = edit(
        NewMechanic::new(MechanicKind::Solar).with(MechanicAction::SetTemperature(
            TemperatureEdit::Input(Some(120.into())),
        )),
    );
    assert!(runtime.dispatch(failed).is_err());
    assert!(loaded.is_current(runtime.state()));

    runtime.dispatch(restore).unwrap();
    let after = runtime.state().read_snapshot();
    let local = after.scope(PROJECT, scope).unwrap();
    assert_eq!(local.row_entity(0), Some(entity));
    assert_eq!(local.row(0).content.kind, MechanicKind::Solar);
    assert_eq!(local.row(0).location, Some(&location));
    assert!(!local.row(0).enabled);
    assert_eq!(
        after.world().get::<Caption>(entity),
        Some(&Caption("orbit"))
    );
    assert!(local.row(0).content.process.is_none());
    assert!(local.row(0).content.peer.is_none());
    assert!(after.world().get::<Item>(entity).is_none());
    assert!(after.world().get::<Machine>(entity).is_some());
    assert_eq!(
        after.scope(PROJECT, FACTORY).unwrap().row(0).editor_row(),
        initial.scope(PROJECT, FACTORY).unwrap().row(0).editor_row()
    );
    let visible = |runtime: &Runtime| {
        runtime
            .state()
            .read_scope(PROJECT, scope)
            .unwrap()
            .row(0)
            .editor_row()
    };
    runtime.undo().unwrap();
    assert_eq!(visible(&runtime), cargo.row(0).editor_row());
    runtime.undo().unwrap();
    assert_eq!(visible(&runtime), at.row(0).editor_row());
    runtime.redo().unwrap();
    runtime.redo().unwrap();
    assert_eq!(visible(&runtime), local.row(0).editor_row());
}
