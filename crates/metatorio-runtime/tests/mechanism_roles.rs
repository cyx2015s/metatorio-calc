//! Changes to a local production component cannot detach unrelated columns,
//! move a third-party component, or change another scope's binding.
use metatorio_core::{IdWithQuality, Location};
use metatorio_runtime::{
    analysis::AnalysisScope,
    state::{
        Enabled, SessionComponent,
        mechanism::{FuelSlot, InstalledModules, Machine},
    },
    *,
};
use serde_json::json;

const PROJECT: ProjectId = ProjectId(1);
const FACTORY: FactoryId = FactoryId(2);
const UNIVERSE: UniverseId = UniverseId(3);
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
            for (target, label) in [
                (AnalysisScope::Factory(FACTORY), "ground"),
                (AnalysisScope::Universe(UNIVERSE), "orbit"),
            ] {
                let row = frame.scope(PROJECT, target).unwrap().row_entity(0).unwrap();
                edit.set(row, Caption(label))?;
            }
            Ok(())
        })
        .unwrap();
    state
}

fn universe(action: UniverseAction) -> AppMessage {
    AppMessage::Universe {
        project: PROJECT,
        universe: UNIVERSE,
        action,
    }
}

#[test]
fn disabled_scalar_edits_do_not_republish_the_rest_of_the_row() {
    for (target, other, title) in [
        (
            AnalysisScope::Factory(FACTORY),
            AnalysisScope::Universe(UNIVERSE),
            "ground",
        ),
        (
            AnalysisScope::Universe(UNIVERSE),
            AnalysisScope::Factory(FACTORY),
            "orbit",
        ),
    ] {
        let mut state = session();
        let frame = state.read_snapshot();
        let old = frame.scope(PROJECT, target).unwrap();
        let entity = old.row_entity(0).unwrap();
        let edit = |action| match target {
            AnalysisScope::Factory(factory) => AppMessage::Factory {
                project: PROJECT,
                factory,
                action: FactoryAction::Mechanic {
                    mechanic: ROW,
                    action,
                },
            },
            AnalysisScope::Universe(_) => universe(UniverseAction::Mechanic {
                mechanic: ROW,
                action,
            }),
        };
        let action = edit(MechanicAction::SetTemperature(TemperatureEdit::Fuel(Some(
            500,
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
            old.row(0).local().unwrap().temperature_fields(None).fuel,
            Some(&Some(165))
        );
        assert_eq!(
            now.row(0).local().unwrap().temperature_fields(None).fuel,
            Some(&Some(500))
        );
        assert!(std::ptr::eq(
            frame.world().get::<Enabled>(entity).unwrap(),
            state.world().get::<Enabled>(entity).unwrap()
        ));
        assert!(std::ptr::eq(
            frame.world().get::<InstalledModules>(entity).unwrap(),
            state.world().get::<InstalledModules>(entity).unwrap()
        ));
        assert!(!state.dispatch(action).unwrap().changed);
        assert!(
            state
                .dispatch(edit(MechanicAction::SetTemperature(
                    TemperatureEdit::Input(None)
                )))
                .is_err()
        );
        assert_eq!(state.revision, receipt.revision);
        state.undo().unwrap();
        assert_eq!(state.production(entity), old.row(0).local());
        state.redo().unwrap();
        assert_eq!(
            state
                .production(entity)
                .unwrap()
                .temperature_fields(None)
                .fuel,
            Some(&Some(500))
        );
        assert_eq!(state.world().get::<Caption>(entity), Some(&Caption(title)));
    }
}

#[test]
fn changing_place_and_replacing_a_disabled_local_keep_the_same_entity() {
    let mut state = session();
    let target = AnalysisScope::Universe(UNIVERSE);
    let before = state.read_snapshot();
    let row = before.scope(PROJECT, target).unwrap();
    let e = row.row_entity(0).unwrap();
    let location = Location::Planet("nauvis".into());
    let move_to = universe(UniverseAction::SetMechanicLocation {
        mechanic: ROW,
        location: location.clone(),
    });
    assert!(state.dispatch(move_to.clone()).unwrap().changed);
    assert!(!state.dispatch(move_to).unwrap().changed);
    assert_eq!(
        state.read_scope(PROJECT, target).unwrap().row(0).location,
        Some(&location)
    );
    assert_eq!(row.row(0).location, Some(&Location::Space));
    assert!(std::ptr::eq(
        before.world().get::<Enabled>(e).unwrap(),
        state.world().get::<Enabled>(e).unwrap()
    ));
    assert!(
        state
            .dispatch(universe(UniverseAction::SetTransportItem {
                mechanic: ROW,
                item: IdWithQuality::new("part", "normal")
            }))
            .is_err()
    );
    let switch = universe(UniverseAction::SetLocalMechanic {
        mechanic: ROW,
        mechanic_json: json!({"type":"solar"}).to_string(),
    });
    assert!(state.dispatch(switch.clone()).unwrap().changed);
    assert!(!state.dispatch(switch).unwrap().changed);
    assert!(state.world().get::<Machine>(e).is_some());
    assert!(state.world().get::<InstalledModules>(e).is_none());
    assert!(state.world().get::<FuelSlot>(e).is_none());
    assert_eq!(state.world().get::<Caption>(e), Some(&Caption("orbit")));
    assert!(!state.read_scope(PROJECT, target).unwrap().row(0).enabled);
    state.undo().unwrap();
    assert_eq!(state.production(e), row.row(0).local());
    assert_eq!(
        state.read_scope(PROJECT, target).unwrap().row(0).location,
        Some(&location)
    );
    state.undo().unwrap();
    assert_eq!(
        state.read_scope(PROJECT, target).unwrap().row(0).location,
        Some(&Location::Space)
    );
    assert_eq!(state.world().get::<Caption>(e), Some(&Caption("orbit")));
}

#[test]
fn only_the_modified_loadout_is_detached_from_a_pinned_page() {
    let mut state = session();
    let frame = state.read_snapshot();
    let target = AnalysisScope::Factory(FACTORY);
    let peer = AnalysisScope::Universe(UNIVERSE);
    let original = frame
        .scope(PROJECT, target)
        .unwrap()
        .row(0)
        .local()
        .unwrap();
    let neighbour = frame.scope(PROJECT, peer).unwrap().row(0).local().unwrap();
    let action = AppMessage::Factory {
        project: PROJECT,
        factory: FACTORY,
        action: FactoryAction::Mechanic {
            mechanic: ROW,
            action: MechanicAction::Recipe(RecipeMechanicAction::Module(
                ModuleAction::SetModuleSlot {
                    slot: 0,
                    module: Some(IdWithQuality::new("other", "normal")),
                },
            )),
        },
    };
    assert!(state.dispatch(action.clone()).unwrap().changed);
    assert!(!state.dispatch(action).unwrap().changed);
    let updated = state
        .read_scope(PROJECT, target)
        .unwrap()
        .row(0)
        .local()
        .unwrap();
    let untouched = state
        .read_scope(PROJECT, peer)
        .unwrap()
        .row(0)
        .local()
        .unwrap();
    assert_eq!(original.modules.unwrap().modules[0].id, "speed");
    assert_eq!(updated.modules.unwrap().modules[0].id, "other");
    assert!(std::ptr::eq(
        neighbour.modules.unwrap(),
        untouched.modules.unwrap()
    ));
    assert_eq!(neighbour, untouched);
    state.undo().unwrap();
    assert_eq!(
        state.read_scope(PROJECT, target).unwrap().row(0).local(),
        Some(original)
    );
}
