use super::*;
use metatorio_core::{Fuel, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use serde_json::json;

fn item(id: &str, quality: &str) -> Fuel {
    Fuel::Item {
        item: IdWithQuality::new(id, quality),
    }
}

fn install(runtime: &mut Runtime, dump: serde_json::Value) {
    runtime
        .install_context("test".into(), PrototypeStore::load(&dump).unwrap())
        .unwrap();
    runtime.set_active_context(Some("test".into()));
}

fn committed(runtime: &Runtime, scope: Scope, index: usize) -> Option<&Fuel> {
    let rows = runtime
        .state()
        .read_scope(scope.project, scope.target)
        .unwrap();
    let ReadContent::Local(row) = rows.row(index).content else {
        panic!()
    };
    row.references().fuel
}

fn apply(ui: &mut Frame, runtime: &mut Runtime, expected: AppMessage) {
    let Some(Intent::Apply { message, base }) = ui.action.take() else {
        panic!("no guarded fuel edit")
    };
    assert_eq!(message, expected);
    assert!(runtime.dispatch_checked(&base, message).unwrap().changed);
}

#[test]
fn inactive_fuels_can_be_cleared_and_restored_in_either_scope_even_offline() {
    let project = ProjectId(1);
    let old = item("coal", "retired");
    for (scope, id) in [
        (Scope::new(project, FactoryId(2)), MechanicId(11)),
        (Scope::new(project, UniverseId(21)), MechanicId(23)),
    ] {
        for online in [false, true] {
            let mut r = Runtime::from_document(scenario::demo()).unwrap();
            let edit = |fuel| scope.edit(id, MechanicAction::SetFuel(fuel));
            r.dispatch(edit(Some(old.clone()))).unwrap();
            if online {
                install(
                    &mut r,
                    json!({
                        "quality":{"normal":{}},
                        "item":{"coal":{"fuel_value":"4MJ","fuel_categories":["chemical"]}},
                        "furnace":{"electric-furnace":{"energy_source":{"type":"electric"}}}
                    }),
                );
            }
            let mut ui = Frame::new(&r);
            ui.editor.select(scope);
            ui.click("iron-plate");
            let frame = ui.events(vec![]);
            assert!(text(&frame, "retired").is_some());
            assert_eq!(committed(&r, scope, 1), Some(&old));
            assert!(!ui.editor.has_draft());
            ui.click("恢复自动");
            apply(&mut ui, &mut r, edit(None));
            assert_eq!(committed(&r, scope, 1), None);
            r.undo().unwrap();
            assert_eq!(committed(&r, scope, 1), Some(&old));
            r.redo().unwrap();
            assert_eq!(committed(&r, scope, 1), None);
        }
    }
}

#[test]
fn burner_quality_draft_cannot_overwrite_another_writer() {
    let scope = Scope::new(ProjectId(1), FactoryId(2));
    let mut r = Runtime::from_document(scenario::demo()).unwrap();
    install(
        &mut r,
        json!({
            "quality":{"normal":{"next":"rare","order":"a"},"rare":{"level":2,"order":"b"}},
            "item":{
                "coal":{"fuel_value":"4MJ","fuel_categories":["chemical"]},
                "wood":{"fuel_value":"2MJ","fuel_categories":["chemical"]},
                "cell":{"fuel_value":"6MJ","fuel_categories":["chemical"],"burnt_result":"ash"}
            },
            "boiler":{"boiler":{"energy_source":{"type":"burner","fuel_categories":["chemical"]}}}
        }),
    );
    let mut ui = Frame::new(&r);
    ui.click("coal");
    assert!(text(&ui.events(vec![]), "cell").is_none());
    ui.click("wood");
    ui.click("normal");
    ui.click("rare");
    assert!(ui.editor.has_draft());
    assert_eq!(committed(&r, scope, 0), Some(&item("coal", "normal")));
    ui.click("应用燃料");
    let edit = |fuel| scope.edit(MechanicId(10), MechanicAction::SetFuel(fuel));
    apply(&mut ui, &mut r, edit(Some(item("wood", "rare"))));
    assert_eq!(committed(&r, scope, 0), Some(&item("wood", "rare")));
    let mut ui = Frame::new(&r);
    ui.click("wood");
    ui.click("coal");
    assert!(ui.editor.has_draft());
    r.dispatch(edit(None)).unwrap();
    ui.view = View::capture(&r);
    ui.click("应用燃料");
    assert!(ui.action.is_none());
    assert_eq!(committed(&r, scope, 0), None);
}

#[test]
fn changing_fuel_preserves_both_retired_and_manually_repaired_grades() {
    let scope = Scope::new(ProjectId(1), FactoryId(2));
    let edit = |fuel| scope.edit(MechanicId(10), MechanicAction::SetFuel(Some(fuel)));
    let mut r = Runtime::from_document(scenario::demo()).unwrap();
    let old = item("coal", "retired");
    r.dispatch(edit(old.clone())).unwrap();
    install(
        &mut r,
        json!({
            "quality":{"normal":{"next":"rare"},"rare":{"level":2}},
            "item":{
                "coal":{"fuel_value":"4MJ","fuel_categories":["chemical"]},
                "wood":{"fuel_value":"2MJ","fuel_categories":["chemical"]}
            },
            "boiler":{"boiler":{"energy_source":{"type":"burner","fuel_categories":["chemical"]}}}
        }),
    );
    let mut ui = Frame::new(&r);
    ui.click("coal");
    ui.click("wood");
    ui.click("应用燃料");
    assert!(ui.action.is_none());
    assert_eq!(committed(&r, scope, 0), Some(&old));
    ui.click("retired");
    ui.click("rare");
    ui.click("wood");
    ui.click("coal");
    ui.click("应用燃料");
    apply(&mut ui, &mut r, edit(item("coal", "rare")));
    assert_eq!(committed(&r, scope, 0), Some(&item("coal", "rare")));
}

#[test]
fn a_fluid_switch_clears_the_previous_temperature_only_on_commit() {
    let scope = Scope::new(ProjectId(1), FactoryId(2));
    let mut r = Runtime::from_document(scenario::demo()).unwrap();
    let edit = |id: &str, temperature| {
        scope.edit(
            MechanicId(10),
            MechanicAction::SetFuel(Some(Fuel::Fluid {
                fluid: id.to_owned(),
                temperature,
            })),
        )
    };
    let selected = Some(Temperature::new(215.125).unwrap());
    r.dispatch(edit("steam", selected)).unwrap();
    for burns in [false, true] {
        install(
            &mut r,
            json!({
                "fluid":{
                    "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"2kJ","fuel_value":"1MJ"},
                    "hot":{"default_temperature":15,"max_temperature":500,"heat_capacity":"2kJ","fuel_value":"2MJ"}
                },
                "boiler":{"boiler":{"energy_source":{"type":"fluid","burns_fluid":burns}}}
            }),
        );
        let mut ui = Frame::new(&r);
        let frame = ui.events(vec![]);
        assert!(text(&frame, "燃料温度").is_some());
        if burns {
            // A chemical inlet can be locked even when energy per unit
            // does not depend on temperature. Clear only that lock.
            ui.type_in("215.125", " ");
            ui.events(vec![Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            apply(
                &mut ui,
                &mut r,
                scope.edit(
                    MechanicId(10),
                    MechanicAction::SetTemperature(TemperatureEdit::Fuel(None)),
                ),
            );
            assert_eq!(
                committed(&r, scope, 0),
                Some(&Fuel::Fluid {
                    fluid: "steam".into(),
                    temperature: None
                })
            );
        } else {
            ui.click("steam");
            ui.click("hot");
            assert!(ui.editor.has_draft());
            ui.click("hot");
            ui.click("steam");
            assert!(!ui.editor.has_draft());
            ui.click("steam");
            ui.click("hot");
            ui.click("应用燃料");
            apply(&mut ui, &mut r, edit("hot", None));
        }
        r.undo().unwrap();
        assert_eq!(
            committed(&r, scope, 0),
            Some(&Fuel::Fluid {
                fluid: "steam".into(),
                temperature: selected
            })
        );
    }
}
