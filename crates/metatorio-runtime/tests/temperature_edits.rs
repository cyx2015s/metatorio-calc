//! Editing contracts shared by the desktop and MCP dispatchers.
use metatorio_core::{Context, DualVar, GameState, Mechanic, expand::expand};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::*;
use metatorio_runtime::{
    analysis::AnalysisScope,
    state::read::{ReadContent, ReadScope, ReadSnapshot},
};
use serde_json::{Value, json};

fn runtime(mechanic: Value) -> Runtime {
    Runtime::from_document(initial_document(mechanic)).unwrap()
}

fn initial_document(mechanic: Value) -> AppDocument {
    serde_json::from_value(json!({
        "projects": [{"id": 1, "context_id": "game",
            "factories": [{"id": 2, "mechanics": [{"id": 3, "mechanic": mechanic}]}],
            "universes": [{"id": 4, "mechanics": [
                {"id": 5, "mechanic": {"type": "local", "location": {"kind":"space"}, "mechanic": mechanic}},
                {"id": 6, "mechanic": {"type": "orbital-drop", "location": {"kind":"planet","name":"nauvis"}}}
            ]}]
        }]
    })).unwrap()
}

fn message(id: u64, action: MechanicAction) -> AppMessage {
    let mechanic = MechanicId(id);
    if id == 3 {
        AppMessage::Factory {
            project: ProjectId(1),
            factory: FactoryId(2),
            action: FactoryAction::Mechanic { mechanic, action },
        }
    } else {
        AppMessage::Universe {
            project: ProjectId(1),
            universe: UniverseId(4),
            action: UniverseAction::Mechanic { mechanic, action },
        }
    }
}

fn edit(id: u64, edit: TemperatureEdit) -> AppMessage {
    message(id, MechanicAction::SetTemperature(edit))
}

const P: ProjectId = ProjectId(1);
const FACTORY: AnalysisScope = AnalysisScope::Factory(FactoryId(2));
const UNIVERSE: AnalysisScope = AnalysisScope::Universe(UniverseId(4));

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
            let (ReadContent::OrbitalDrop(a), ReadContent::OrbitalDrop(b)) =
                (live.row(1).content, saved.row(1).content)
            else {
                panic!("expected an orbital drop")
            };
            assert_eq!(live.row(1).location, saved.row(1).location);
            assert_eq!(a, b);
        }
    }
}
fn reject(runtime: &mut Runtime, message: AppMessage) {
    let before = runtime.state.read_snapshot();
    let history = runtime.state.history_status();
    let dirty = runtime.state.dirty_projects.clone();
    assert!(runtime.dispatch(message).is_err());
    assert!(before.is_current(&runtime.state));
    assert_rows(&runtime.state, &before);
    assert_eq!(runtime.state.history_status(), history);
    assert_eq!(runtime.state.dirty_projects, dirty);
}

#[test]
fn serialized_input_field_is_present_exactly_for_editable_inputs_even_when_null() {
    for kind in MechanicKind::ALL {
        let mut m = kind.default_mechanic().unwrap();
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
fn original_protocol_and_capability_edits_have_identical_effects_in_both_scopes() {
    use TemperatureEdit::*;
    for (kind, operation, value, change) in [
        ("fluid-heat", "set-temperature", json!(70), Input(Some(70))),
        ("generator", "set-temperature", json!(500), Input(Some(500))),
        (
            "fusion-generator",
            "set-temperature",
            json!(4000000),
            Input(Some(4000000)),
        ),
        ("boiler", "set-temperature", json!(0), Input(Some(0))),
        (
            "boiler",
            "set-output-temperature",
            json!(165),
            Output(Some(165)),
        ),
        (
            "boiler",
            "set-heat-temperature",
            json!(5000.01),
            Heat(Some(5000.01)),
        ),
        (
            "boiler",
            "set-fuel-temperature",
            json!(165),
            Fuel(Some(165)),
        ),
        (
            "recipe",
            "set-fuel-temperature",
            json!(165),
            Fuel(Some(165)),
        ),
        (
            "mining",
            "set-fuel-temperature",
            json!(165),
            Fuel(Some(165)),
        ),
    ] {
        let m = json!({"type": kind, "fuel":{"kind":"fluid","fluid":"steam"}});
        let old = serde_json::from_value::<MechanicAction>(json!({
            (kind): {(operation): {"temperature":value}}
        }))
        .unwrap();
        for id in [3, 5] {
            let mut legacy = runtime(m.clone());
            let mut current = runtime(m.clone());
            let before = current.state.read_snapshot();
            let expected = legacy.dispatch(message(id, old.clone())).unwrap();
            let request = edit(id, change);
            let wire = serde_json::to_string(&request).unwrap();
            let result = current
                .dispatch(serde_json::from_str(&wire).unwrap())
                .unwrap();
            assert!(result.changed, "{kind} {operation}");
            assert_eq!(expected, result);
            let after = current.state.read_snapshot();
            // The wire protocols must export exactly the same project.
            assert_eq!(
                legacy.state.read_snapshot().export_document(),
                after.export_document()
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
                .dispatch(AppMessage::History(HistoryAction::Undo))
                .unwrap();
            assert_rows(&current.state, &before);
            current
                .dispatch(AppMessage::History(HistoryAction::Redo))
                .unwrap();
            assert_rows(&current.state, &after);
            let reset = match change {
                Input(_) => Input(None),
                Output(_) => Output(None),
                Fuel(_) => Fuel(None),
                Heat(_) => Heat(None),
            };
            current.dispatch(edit(id, reset)).unwrap();
            assert_rows(&current.state, &before);
        }
    }
}

#[test]
fn unsupported_fields_invalid_numbers_and_wrong_legacy_tags_are_atomic() {
    for invalid in [
        json!({}),
        json!({"input":1.5}),
        json!({"input":2147483648_i64}),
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
        reject(
            &mut rt,
            message(
                5,
                MechanicAction::Boiler(BoilerMechanicAction::SetHeatTemperature {
                    temperature: Some(bad),
                }),
            ),
        );
    }
    reject(&mut rt, edit(5, TemperatureEdit::Fuel(Some(300))));
    reject(&mut rt, edit(6, TemperatureEdit::Input(None)));
    reject(&mut rt, edit(999, TemperatureEdit::Input(Some(10))));
    reject(
        &mut rt,
        message(
            3,
            MechanicAction::Generator(GeneratorMechanicAction::SetTemperature {
                temperature: Some(123),
            }),
        ),
    );
    let legacy = MechanicAction::Boiler(BoilerMechanicAction::SetFuelTemperature {
        temperature: Some(200),
    });
    assert!(!rt.dispatch(message(3, legacy)).unwrap().changed);
    let mut rt = runtime(json!({"type":"fluid-fuel","fluid":"oil"}));
    reject(&mut rt, edit(3, TemperatureEdit::Input(Some(165))));
    let mut rt = runtime(json!({"type":"fusion-reactor","fuel":{"kind":"fluid","fluid":"steam"}}));
    reject(&mut rt, edit(3, TemperatureEdit::Fuel(Some(165))));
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
    rt.install_context("game".into(), exchanger());
    rt.install_context("other".into(), electric());
    rt.set_active_context(Some("other".into()));
    for id in [3, 5] {
        reject(&mut rt, edit(id, TemperatureEdit::Output(Some(500))));
        reject(&mut rt, edit(id, TemperatureEdit::Heat(Some(4999.75))));
        assert!(
            rt.dispatch(edit(id, TemperatureEdit::Heat(Some(4999.76))))
                .unwrap()
                .changed
        );
    }
    let first = rt.state.read_snapshot();
    rt.install_context("game".into(), electric());
    for id in [3, 5] {
        reject(&mut rt, edit(id, TemperatureEdit::Heat(Some(5001.))));
        assert!(
            rt.dispatch(edit(id, TemperatureEdit::Output(Some(500))))
                .unwrap()
                .changed
        );
    }
    rt.state.undo().unwrap();
    rt.state.undo().unwrap();
    assert_rows(&rt.state, &first);
    let document = rt.state.read_snapshot().export_document();
    let saved: AppDocument =
        serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(saved, first.export_document());
    rt.state.import_projects(&saved).unwrap();
    let copy = rt.state.project_rows().nth(1).unwrap();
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
fn legacy_boiler_controls_obey_the_current_device_in_both_scopes() {
    use BoilerMechanicAction::{SetHeatTemperature, SetOutputTemperature};
    let mut rt = runtime(json!({"type":"boiler","boiler":{"id":"test","quality":"normal"}}));
    rt.install_context(
        "game".into(),
        PrototypeStore::load(&json!({"boiler":{"test":{
            "mode":"output-to-separate-pipe",
            "energy_source":{"type":"heat","min_working_temperature":4999.75}
        }}}))
        .unwrap(),
    );
    for id in [3, 5] {
        let legacy = |action| message(id, MechanicAction::Boiler(action));
        reject(
            &mut rt,
            legacy(SetOutputTemperature {
                temperature: Some(500),
            }),
        );
        for invalid in [100., 4999.75] {
            reject(
                &mut rt,
                legacy(SetHeatTemperature {
                    temperature: Some(invalid),
                }),
            );
        }
        assert!(
            rt.dispatch(legacy(SetHeatTemperature {
                temperature: Some(4999.76)
            }))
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
        let before = rt.state.read_snapshot();
        for (source, allowed) in [
            (json!({"type":"fluid"}), true),
            (json!({"type":"fluid","fluid_box":{"filter":"steam"}}), true),
            (
                json!({"type":"fluid","fluid_box":{"filter":"water"}}),
                false,
            ),
            (json!({"type":"fluid","burns_fluid":true}), false),
            (json!({"type":"burner"}), false),
            (json!({"type":"electric"}), false),
        ] {
            let data = json!({(group):{"device":{"energy_source":source}}});
            rt.install_context("game".into(), PrototypeStore::load(&data).unwrap());
            for id in [3, 5] {
                let set = edit(id, TemperatureEdit::Fuel(Some(115)));
                if allowed {
                    assert!(rt.dispatch(set).unwrap().changed, "{data}");
                    assert!(
                        rt.dispatch(edit(id, TemperatureEdit::Fuel(None)))
                            .unwrap()
                            .changed
                    );
                    assert_rows(&rt.state, &before);
                } else {
                    reject(&mut rt, set);
                    if kind != "reactor" {
                        let old = serde_json::from_value(json!({
                            (kind): {"set-fuel-temperature": {"temperature":115}}
                        }))
                        .unwrap();
                        reject(&mut rt, message(id, old));
                    }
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
    initial_document(json!({
        "type":"reactor","reactor":{"id":"r","quality":"normal"},
        "neighbours":0,"fuel":{"kind":"fluid","fluid":"steam"}
    }))
}

fn thermal_reactor(document: AppDocument) -> Runtime {
    let mut rt = Runtime::from_document(document).unwrap();
    rt.install_context("game".into(), reactor_store(false));
    rt
}

#[test]
fn a_fluid_powered_reactor_uses_the_same_fuel_edit_in_actual_expansion() {
    let mut rt = thermal_reactor(thermal_reactor_document());
    let game = GameState::default();
    for (t, rate) in [(115, 10.), (215, 5.)] {
        rt.dispatch(edit(3, TemperatureEdit::Fuel(Some(t))))
            .unwrap();
        let components = local(rt.state.read_scope(P, FACTORY).unwrap());
        assert_eq!(components.kind, MechanicKind::Reactor);
        let m = components.to_mechanic().unwrap();
        let ctx = Context::new(rt.context_store(ProjectId(1)).unwrap(), &game);
        let result = expand([(0, &m)], &ctx);
        let flow = &result.variables[0].flow;
        let input = DualVar::Fluid {
            name: "steam".into(),
            temperature: [t, t],
        };
        assert!((flow[&input] + rate).abs() < 1e-9);
        assert!((flow[&DualVar::heat_at(1000.)] - 1_000_000.).abs() < 1e-6);
    }
    rt.install_context("game".into(), reactor_store(true));
    reject(&mut rt, edit(3, TemperatureEdit::Fuel(Some(315))));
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
        let factory = &mut p.factories[0];
        factory.strict_source = true;
        factory.targets.push(FlowTarget {
            id: TargetId(7),
            flow: DualVar::heat_at(1000.),
            amount: 1e6,
        });
        let input = DualVar::Fluid {
            name: "steam".into(),
            temperature: [115; 2],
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
                mechanic: Mechanic::FluidHeat(metatorio_core::FluidHeatMechanic {
                    fluid: "steam".to_string(),
                    temperature: Some(115),
                }),
            });
        }
        let mut rt = thermal_reactor(doc);
        if explicit {
            rt.dispatch(edit(3, TemperatureEdit::Fuel(Some(115))))
                .unwrap();
        } else {
            rt.dispatch(message(
                3,
                MechanicAction::Reactor(ReactorMechanicAction::SetFuel { fuel: None }),
            ))
            .unwrap();
        }
        let result = rt.solve_factory(ProjectId(1), FactoryId(2)).unwrap();
        match &result.status {
            SolveStatus::Solved { flows, .. } if feasible => {
                let rate = flows.iter().find(|f| f.flow == input).unwrap().amount;
                assert!((rate + 10.).abs() < 1e-8, "unexpected steam flow {rate}");
            }
            SolveStatus::NotSolved { .. } if !feasible => {}
            unexpected => panic!(
                "explicit={explicit}, converter={converter}, supply={supply}: {unexpected:?}"
            ),
        }
    }
}
