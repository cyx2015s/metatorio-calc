//! Changing either half of the machine/medium pair changes the window.
//! The old numerical choices must not silently disappear at expansion.
use super::*;
use metatorio_factorio_model::FactoryId;

fn heating(row: Value) -> Runtime {
    let mut rt = runtime(row);
    let heater = |hi| {
        json!({
            "mode":"heat-fluid-inside", "energy_consumption":"120W",
            "fluid_box":{"filter":"water"}, "maximum_input_temperature":hi,
            "energy_source":{"type":"void"}
        })
    };
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "fluid":{
            "water":{"default_temperature":15,"max_temperature":200,"heat_capacity":"1J"},
            "low":{"default_temperature":15,"max_temperature":80.5,"heat_capacity":"1J"}
        },
        "boiler":{
            "wide":heater(200.),"cool":heater(100.25),
            "narrow":{
                "mode":"heat-fluid-inside","energy_consumption":"120W",
                "fluid_box":{"filter":"water"}, "minimum_input_temperature":25.75,
                "maximum_input_temperature":125.5,"energy_source":{"type":"void"}
            },
            "fixed":{
                "mode":"output-to-separate-pipe","energy_consumption":"120W",
                "fluid_box":{"filter":"water"}, "target_temperature":90.5,
                "output_fluid_box":{"filter":"water"},"energy_source":{"type":"void"}
            }
        },
        "generator":{"open":{
            "fluid_box":{},"maximum_temperature":75,"fluid_usage_per_tick":1./60.,
            "effectivity":1,"burns_fluid":false,"max_power_output":"120W",
            "energy_source":{"type":"electric","usage_priority":"secondary-output"}
        }}
    }))
    .unwrap();
    rt.install_context("game".into(), store).unwrap();
    rt
}

fn select(machine: &str) -> MechanicAction {
    MechanicAction::Select(SelectionEdit::Machine(machine.into()))
}

fn valid(rt: &Runtime, scope: FactoryId) -> bool {
    let store = rt.context_store(P).unwrap();
    let rows = rt.state().read_scope(P, scope).unwrap();
    let fields = local(rows);
    let validation =
        metatorio_factorio_model::validate::configured_components(store, rows.row(0).id, fields);
    let game = GameState::default();
    let physics = metatorio_core::expand::expand_one((), fields, &Context::new(store, &game));
    assert_eq!(
        validation.is_ok(),
        physics.is_some(),
        "{fields:?}: {validation:?}"
    );
    validation.is_ok()
}

#[test]
fn changing_machine_previews_a_conflict_and_preserves_the_explicit_grade_for_repair() {
    let mut rt = heating(
        json!({"type":"boiler","boiler":{"id":"wide","quality":"normal"},
                             "temperature":20,"output_temperature":150}),
    );
    for (scope, id) in [(F, 3), (U, 5)] {
        assert!(valid(&rt, scope));
        let preview = rt
            .state()
            .read_scope(P, scope)
            .unwrap()
            .preview_local_edit(rt.context_store(P).unwrap(), MechanicId(id), select("cool"))
            .unwrap();
        assert!(preview.cleared_fields.is_empty());
        assert!(
            preview
                .issues
                .iter()
                .any(|issue| issue.contains("100.25") && issue.contains("150")),
            "{:?}",
            preview.issues
        );
        rt.dispatch(message(id, select("cool"))).unwrap();
        assert!(!valid(&rt, scope));
        let current = local(rt.state().read_scope(P, scope).unwrap());
        assert_eq!(current.output.unwrap().unwrap().degrees(), 150.);
        // An in-box ceiling is inclusive, the temperature step is strict.
        reject(&mut rt, edit(id, TemperatureEdit::Output(Some(20.into()))));
        rt.dispatch(edit(
            id,
            TemperatureEdit::Output(Some(metatorio_core::Temperature::new(100.25).unwrap())),
        ))
        .unwrap();
        assert!(valid(&rt, scope));
        rt.undo().unwrap();
        assert!(!valid(&rt, scope));
        rt.undo().unwrap();
        assert!(valid(&rt, scope));
    }
}

#[test]
fn a_fixed_outlet_ignores_the_retained_output_control_but_rejects_a_nonpositive_step() {
    let mut rt = heating(
        json!({"type":"boiler","boiler":{"id":"fixed","quality":"normal"},
                             "temperature":20,"output_temperature":5}),
    );
    for (scope, id) in [(F, 3), (U, 5)] {
        assert!(valid(&rt, scope));
        reject(
            &mut rt,
            edit(
                id,
                TemperatureEdit::Input(Some(metatorio_core::Temperature::new(90.5).unwrap())),
            ),
        );
        rt.dispatch(edit(id, TemperatureEdit::Input(Some(90.into()))))
            .unwrap();
        assert!(valid(&rt, scope));
        assert_eq!(
            local(rt.state().read_scope(P, scope).unwrap()).output,
            Some(&Some(5.into()))
        );
    }
}

#[test]
fn a_new_working_fluid_changes_the_window_not_the_turbines_power_rating() {
    let mut rt = heating(
        json!({"type":"generator","generator":{"id":"open","quality":"normal"},
                              "fluid":"water","temperature":110}),
    );
    for (scope, id) in [(F, 3), (U, 5)] {
        assert!(valid(&rt, scope));
        let choose = MechanicAction::Select(SelectionEdit::Fluid("low".into()));
        let preview = rt
            .state()
            .read_scope(P, scope)
            .unwrap()
            .preview_local_edit(rt.context_store(P).unwrap(), MechanicId(id), choose.clone())
            .unwrap();
        assert!(
            preview
                .issues
                .iter()
                .any(|issue| issue.contains("80.5") && issue.contains("110")),
            "{:?}",
            preview.issues
        );
        rt.dispatch(message(id, choose)).unwrap();
        assert!(!valid(&rt, scope));
        reject(&mut rt, edit(id, TemperatureEdit::Input(Some(81.into()))));
        rt.dispatch(edit(
            id,
            TemperatureEdit::Input(Some(metatorio_core::Temperature::new(80.5).unwrap())),
        ))
        .unwrap();
        assert!(valid(&rt, scope));
    }
}

#[test]
fn an_unresolved_inlet_can_be_completed_but_an_explicit_bad_preset_rolls_back() {
    let mut rt = heating(json!({"type":"boiler"}));
    for (scope, location) in [(F, None), (U, Some(metatorio_core::Location::space()))] {
        let before = rt.state().read_snapshot();
        let submit = |new: NewMechanic| {
            AppMessage::edit(
                P,
                scope,
                metatorio_factorio_project::ScopeAction::place(new, location.clone()),
            )
        };
        let new = NewMechanic::new(MechanicKind::Boiler).with(select("narrow"));
        let invalid = new
            .clone()
            .with(MechanicAction::SetTemperature(TemperatureEdit::Input(
                Some(20.into()),
            )));
        assert!(rt.dispatch(submit(invalid)).is_err());
        assert!(before.is_current(rt.state()));
        let id = rt.dispatch(submit(new)).unwrap().created.mechanics[0];
        let validate = |rt: &Runtime| {
            let rows = rt.state().read_scope(P, scope).unwrap();
            metatorio_factorio_model::validate::configured_components(
                rt.context_store(P).unwrap(),
                id,
                rows.row(rows.index(id).unwrap()).content,
            )
        };
        let error = validate(&rt).unwrap_err().to_string();
        assert!(error.contains("25.75") && error.contains("15"), "{error}");
        let input = TemperatureEdit::Input(Some(metatorio_core::Temperature::new(25.75).unwrap()));
        rt.dispatch(AppMessage::edit(
            P,
            scope,
            ScopeAction::Mechanic {
                mechanic: id,
                action: MechanicAction::SetTemperature(input),
            },
        ))
        .unwrap();
        validate(&rt).unwrap();
    }
}

#[test]
fn a_device_and_selected_medium_share_controls_between_live_rows_and_ipc() {
    use metatorio_factorio_catalog::prototype::{DeviceControls, EditorTarget};
    let rt = heating(
        json!({"type":"generator","generator":{"id":"open","quality":"normal"},"fluid":"low"}),
    );
    let store = rt.context_store(P).unwrap();
    let inspect = |kind, name: &str, fluid: Option<&str>| {
        let target = EditorTarget::Device {
            kind,
            fluid: fluid.map(str::to_owned),
        };
        target.facts(store, name).unwrap().controls.unwrap()
    };
    let open = |id| inspect(MechanicKind::Generator, "open", id);
    assert!(open(None).working.is_none());
    let water = open(Some("water")).working.unwrap();
    assert_eq!(
        water.grades.map(metatorio_core::Temperature::degrees),
        [15., 200.]
    );
    let low = open(Some("low"));
    assert_eq!(low.working.unwrap().grades[1].degrees(), 80.5);
    for scope in [F, U] {
        let row = local(rt.state().read_scope(P, scope).unwrap());
        assert_eq!(json!(DeviceControls::for_row(store, row)), json!(low));
    }
    let fixed = inspect(MechanicKind::Boiler, "fixed", None)
        .working
        .unwrap();
    assert_eq!(fixed.separate.unwrap().degrees(), 90.5);
    let narrow = inspect(MechanicKind::Boiler, "narrow", None)
        .working
        .unwrap();
    assert_eq!(narrow.default_input.unwrap().degrees(), 15.);
    assert_eq!(narrow.grades[0].degrees(), 25.75);
}
