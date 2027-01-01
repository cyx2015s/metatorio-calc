//! Typed edits, old projects and whole-row replacement meet the same burner.
use metatorio_core::mechanic::MechanicKind;
use metatorio_core::{Fuel, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::preset::{MechanicAction, NewMechanic};
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::{ExternalInputId, MechanicId, TargetId};
use metatorio_factorio_project::{AppDocument, AppMessage, ScopeAction, SettingAction, settings};
use metatorio_runtime::*;
use serde_json::json;

#[path = "../../../tests/support/order.rs"]
mod order;
use order::{F, P, U};

fn item(name: &str) -> Fuel {
    Fuel::Item {
        item: IdWithQuality::from(name),
    }
}

fn context() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "item":{"iron-plate":{},"gear":{},
            "coal":{"fuel_category":"chemical","fuel_value":"600J"},
            "cell":{"fuel_category":"chemical","fuel_value":"600J","burnt_result":"spent"},
            "other":{"fuel_categories":["food","nutrients"],"fuel_value":"600J"}},
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1kJ"}},
        "recipe":{"gear":{"energy_required":1,"ingredients":[{"type":"item","name":"iron-plate","amount":1}],"results":[{"type":"item","name":"gear","amount":1}]}},
        "furnace":{"kiln":{"source_inventory_size":1,"result_inventory_size":1,"crafting_categories":["crafting"],"crafting_speed":1,"energy_usage":"600W","energy_source":{"type":"burner"}}}
    })).unwrap()
}

fn fixture(enabled: bool, complete: bool) -> Runtime {
    let recipe = if complete { "gear" } else { "" };
    let machine = json!({"type":"recipe","machine":{"id":"kiln","quality":"normal"},
        "recipe":{"id":recipe,"quality":"normal"},"fuel":item("iron-plate")});
    use metatorio_core::{DualVar, Location};
    let mut project = order::project_at(
        Location::space(),
        "game",
        [([6, 7].map(TargetId), DualVar::item("gear".into()), 1.)],
        [
            (
                [8, 9].map(ExternalInputId),
                DualVar::item("coal".into()),
                1.,
            ),
            (
                [10, 11].map(ExternalInputId),
                DualVar::item("iron-plate".into()),
                1.,
            ),
        ],
    );
    order::add_local(
        &mut project,
        [4, 5].map(MechanicId),
        serde_json::from_value(machine).unwrap(),
        enabled,
    );
    Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap()
}

fn select(fuel: Option<Fuel>, located: bool) -> AppMessage {
    let action = MechanicAction::SetFuel(fuel);
    if located {
        AppMessage::edit(
            P,
            U,
            ScopeAction::Mechanic {
                mechanic: MechanicId(5),
                action,
            },
        )
    } else {
        AppMessage::edit(
            P,
            F,
            ScopeAction::Mechanic {
                mechanic: MechanicId(4),
                action,
            },
        )
    }
}

#[test]
fn invalid_burner_choices_cannot_change_document_history_or_revision() {
    let mut r = fixture(true, true);
    r.install_context("game".into(), context()).unwrap();
    for located in [false, true] {
        r.dispatch(select(None, located)).unwrap();
        for (bad, reason) in [
            (item("iron-plate"), "热值"),
            (item("other"), "类别"),
            (item("cell"), "燃尽"),
            (
                Fuel::Fluid {
                    fluid: "steam".into(),
                    temperature: Some(165.into()),
                },
                "物品",
            ),
        ] {
            let before = r.state().checkpoint();
            let error = r
                .dispatch(select(Some(bad), located))
                .unwrap_err()
                .to_string();
            assert!(error.contains("kiln") && error.contains(reason), "{error}");
            assert_eq!(r.state().checkpoint(), before);
        }
        assert!(
            r.dispatch(select(Some(item("coal")), located))
                .unwrap()
                .changed
        );
    }
    let row = r.state().read_scope(P, F).unwrap().row(0).content;
    let fields = vec![
        MechanicAction::Select(SelectionEdit::Recipe(row.recipe.unwrap().clone())),
        MechanicAction::Select(SelectionEdit::Machine(row.machine.unwrap().clone())),
        MechanicAction::SetFuel(Some(item("iron-plate"))),
    ];
    let before = r.state().checkpoint();
    let error = r
        .dispatch(AppMessage::edit(
            P,
            U,
            metatorio_factorio_project::ScopeAction::replace(
                MechanicId(5),
                NewMechanic {
                    kind: MechanicKind::Recipe,
                    fields,
                },
            ),
        ))
        .unwrap_err();
    assert!(error.to_string().contains("热值"));
    assert_eq!(r.state().checkpoint(), before);
}

#[test]
fn offline_burner_drafts_load_but_active_bad_inputs_cannot_solve_for_free() {
    let mut r = fixture(true, true);
    // An offline editor can maintain an old project without its mod pack.
    r.dispatch(select(None, false)).unwrap();
    r.dispatch(select(Some(item("iron-plate")), false)).unwrap();
    r.install_context("game".into(), context()).unwrap();
    for (id, result) in [
        (4, r.solve(P, F).unwrap_err()),
        (5, r.solve(P, U).unwrap_err()),
    ] {
        let message = result.to_string();
        assert!(
            message.contains("iron-plate")
                && message.contains("kiln")
                && message.contains(&format!("#{id}")),
            "{message}"
        );
    }
    for located in [false, true] {
        r.dispatch(select(Some(item("coal")), located)).unwrap();
    }
    assert!(matches!(
        r.solve(P, F).unwrap().status,
        SolveStatus::Solved { .. }
    ));
    assert!(matches!(
        r.solve(P, U).unwrap().status,
        SolveStatus::Solved { .. }
    ));
}

#[test]
fn disabled_rows_and_unfinished_cards_do_not_turn_into_global_fuel_errors() {
    for (enabled, complete) in [(false, true), (true, false)] {
        let mut r = fixture(enabled, complete);
        r.install_context("game".into(), context()).unwrap();
        assert!(matches!(
            r.solve(P, F).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
        assert!(matches!(
            r.solve(P, U).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
    }
}

#[cfg(feature = "highs")]
#[test]
fn preserving_an_invalid_burner_must_fail_before_writing_any_plan() {
    for located in [false, true] {
        let mut r = fixture(true, true);
        let preserve = |preserve| AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::replace::<settings::fields::PreserveExistingMechanics>(preserve),
        };
        r.dispatch(preserve(true)).unwrap();
        r.install_context("game".into(), context()).unwrap();
        let before = r.state().checkpoint();
        let error = if located {
            r.auto_plan(P, U).unwrap_err()
        } else {
            r.auto_plan(P, F).unwrap_err()
        };
        assert!(error.to_string().contains("iron-plate"), "{error}");
        assert_eq!(
            r.state().revision(),
            before.revision(),
            "error after commit: {error}"
        );
        assert_eq!(r.state().checkpoint(), before);

        // Replacing the old plan is a valid recovery. Coal is actually
        // available and covers the 600 W load through an ItemFuel column.
        r.dispatch(preserve(false)).unwrap();
        if located {
            assert!(matches!(
                r.auto_plan(P, U).unwrap().status,
                SolveStatus::Solved { .. }
            ));
        } else {
            assert!(matches!(
                r.auto_plan(P, F).unwrap().status,
                SolveStatus::Solved { .. }
            ));
        }
    }
}
