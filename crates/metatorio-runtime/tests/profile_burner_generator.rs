//! A historical generator row is not a request to discard a fluid choice
//! when its machine is replaced with a different force's burner prototype.
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{DualVar, GeneratorMechanic, IdWithQuality, LocalActivity};
use metatorio_data::profile::{context_id, prepare};
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::preset::{MechanicAction, NewMechanic, TemperatureEdit};
use metatorio_factorio_model::{FactoryId, MechanicId};
use metatorio_factorio_project::{
    AppDocument, AppMessage, HistoryAction, RuntimeState, ScopeAction,
};
use metatorio_runtime::*;
use serde_json::json;

#[path = "support/force.rs"]
mod force;
use force::{F, P, U};
fn generator(machine: &str, fluid: &str, temperature: Option<i32>) -> GeneratorMechanic {
    GeneratorMechanic {
        generator: machine.into(),
        fluid: fluid.into(),
        temperature: temperature.map(Into::into),
    }
}
fn document(a: &GeneratorMechanic, b: &GeneratorMechanic) -> AppDocument {
    force::pair(
        DualVar::electricity(),
        LocalActivity::generator(a.clone()),
        LocalActivity::generator(b.clone()),
    )
}

fn runtime(machine: &str, fluid: &str, temperature: Option<i32>) -> Runtime {
    let row = generator(machine, fluid, temperature);
    runtime_with_rows(&row, &row)
}

fn runtime_with_rows(factory_row: &GeneratorMechanic, universe_row: &GeneratorMechanic) -> Runtime {
    let burner = json!({
        "burner":{"type":"burner","fuel_categories":["chemical"],"fuel_inventory_size":1,"effectivity":1.},
        "energy_source":{"type":"electric","usage_priority":"secondary-output"},
        "max_power_output":"1MW"
    });
    let mut invalid = burner.clone();
    invalid["max_power_output"] = "0W".into();
    let raw = serde_json::to_vec(&json!({
        "quality":{"normal":{"level":0}},
        "burner-generator":{"old-generator":burner,"new-generator":burner,"zero-output":invalid},
        "assembling-machine":{"assembler":{"crafting_categories":["crafting"],"crafting_speed":1,
            "energy_source":{"type":"void"}}},
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500}},
        "generator":{"steam-generator":{"fluid_box":{"filter":"steam"},"maximum_temperature":500}}
    }))
    .unwrap();
    let rules = json!({
        "version":2, "base_context":context_id(&raw), "save":"fixture", "force":"player","revision":"1",
        "selections":[{"source":"demo","choice":"upgrade",
            "machine_replacements":[{"from":"old-generator","to":"new-generator"}]}]
    });
    let store = prepare(&raw, &rules.to_string()).unwrap().store;
    let mut rt = Runtime::from_document(document(factory_row, universe_row)).unwrap();
    rt.install_context("force".into(), store).unwrap();
    rt
}

fn edit(scope: FactoryId, action: MechanicAction) -> AppMessage {
    let mechanic = MechanicId(if scope == F { 4 } else { 5 });
    AppMessage::edit(P, scope, ScopeAction::Mechanic { mechanic, action })
}

fn select(id: &str) -> MechanicAction {
    MechanicAction::Select(SelectionEdit::Machine(id.into()))
}

#[test]
fn switching_or_reselecting_a_burner_clears_the_whole_inlet_in_one_edit() {
    let clean = generator("new-generator", "", None);
    for scope in [F, U] {
        // Reselecting the same burner also repairs a stale historical row.
        for original in ["steam-generator", "new-generator"] {
            let row = generator(original, "steam", Some(165));
            let mut rt = runtime_with_rows(&row, &row);
            let before = document(&row, &row);
            let expected = if scope == F {
                document(&clean, &row)
            } else {
                document(&row, &clean)
            };
            let revision = rt.state().revision();
            let owner = rt.state().read_scope(P, scope).unwrap();
            let id = owner.row_id(0).unwrap();
            let request = edit(scope, select("new-generator"));
            // The online entry point passes the pinned prototype store to
            // the state reducer. An unbound document cannot infer the kind.
            assert!(rt.dispatch(request.clone()).unwrap().changed);
            let current = rt.state().read_scope(P, scope).unwrap();
            assert_eq!(current.row_id(0), Some(id));
            let burner = current.row(0).content;
            assert_eq!(burner.fluid.unwrap(), "");
            assert_eq!(burner.input, Some(&None));
            assert_eq!(rt.state().read_snapshot().export_document(), expected);
            assert_eq!(rt.state().revision(), revision + 1);
            let switched = rt.state().checkpoint();
            assert!(!rt.dispatch(request).unwrap().changed);
            assert_eq!(rt.state().checkpoint(), switched);
            for bad in [
                MechanicAction::Select(SelectionEdit::Fluid("steam".into())),
                MechanicAction::SetTemperature(TemperatureEdit::Input(None)),
                MechanicAction::SetTemperature(TemperatureEdit::Input(Some(500.into()))),
                select("old-generator"),
                select("assembler"),
            ] {
                assert!(rt.dispatch(edit(scope, bad)).is_err());
                assert_eq!(rt.state().checkpoint(), switched);
            }
            rt.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })
            .unwrap();
            assert_eq!(rt.state().read_snapshot().export_document(), before);
            assert!(rt.state().history_status().workspace.undo.is_none());
            rt.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Redo,
            })
            .unwrap();
            assert_eq!(rt.state().read_snapshot().export_document(), expected);
            assert!(rt.state().history_status().workspace.redo.is_none());
            // A genuine fluid machine must restore both editing capabilities.
            for action in [
                select("steam-generator"),
                MechanicAction::Select(SelectionEdit::Fluid("steam".into())),
                MechanicAction::SetTemperature(TemperatureEdit::Input(Some(165.into()))),
            ] {
                assert!(rt.dispatch(edit(scope, action)).unwrap().changed);
            }
            if original == "steam-generator" {
                assert_eq!(rt.state().read_snapshot().export_document(), before);
            }
        }
    }
}

#[test]
fn offline_state_cannot_infer_that_a_new_machine_name_removes_the_inlet() {
    let row = generator("steam-generator", "steam", Some(165));
    let before = document(&row, &row);
    let mut state = RuntimeState::new(before.clone()).unwrap();
    state.dispatch(edit(F, select("new-generator"))).unwrap();
    let expected = generator("new-generator", "steam", Some(165));
    let factory = state.read_scope(P, F).unwrap();
    let inlet = factory.row(0).content;
    assert_eq!(inlet.fluid.unwrap(), "steam");
    assert_eq!(inlet.input, Some(&Some(165.into())));
    assert_eq!(
        state.read_snapshot().export_document(),
        document(&expected, &row)
    );
    state
        .dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
    assert_eq!(state.read_snapshot().export_document(), before);
}

#[test]
fn a_whole_row_and_a_saved_row_cannot_downgrade_a_missing_quality_to_normal() {
    let mut rt = runtime("new-generator", "", None);
    let before = rt.state().checkpoint();
    let row = GeneratorMechanic {
        generator: IdWithQuality::new("new-generator", "rare"),
        ..Default::default()
    };
    let edit = AppMessage::edit(
        P,
        U,
        metatorio_factorio_project::ScopeAction::replace(
            MechanicId(5),
            NewMechanic {
                kind: MechanicKind::Generator,
                fields: vec![MechanicAction::Select(SelectionEdit::Machine(
                    IdWithQuality::new("new-generator", "rare"),
                ))],
            },
        ),
    );
    assert!(rt.dispatch(edit).unwrap_err().to_string().contains("rare"));
    assert_eq!(rt.state().checkpoint(), before);
    let normal = generator("new-generator", "", None);
    let rt = runtime_with_rows(&row, &normal);
    let review = rt.machine_review_snapshot(P, F).unwrap().inspect().unwrap();
    assert_eq!(review.issues.len(), 1);
    let error = rt.solve(P, F).unwrap_err().to_string();
    assert!(
        error.contains("rare") && error.contains("new-generator"),
        "{error}"
    );
}

#[test]
fn another_entity_is_rejected_in_saved_and_replacement_generators() {
    let rt = runtime("assembler", "", None);
    for scope in [F, U] {
        let review = rt
            .machine_review_snapshot(P, scope)
            .unwrap()
            .inspect()
            .unwrap();
        assert_eq!(review.issues.len(), 1);
        assert!(review.issues[0].diagnostic.message.contains("assembler"));
    }
    assert!(
        rt.solve(P, F)
            .unwrap_err()
            .to_string()
            .contains("assembler")
    );
    assert!(
        rt.solve(P, U)
            .unwrap_err()
            .to_string()
            .contains("assembler")
    );
    let mut rt = runtime("new-generator", "", None);
    let before = rt.state().checkpoint();
    let edit = AppMessage::edit(
        P,
        U,
        metatorio_factorio_project::ScopeAction::replace(
            MechanicId(5),
            NewMechanic {
                kind: MechanicKind::Generator,
                fields: vec![MechanicAction::Select(SelectionEdit::Machine(
                    "assembler".into(),
                ))],
            },
        ),
    );
    assert!(
        rt.dispatch(edit)
            .unwrap_err()
            .to_string()
            .contains("assembler")
    );
    assert_eq!(rt.state().checkpoint(), before);
}

#[test]
fn review_and_solve_reject_old_names_and_any_fluid_fields_on_the_new_burner() {
    for (machine, fluid, temperature, expected) in [
        ("old-generator", "", None, "替换"),
        ("new-generator", "steam", None, "固体燃料"),
        ("new-generator", "", Some(165), "固体燃料"),
        ("new-generator", "steam", Some(165), "固体燃料"),
    ] {
        let rt = runtime(machine, fluid, temperature);
        for scope in [F, U] {
            let review = rt
                .machine_review_snapshot(P, scope)
                .unwrap()
                .inspect()
                .unwrap();
            assert_eq!(review.issues.len(), 1);
            let msg = &review.issues[0].diagnostic.message;
            assert!(
                msg.contains(expected) && msg.contains("new-generator"),
                "{msg}"
            );
        }
        for error in [rt.solve(P, F).unwrap_err(), rt.solve(P, U).unwrap_err()] {
            let msg = error.to_string();
            assert!(
                msg.contains(expected) && msg.contains("new-generator"),
                "{msg}"
            );
        }
    }
    for rt in [
        runtime("new-generator", "", None),
        runtime("steam-generator", "steam", Some(165)),
    ] {
        let review = rt.machine_review_snapshot(P, F).unwrap().inspect().unwrap();
        assert!(review.issues.is_empty(), "{:?}", review.issues);
    }
}

#[test]
fn unusable_burner_power_is_reported_even_if_the_generator_would_be_idle() {
    let rt = runtime("zero-output", "", None);
    let review = rt.machine_review_snapshot(P, F).unwrap().inspect().unwrap();
    assert_eq!(review.issues.len(), 1);
    assert!(review.issues[0].diagnostic.message.contains("zero-output"));
    assert!(
        rt.solve(P, F)
            .unwrap_err()
            .to_string()
            .contains("zero-output")
    );
}

#[test]
fn a_whole_replacement_never_repairs_away_an_explicit_inlet() {
    let mut rt = runtime("steam-generator", "steam", Some(165));
    let before = rt.state().read_snapshot();
    for scope in [F, U] {
        for inlet in [
            MechanicAction::Select(SelectionEdit::Fluid("steam".into())),
            MechanicAction::SetTemperature(TemperatureEdit::Input(Some(165.into()))),
        ] {
            let burner = select("new-generator");
            for fields in [vec![inlet.clone(), burner.clone()], vec![burner, inlet]] {
                let id = if scope == F {
                    MechanicId(4)
                } else {
                    MechanicId(5)
                };
                let row = NewMechanic {
                    kind: MechanicKind::Generator,
                    fields,
                };
                let message = AppMessage::edit(
                    P,
                    scope,
                    metatorio_factorio_project::ScopeAction::replace(id, row),
                );
                assert!(rt.dispatch(message).is_err());
                assert!(before.is_current(rt.state()));
            }
        }
    }
}
