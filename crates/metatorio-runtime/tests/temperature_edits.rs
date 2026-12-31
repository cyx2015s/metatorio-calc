//! Editing contracts shared by the desktop and MCP dispatchers.
#[path = "support/edit_project.rs"]
mod edit_project;
use edit_project::{F, P};
use metatorio_core::{
    Context, DualVar, Fuel, GameState, LocalActivity, LocatedMechanic, Location, ReactorMechanic,
    expand::expand_components,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::*;
use metatorio_runtime::{
    analysis::AnalysisScope,
    state::read::{ReadContent, ReadScope, ReadSnapshot},
};
use serde_json::{Value, json};

const U: UniverseId = UniverseId(4);
const FACTORY: AnalysisScope = AnalysisScope::Factory(F);
const UNIVERSE: AnalysisScope = AnalysisScope::Universe(U);

fn runtime(mechanic: Value) -> Runtime {
    let activity = serde_json::from_value(mechanic).unwrap();
    Runtime::from_document(initial_document(activity)).unwrap()
}

fn initial_document(activity: LocalActivity) -> AppDocument {
    let rows = [([MechanicId(3), MechanicId(5)], activity)];
    let mut project = edit_project::project("game", U, rows);
    project
        .universes_mut()
        .next()
        .unwrap()
        .mechanics
        .push(UniverseMechanicEntry {
            id: MechanicId(6),
            enabled: true,
            mechanic: LocatedMechanic::Cargo(
                Transport::OrbitalDrop.at(&Location::planet("nauvis"), Default::default()),
            ),
        });
    AppDocument::from_projects(vec![project])
}

fn message(id: u64, action: MechanicAction) -> AppMessage {
    AppMessage::edit(
        P,
        if id == 3 { FACTORY } else { UNIVERSE },
        ScopeAction::Mechanic {
            mechanic: MechanicId(id),
            action,
        },
    )
}

fn edit(id: u64, edit: TemperatureEdit) -> AppMessage {
    message(id, MechanicAction::SetTemperature(edit))
}

fn local(scope: ReadScope<'_>) -> metatorio_core::mechanic::MechanicComponents<'_> {
    let ReadContent::Local(components) = scope.row(0).content else {
        panic!("expected a local machine")
    };
    components
}

fn assert_rows(state: &RuntimeState, expected: &ReadSnapshot) {
    for scope in [FACTORY, UNIVERSE] {
        let live = state.read_scope(P, scope).unwrap();
        let saved = expected.scope(P, scope).unwrap();
        assert_eq!(live.len(), saved.len());
        assert_eq!(live.row_entity(0), saved.row_entity(0));
        assert_eq!(local(live), local(saved));
        if scope == UNIVERSE {
            let (
                ReadContent::Cargo(metatorio_core::Transport::OrbitalDrop, a),
                ReadContent::Cargo(metatorio_core::Transport::OrbitalDrop, b),
            ) = (live.row(1).content, saved.row(1).content)
            else {
                panic!("expected an orbital drop")
            };
            assert_eq!(live.row(1).location, saved.row(1).location);
            assert_eq!(a, b);
        }
    }
}
fn reject(runtime: &mut Runtime, message: AppMessage) {
    let before = runtime.state().read_snapshot();
    let history = runtime.state().history_status();
    let dirty = runtime.state().dirty_projects().clone();
    assert!(runtime.dispatch(message).is_err());
    assert!(before.is_current(runtime.state()));
    assert_rows(runtime.state(), &before);
    assert_eq!(runtime.state().history_status(), history);
    assert_eq!(runtime.state().dirty_projects(), &dirty);
}

#[test]
fn serialized_input_field_is_present_exactly_for_editable_inputs_even_when_null() {
    for kind in MechanicKind::ALL {
        let mut m = kind.default_activity().unwrap();
        let wire = serde_json::to_value(&m).unwrap();
        let fields = m.temperature_fields_mut(None);
        assert_eq!(
            wire.get("temperature").is_some(),
            fields.input.is_some(),
            "{kind:?}"
        );
        assert_eq!(
            wire.get("output_temperature").is_some(),
            fields.output.is_some(),
            "{kind:?}"
        );
    }
}

#[test]
fn temperature_roles_match_independent_file_values_in_both_scopes() {
    use TemperatureEdit::*;
    for (kind, field, value, change) in [
        (
            "generator",
            "input",
            json!(19.9999),
            Input(metatorio_core::Temperature::new(19.9999)),
        ),
        (
            "boiler",
            "output",
            json!(0.01),
            Output(metatorio_core::Temperature::new(0.01)),
        ),
        (
            "mining",
            "fuel",
            json!(-0.25),
            Fuel(metatorio_core::Temperature::new(-0.25)),
        ),
        ("fluid-heat", "input", json!(70), Input(Some(70.into()))),
        ("generator", "input", json!(500), Input(Some(500.into()))),
        (
            "fusion-generator",
            "input",
            json!(4000000),
            Input(Some(4000000.into())),
        ),
        ("boiler", "input", json!(0), Input(Some(0.into()))),
        ("boiler", "output", json!(165), Output(Some(165.into()))),
        ("boiler", "heat", json!(5000.01), Heat(Some(5000.01))),
        ("boiler", "fuel", json!(165), Fuel(Some(165.into()))),
        ("recipe", "fuel", json!(165), Fuel(Some(165.into()))),
        ("mining", "fuel", json!(165), Fuel(Some(165.into()))),
    ] {
        let m = json!({"type": kind, "fuel":{"kind":"fluid","fluid":"steam"}});
        let mut expected = m.clone();
        match field {
            "input" => expected["temperature"] = value.clone(),
            "output" => expected["output_temperature"] = value.clone(),
            "heat" => expected["heat_temperature"] = value.clone(),
            "fuel" => expected["fuel"]["temperature"] = value.clone(),
            _ => unreachable!(),
        }
        let expected: LocalActivity = serde_json::from_value(expected).unwrap();
        assert_eq!(
            serde_json::to_value(MechanicAction::SetTemperature(change)).unwrap(),
            json!({"set-temperature":{(field):value}})
        );
        for id in [3, 5] {
            let mut current = runtime(m.clone());
            let before = current.state().read_snapshot();
            let request = edit(id, change);
            let wire = serde_json::to_string(&request).unwrap();
            let result = current
                .dispatch(serde_json::from_str(&wire).unwrap())
                .unwrap();
            assert!(result.changed, "{kind} {field}");
            let after = current.state().read_snapshot();
            let target = if id == 3 { FACTORY } else { UNIVERSE };
            let mut file = before.export_document();
            let project = &mut file.projects[0];
            if id == 3 {
                project.factories_mut().next().unwrap().mechanics[0].mechanic = expected.clone();
            } else {
                let LocatedMechanic::Local(row) =
                    &mut project.universes_mut().next().unwrap().mechanics[0].mechanic
                else {
                    unreachable!()
                };
                row.mechanic = expected.clone();
            }
            assert_eq!(file, after.export_document());
            assert_eq!(
                local(after.scope(P, target).unwrap()),
                expected.components()
            );
            for scope in [FACTORY, UNIVERSE] {
                let saved = before.scope(P, scope).unwrap();
                let next = after.scope(P, scope).unwrap();
                assert_eq!(next.row_entity(0), saved.row_entity(0));
                let expected = if next.row_id(0) == Some(MechanicId(id)) {
                    result.revision
                } else {
                    0
                };
                assert_eq!(next.mechanic_version(next.row(0).id), Some(expected));
            }
            let repeated = current.dispatch(request).unwrap();
            assert!(!repeated.changed);
            assert!(repeated.commands.is_empty());
            assert_eq!(repeated.revision, result.revision);
            current
                .dispatch(AppMessage::History {
                    project: None,
                    action: HistoryAction::Undo,
                })
                .unwrap();
            assert_rows(current.state(), &before);
            current
                .dispatch(AppMessage::History {
                    project: None,
                    action: HistoryAction::Redo,
                })
                .unwrap();
            assert_rows(current.state(), &after);
            let reset = match change {
                Input(_) => Input(None),
                Output(_) => Output(None),
                Fuel(_) => Fuel(None),
                Heat(_) => Heat(None),
            };
            current.dispatch(edit(id, reset)).unwrap();
            assert_rows(current.state(), &before);
        }
    }
}

#[test]
fn unsupported_fields_invalid_numbers_and_wrong_legacy_tags_are_atomic() {
    for invalid in [
        json!({}),
        json!({"input":"1.5"}),
        json!({"input":[123.]}),
        json!({"output":100,"input":90}),
        json!({"other":null}),
    ] {
        assert!(
            serde_json::from_value::<MechanicAction>(json!({"set-temperature": invalid})).is_err()
        );
    }
    let mut rt = runtime(
        json!({"type":"boiler","fuel":{"kind":"item","item":{"id":"coal","quality":"normal"}}}),
    );
    for bad in [15., 14., f64::NAN, f64::INFINITY] {
        reject(&mut rt, edit(3, TemperatureEdit::Heat(Some(bad))));
        // RuntimeState can also be used offline, without preflight validation.
        let mut offline = rt.state().clone();
        let before = offline.read_snapshot();
        assert!(
            offline
                .dispatch(edit(5, TemperatureEdit::Heat(Some(bad))))
                .is_err()
        );
        assert!(before.is_current(&offline));
    }
    reject(&mut rt, edit(5, TemperatureEdit::Fuel(Some(300.into()))));
    reject(&mut rt, edit(6, TemperatureEdit::Input(None)));
    reject(&mut rt, edit(999, TemperatureEdit::Input(Some(10.into()))));
    for old in [
        json!({"generator":{"set-temperature":{"temperature":123}}}),
        json!({"boiler":{"set-fuel-temperature":{"temperature":200}}}),
    ] {
        assert!(serde_json::from_value::<MechanicAction>(old).is_err());
    }
    reject(&mut rt, edit(3, TemperatureEdit::Fuel(Some(200.into()))));
    let mut rt = runtime(json!({"type":"fluid-fuel","fluid":"oil"}));
    reject(&mut rt, edit(3, TemperatureEdit::Input(Some(165.into()))));
    let mut rt = runtime(json!({"type":"fusion-reactor","fuel":{"kind":"fluid","fluid":"steam"}}));
    reject(&mut rt, edit(3, TemperatureEdit::Fuel(Some(165.into()))));
}

#[test]
fn prototype_gates_follow_the_project_after_refresh_and_preserve_history() {
    let mut rt = runtime(json!({"type":"boiler","boiler":{"id":"test","quality":"normal"}}));
    let exchanger = || {
        PrototypeStore::load(&json!({"boiler":{"test":{
            "mode":"output-to-separate-pipe",
            "energy_source":{"type":"heat","min_working_temperature":4999.75}
        }}}))
        .unwrap()
    };
    let electric = || {
        PrototypeStore::load(&json!({"boiler":{"test":{
            "energy_source":{"type":"electric"}
        }}}))
        .unwrap()
    };
    rt.install_context("game".into(), exchanger()).unwrap();
    rt.install_context("other".into(), electric()).unwrap();
    rt.set_active_context(Some("other".into()));
    for id in [3, 5] {
        reject(&mut rt, edit(id, TemperatureEdit::Output(Some(500.into()))));
        reject(&mut rt, edit(id, TemperatureEdit::Heat(Some(4999.75))));
        assert!(
            rt.dispatch(edit(id, TemperatureEdit::Heat(Some(4999.76))))
                .unwrap()
                .changed
        );
    }
    let first = rt.state().read_snapshot();
    rt.install_context("game".into(), electric()).unwrap();
    for id in [3, 5] {
        reject(&mut rt, edit(id, TemperatureEdit::Heat(Some(5001.))));
        assert!(
            rt.dispatch(edit(id, TemperatureEdit::Output(Some(500.into()))))
                .unwrap()
                .changed
        );
    }
    rt.undo().unwrap();
    rt.undo().unwrap();
    assert_rows(rt.state(), &first);
    let document = rt.state().read_snapshot().export_document();
    let saved: AppDocument =
        serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(saved, first.export_document());
    rt.import_projects(saved).unwrap();
    let copy = rt.state().project_rows().nth(1).unwrap();
    for (scope, cloned) in [
        (FACTORY, copy.factories().next().unwrap().1),
        (UNIVERSE, copy.universes().next().unwrap().1),
    ] {
        let source = first.scope(P, scope).unwrap();
        assert_ne!(cloned.row_id(0), source.row_id(0));
        assert_ne!(cloned.row_entity(0), source.row_entity(0));
        assert_eq!(cloned.row(0).location, source.row(0).location);
        assert_eq!(local(cloned), local(source));
    }
}

#[test]
fn boiler_controls_obey_the_current_device_in_both_scopes() {
    let mut rt = runtime(json!({"type":"boiler","boiler":{"id":"test","quality":"normal"}}));
    rt.install_context(
        "game".into(),
        PrototypeStore::load(&json!({"boiler":{"test":{
            "mode":"output-to-separate-pipe",
            "energy_source":{"type":"heat","min_working_temperature":4999.75}
        }}}))
        .unwrap(),
    )
    .unwrap();
    for id in [3, 5] {
        reject(&mut rt, edit(id, TemperatureEdit::Output(Some(500.into()))));
        for invalid in [100., 4999.75] {
            reject(&mut rt, edit(id, TemperatureEdit::Heat(Some(invalid))));
        }
        assert!(
            rt.dispatch(edit(id, TemperatureEdit::Heat(Some(4999.76))))
                .unwrap()
                .changed
        );
        assert!(
            !rt.dispatch(edit(id, TemperatureEdit::Heat(Some(4999.76))))
                .unwrap()
                .changed
        );
    }
}

#[test]
fn fluid_fuel_requires_a_matching_thermal_source_on_each_machine() {
    for (kind, group, field) in [
        ("recipe", "assembling-machine", "machine"),
        ("mining", "mining-drill", "machine"),
        ("boiler", "boiler", "boiler"),
        ("reactor", "reactor", "reactor"),
    ] {
        let mut rt = runtime(json!({
            "type":kind, (field):{"id":"device","quality":"normal"},
            "fuel":{"kind":"fluid","fluid":"steam"}
        }));
        let before = rt.state().read_snapshot();
        for (source, allowed) in [
            (json!({"type":"fluid"}), true),
            (json!({"type":"fluid","fluid_box":{"filter":"steam"}}), true),
            (
                json!({"type":"fluid","fluid_box":{"filter":"water"}}),
                false,
            ),
            (json!({"type":"fluid","burns_fluid":true}), true),
            (json!({"type":"burner"}), false),
            (json!({"type":"electric"}), false),
        ] {
            let data = json!({(group):{"device":{"energy_source":source}}});
            rt.install_context("game".into(), PrototypeStore::load(&data).unwrap())
                .unwrap();
            for id in [3, 5] {
                let set = edit(id, TemperatureEdit::Fuel(Some(115.into())));
                if allowed {
                    assert!(rt.dispatch(set).unwrap().changed, "{data}");
                    assert!(
                        rt.dispatch(edit(id, TemperatureEdit::Fuel(None)))
                            .unwrap()
                            .changed
                    );
                    assert_rows(rt.state(), &before);
                } else {
                    reject(&mut rt, set);
                    reject(&mut rt, edit(id, TemperatureEdit::Fuel(None)));
                }
            }
        }
    }
}

fn reactor_store(burns: bool) -> PrototypeStore {
    PrototypeStore::load(&json!({
        "fluid":{"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"1kJ"}},
        "reactor":{"r":{
            "consumption":"1MW",
            "energy_source":{"type":"fluid","burns_fluid":burns,"fluid_box":{"filter":"steam"}},
            "heat_buffer":{"connections":[{"position":[0,0],"direction":0}],"max_temperature":1000,"specific_heat":"1MJ"}
        }}
    })).unwrap()
}

fn thermal_reactor_document() -> AppDocument {
    initial_document(LocalActivity::reactor(ReactorMechanic {
        reactor: "r".into(),
        neighbours: Some(0),
        fuel: Some(Fuel::Fluid {
            fluid: "steam".into(),
            temperature: None,
        }),
    }))
}

fn thermal_reactor(document: AppDocument) -> Runtime {
    let mut rt = Runtime::from_document(document).unwrap();
    rt.install_context("game".into(), reactor_store(false))
        .unwrap();
    rt
}

#[test]
fn a_fluid_powered_reactor_uses_the_same_fuel_edit_in_actual_expansion() {
    let mut rt = thermal_reactor(thermal_reactor_document());
    let game = GameState::default();
    for (t, rate) in [(115, 10.), (215, 5.)] {
        rt.dispatch(edit(3, TemperatureEdit::Fuel(Some(t.into()))))
            .unwrap();
        let components = local(rt.state().read_scope(P, FACTORY).unwrap());
        assert_eq!(components.kind, MechanicKind::Reactor);
        let ctx = Context::new(rt.context_store(P).unwrap(), &game);
        let result = expand_components([(0, components)], &ctx);
        let flow = &result.variables[0].flow;
        let input = DualVar::Fluid {
            name: "steam".into(),
            temperature: [t.into(); 2],
        };
        assert!((flow[&input] + rate).abs() < 1e-9);
        assert!((flow[&DualVar::heat_at(1000.)] - 1_000_000.).abs() < 1e-6);
    }
    rt.install_context("game".into(), reactor_store(true))
        .unwrap();
    reject(&mut rt, edit(3, TemperatureEdit::Fuel(Some(315.into()))));
}

#[test]
fn direct_thermal_fuel_requires_just_the_declared_fluid() {
    // An explicit 115 °C fuel already carries 100 kJ per unit. The extra
    // conversion used to be mandatory and doubled consumption to 20/s.
    for (explicit, converter, supply, feasible) in [
        (true, false, true, true),
        (true, true, true, true),
        (true, true, false, false),
        (false, false, true, false),
        (false, true, true, true),
    ] {
        let mut doc = thermal_reactor_document();
        let p = &mut doc.projects[0];
        p.settings.all_accessible = true;
        let factory = p.factories_mut().next().unwrap();
        factory.strict_source = true;
        factory.targets.push(FlowTarget {
            id: TargetId(7),
            flow: DualVar::heat_at(1000.),
            amount: 1e6,
        });
        let input = DualVar::Fluid {
            name: "steam".into(),
            temperature: [115.into(); 2],
        };
        if supply {
            factory.external_inputs.push(ExternalInput {
                id: ExternalInputId(8),
                flow: input.clone(),
                penalty: 1.,
            });
        }
        if converter {
            factory.mechanics.push(MechanicEntry {
                id: MechanicId(9),
                enabled: true,
                mechanic: LocalActivity::fluid_heat(metatorio_core::FluidHeatMechanic {
                    fluid: "steam".to_string(),
                    temperature: Some(115.into()),
                }),
            });
        }
        let mut rt = thermal_reactor(doc);
        if explicit {
            rt.dispatch(edit(3, TemperatureEdit::Fuel(Some(115.into()))))
                .unwrap();
        } else {
            rt.dispatch(message(3, MechanicAction::SetFuel(None)))
                .unwrap();
        }
        let result = rt.solve(P, F).unwrap();
        match &result.status {
            SolveStatus::Solved { flows, .. } if feasible => {
                let rate = flows
                    .iter()
                    .find(|f| f.resource.is_balance(&input))
                    .unwrap()
                    .amount;
                assert!((rate + 10.).abs() < 1e-8, "unexpected steam flow {rate}");
            }
            SolveStatus::NotSolved { .. } if !feasible => {}
            unexpected => panic!(
                "explicit={explicit}, converter={converter}, supply={supply}: {unexpected:?}"
            ),
        }
    }
}

#[path = "temperature_edits/working.rs"]
mod working;
