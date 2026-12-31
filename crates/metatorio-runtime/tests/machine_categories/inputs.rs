//! An explicitly selected input must be one that the device can use.
use super::*;
use MechanicAction::Select;
use analysis::AnalysisScope::{self, Factory, Universe};
use metatorio_runtime::SelectionEdit;

fn game(row: Value) -> Runtime {
    let mut rt = Runtime::from_document(document(row, true)).unwrap();
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0}},
        "item":{"part":{},"mill":{}},
        "assembling-machine":{"mill":{"crafting_speed":1, "energy_source":{"type":"void"},
            "minable":{"mining_time":0.2,"result":"mill"}}},
        "mining-drill":{
            "drill":{"mining_speed":1,"energy_source":{"type":"void"},"resource_categories":["custom-ore"]},
            "unlisted":{"mining_speed":1,"energy_source":{"type":"void"}}
        },
        "resource":{
            "modded-node":{"category":"custom-ore","minable":{"mining_time":1,"result":"part"}},
            "bare":{"minable":{"mining_time":1,"result":"part"}}
        },
        // A working medium for inside heating must admit a positive step.
        "fluid":{"water":{"default_temperature":15,"max_temperature":100},"steam":{"default_temperature":15,"max_temperature":500}},
        "burner-generator":{"wheel":{"max_power_output":"10MW",
            "burner":{"type":"burner","fuel_inventory_size":1,"fuel_categories":["chemical"]},
            "energy_source":{"type":"electric","usage_priority":"secondary-output"}}},
        "generator":{"engine":{"fluid_box":{"filter":"steam"},"maximum_temperature":500},
            "unfiltered-engine":{"maximum_temperature":500}},
        "boiler":{"heater":{"fluid_box":{"filter":"water"},"energy_source":{"type":"void"},
            "energy_consumption":"1MW","mode":"heat-fluid-inside"}}
    })).unwrap();
    rt.install_context("game".into(), store).unwrap();
    rt
}

fn edit(target: AnalysisScope, action: MechanicAction) -> AppMessage {
    match target {
        Factory(factory) => AppMessage::edit(
            P,
            factory,
            ScopeAction::Mechanic {
                mechanic: MechanicId(4),
                action,
            },
        ),
        Universe(universe) => AppMessage::edit(
            P,
            universe,
            ScopeAction::Mechanic {
                mechanic: MechanicId(5),
                action,
            },
        ),
    }
}

fn replace(target: AnalysisScope, kind: MechanicKind, fields: Vec<MechanicAction>) -> AppMessage {
    let id = MechanicId(if target == Factory(F) { 4 } else { 5 });
    AppMessage::edit(
        P,
        target,
        NewMechanic {
            kind: kind.into(),
            fields,
        }
        .replace(id),
    )
}

#[test]
fn a_conversion_offer_and_a_manual_commit_share_the_same_intrinsic_inputs() {
    use MechanicKind as Kind;
    use validate::{MechanicOptions as Choices, MechanicPicker as Pick};
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "item":{
            "part":{}, "seed":{"plant_result":"tree"}, "egg":{"spoil_ticks":60},
            "bad-time":{"spoil_ticks":0,"spoil_result":"part"},
            "no-energy":{"fuel_categories":["chemical"]}, "no-category":{"fuel_value":"4MJ"},
            "coal":{"fuel_value":"8MJ","fuel_categories":["chemical"]},
            "capsule":{"rocket_launch_products":[{"type":"item","name":"part","amount":1}]}
        },
        "plant":{"tree":{"growth_ticks":60}},
        "fluid":{
            "water":{"default_temperature":15,"max_temperature":100},
            "oil":{"default_temperature":25,"fuel_value":"4MJ","heat_capacity":"0J"}
        }
    }))
    .unwrap();
    let item = |id: &str| Select(SelectionEdit::Item(IdWithQuality::new(id, "rare")));
    for (kind, label, allowed, bad) in [
        (Kind::Plant, "plantable", "seed", "part"),
        (Kind::Spoil, "spoilable", "egg", "bad-time"),
        (Kind::ItemFuel, "fuel", "coal", "no-category"),
        (Kind::ItemLaunch, "launchable", "capsule", "seed"),
        (Kind::FluidFuel, "fluid-fuel", "oil", "water"),
        (Kind::FluidHeat, "fluid-heat", "water", "oil"),
    ] {
        let fluid = matches!(kind, Kind::FluidFuel | Kind::FluidHeat);
        let (field, options, select) = if fluid {
            (
                Pick::Prototype(metatorio_runtime::PrototypeRole::Fluid),
                Choices::Prototype {
                    role: metatorio_runtime::PrototypeRole::Fluid,
                    inherited_name: None,
                    names: vec![allowed.into()],
                },
                Select(SelectionEdit::Fluid(allowed.into())),
            )
        } else {
            (
                Pick::Prototype(metatorio_runtime::PrototypeRole::Item),
                Choices::Prototype {
                    role: metatorio_runtime::PrototypeRole::Item,
                    inherited_name: None,
                    names: vec![allowed.into()],
                },
                item(allowed),
            )
        };
        let tags = if fluid {
            prototype::fluid_tags
        } else {
            prototype::item_tags
        };
        assert!(tags(&store, allowed).iter().any(|t| t == label));
        assert!(!tags(&store, bad).iter().any(|t| t == label));
        let wrong = if fluid {
            Select(SelectionEdit::Fluid(bad.into()))
        } else {
            item(bad)
        };
        // No selected input, launch silo or computed flows are required.
        let blank = serde_json::to_value(kind.default_activity().unwrap()).unwrap();
        let mut rt = Runtime::from_document(document(blank, false)).unwrap();
        rt.install_context("game".into(), store.clone()).unwrap();
        for target in [Factory(F), Universe(U)] {
            let before = rt.state().read_snapshot();
            let scope = before.scope(P, target).unwrap();
            let row = scope.row(0);
            assert!(!row.enabled);
            assert_eq!(
                field.for_content(&store, row.content).unwrap().as_ref(),
                Some(&options)
            );
            assert!(
                scope
                    .preview_local_edit(&store, row.id, wrong.clone())
                    .is_err()
            );
            for msg in [
                edit(target, wrong.clone()),
                replace(target, kind, vec![wrong.clone()]),
            ] {
                let error = rt.dispatch(msg).unwrap_err().to_string();
                assert!(error.contains(bad), "{error}");
                assert!(before.is_current(rt.state()));
            }
            assert!(
                scope
                    .preview_local_edit(&store, row.id, select.clone())
                    .is_ok()
            );
            assert!(rt.dispatch(edit(target, select.clone())).unwrap().changed);
            assert!(!rt.state().read_scope(P, target).unwrap().row(0).enabled);
            rt.undo().unwrap();
            assert_eq!(
                rt.state().read_scope(P, target).unwrap().row(0).local(),
                row.local()
            );
        }
    }
}

fn rejected(
    rt: &mut Runtime,
    target: AnalysisScope,
    kind: MechanicKind,
    name: &str,
    bad: MechanicAction,
    reason: &str,
) {
    let before = rt.state().read_snapshot();
    let machine = Select(SelectionEdit::Machine(name.into()));
    for command in [
        edit(target, bad.clone()),
        replace(target, kind, vec![machine.clone(), bad.clone()]),
        replace(target, kind, vec![bad, machine]),
    ] {
        let err = rt.dispatch(command).unwrap_err().to_string();
        assert!(err.contains(reason), "{err}");
        assert!(before.is_current(rt.state()));
    }
}

fn issues(rt: &Runtime, target: AnalysisScope) -> Vec<MachineIssue> {
    rt.machine_review_snapshot(P, target)
        .unwrap()
        .inspect()
        .unwrap()
        .issues
}

#[test]
fn a_dismantlable_machine_is_not_a_mining_resource() {
    let mining =
        |name| json!({"type":"mining","machine":IdWithQuality::from("drill"),"resource":name});
    for target in [Factory(F), Universe(U)] {
        let mut rt = game(mining("modded-node"));
        assert!(issues(&rt, target).is_empty());
        rejected(
            &mut rt,
            target,
            MechanicKind::Mining,
            "drill",
            Select(SelectionEdit::Resource("mill".into())),
            "mill",
        );
        // A reduced dump can omit both category metadata and the drill's list.
        rt.dispatch(replace(
            target,
            MechanicKind::Mining,
            vec![
                Select(SelectionEdit::Resource("bare".into())),
                Select(SelectionEdit::Machine("unlisted".into())),
            ],
        ))
        .unwrap();
        assert!(issues(&rt, target).is_empty());

        // Loading preserves the bad reference. The user can repair and undo it.
        let mut rt = game(mining("mill"));
        assert_eq!(issues(&rt, target).len(), 1);
        rt.dispatch(edit(
            target,
            Select(SelectionEdit::Resource("modded-node".into())),
        ))
        .unwrap();
        assert!(issues(&rt, target).is_empty());
        rt.undo().unwrap();
        assert_eq!(issues(&rt, target).len(), 1);
    }
}

#[test]
fn explicit_inlets_must_agree_with_device_filters() {
    for (kind, role, machine, right, wrong) in [
        (
            MechanicKind::Generator,
            "generator",
            "engine",
            "steam",
            "water",
        ),
        (MechanicKind::Boiler, "boiler", "heater", "water", "steam"),
    ] {
        for target in [Factory(F), Universe(U)] {
            let mut rt = game(json!({"type":role,(role):IdWithQuality::from(machine)}));
            // An absent fluid uses the device's filter as before.
            assert!(issues(&rt, target).is_empty());
            rejected(
                &mut rt,
                target,
                kind,
                machine,
                Select(SelectionEdit::Fluid(wrong.into())),
                right,
            );
            rt.dispatch(edit(target, Select(SelectionEdit::Fluid(right.into()))))
                .unwrap();
            assert!(issues(&rt, target).is_empty());
        }
    }
}

#[test]
fn switching_devices_keeps_the_explicit_fluid_available_for_repair() {
    for target in [Factory(F), Universe(U)] {
        let mut rt =
            game(json!({"type":"generator","generator":IdWithQuality::from("unfiltered-engine")}));
        rt.dispatch(edit(target, Select(SelectionEdit::Fluid("water".into()))))
            .unwrap();
        assert!(issues(&rt, target).is_empty());
        rt.dispatch(edit(
            target,
            Select(SelectionEdit::Machine("engine".into())),
        ))
        .unwrap();
        let scope = rt.state().read_scope(P, target).unwrap();
        assert_eq!(scope.row(0).local().unwrap().fluid.unwrap(), "water");
        assert_eq!(issues(&rt, target).len(), 1);
        rt.dispatch(edit(target, Select(SelectionEdit::Fluid("steam".into()))))
            .unwrap();
        assert!(issues(&rt, target).is_empty());
        rt.undo().unwrap();
        assert_eq!(issues(&rt, target).len(), 1);
    }
}

#[test]
fn changing_work_keeps_a_manual_pair_but_never_guesses_a_new_machine_from_missing_categories() {
    let output = json!([{"type":"item","name":"part","amount":1}]);
    let raw = json!({
        "item":{"part":{}},
        "module":{"gain":{"category":"boost","effect":{"speed":0.2}}},
        "recipe":{"first":{"results":output},"second":{"results":output}},
        "assembling-machine":{
            "legacy":{"crafting_speed":2,"module_slots":1,"allowed_effects":["speed"],"energy_source":{"type":"void"}},
            "fixed":{"crafting_speed":1,"fixed_recipe":"first","energy_source":{"type":"void"}},
            "mill":{"crafting_speed":1,"crafting_categories":["crafting"],"energy_source":{"type":"void"}}
        },
        "resource":{
            "first":{"category":"hard","minable":{"mining_time":1,"result":"part"}},
            "second":{"minable":{"mining_time":1,"result":"part"}}
        },
        "mining-drill":{
            "unlisted":{"mining_speed":1,"module_slots":1,"energy_source":{"type":"void"}},
            "hard-only":{"mining_speed":1,"resource_categories":["hard"],"energy_source":{"type":"void"}},
            "drill":{"mining_speed":1,"resource_categories":["basic-solid"],"energy_source":{"type":"void"}}
        }
    });
    for target in [Factory(F), Universe(U)] {
        for (action, manual, incompatible, replacement) in [
            (
                MechanicAction::Select(SelectionEdit::Recipe("second".into())),
                "legacy",
                "fixed",
                "mill",
            ),
            (
                Select(SelectionEdit::Resource("second".into())),
                "unlisted",
                "hard-only",
                "drill",
            ),
        ] {
            for machine in [manual, incompatible, "removed", ""] {
                let mut row = if matches!(action, Select(SelectionEdit::Resource(_))) {
                    json!({"type":"mining","resource":"first","machine":IdWithQuality::from(machine)})
                } else {
                    recipe(machine, "first")
                };
                if machine == manual {
                    row["module_config"] = json!({"modules":[IdWithQuality::from("gain")]});
                }
                let mut doc = document(row, true);
                // A manually compatible host is not automatically eligible, even when preferred.
                doc.projects[0].planning.machine_preferences = vec![manual.into()];
                let mut rt = Runtime::from_document(doc).unwrap();
                rt.install_context("game".into(), PrototypeStore::load(&raw).unwrap())
                    .unwrap();
                let before = rt.state().read_snapshot();
                let original = before.scope(P, target).unwrap().row(0).local().unwrap();
                rt.dispatch(edit(target, action.clone())).unwrap();
                let row = rt
                    .state()
                    .read_scope(P, target)
                    .unwrap()
                    .row(0)
                    .local()
                    .unwrap();
                let expected = if machine == manual {
                    manual
                } else {
                    replacement
                };
                assert_eq!(row.machine.unwrap().id, expected, "{target:?} {machine}");
                assert_eq!(
                    row.recipe.map(|r| &r.id).or(row.resource).unwrap(),
                    "second"
                );
                assert_eq!(row.modules, original.modules);
                assert!(issues(&rt, target).is_empty());
                rt.undo().unwrap();
                assert_eq!(
                    rt.state().read_scope(P, target).unwrap().row(0).local(),
                    Some(original)
                );
            }
        }
    }
}

#[test]
fn generator_preview_sees_the_fields_which_will_disappear() {
    let mut rt = game(
        json!({"type":"generator","generator":IdWithQuality::from("engine"),"fluid":"steam","temperature":500}),
    );
    for target in [Factory(F), Universe(U)] {
        let before = rt.state().read_snapshot();
        let scope = before.scope(P, target).unwrap();
        let id = scope.row(0).id;
        let action = Select(SelectionEdit::Machine("wheel".into()));
        let trial = scope
            .preview_local_edit(rt.context_store(P).unwrap(), id, action.clone())
            .unwrap();
        assert_eq!(trial.cleared_fields, ["工作流体", "输入温度"]);
        assert!(trial.issues.is_empty(), "{trial:?}");
        assert!(before.is_current(rt.state()));
        rt.dispatch(edit(target, action)).unwrap();
        let after = rt
            .state()
            .read_scope(P, target)
            .unwrap()
            .row(0)
            .local()
            .unwrap();
        assert_eq!(after.machine, trial.machine.as_ref());
        assert_eq!(after.input, Some(&None));
        assert_eq!(after.fluid.map(String::as_str), Some(""));
        rt.undo().unwrap();
        assert_eq!(
            scope.row(0).local(),
            rt.state().read_scope(P, target).unwrap().row(0).local()
        );
    }
}

#[test]
fn uranium_requires_a_drill_with_an_acid_inlet() {
    let store = &*factorio::VANILLA;
    use metatorio_core::DualVar;
    let burner = "burner-mining-drill";
    let row =
        json!({"type":"mining","resource":"uranium-ore","machine":IdWithQuality::from(burner)});
    let mut doc = document(row, true);
    let uranium = DualVar::Item("uranium-ore".into());
    let (factory, universe) = crate::planner::paired(&mut doc.projects[0]);
    factory.targets[0].flow = uranium.clone();
    universe.targets[0].flow.flow = uranium.clone();
    doc.projects[0].planning.machine_preferences =
        vec![burner.into(), "electric-mining-drill".into()];
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("game".into(), store.clone()).unwrap();
    // Loading preserves the old selection, but neither solving nor expanding
    // can turn a fuel inlet into a sulfuric acid inlet.
    check_error(&mut rt, "sulfuric-acid");
    let pick = |name: &str| Select(SelectionEdit::Resource(name.into()));
    for target in [Factory(F), Universe(U)] {
        rt.dispatch(edit(target, pick("iron-ore"))).unwrap();
        let before = rt.state().read_snapshot();
        let scope = before.scope(P, target).unwrap();
        let old = scope.row(0).local().unwrap();
        assert_eq!(old.machine.unwrap().id, burner);
        assert!(
            validate::allowed_machines(store, old)
                .unwrap()
                .iter()
                .any(|id| id == burner)
        );
        let trial = scope
            .preview_local_edit(store, scope.row(0).id, pick("uranium-ore"))
            .unwrap();
        assert_eq!(trial.machine.unwrap().id, "electric-mining-drill");
        assert!(before.is_current(rt.state()));
        rt.dispatch(edit(target, pick("uranium-ore"))).unwrap();
        let ore = rt
            .state()
            .read_scope(P, target)
            .unwrap()
            .row(0)
            .local()
            .unwrap();
        assert_eq!(ore.machine.unwrap().id, "electric-mining-drill");
        assert_eq!(
            validate::allowed_machines(store, ore).unwrap(),
            ["big-mining-drill", "electric-mining-drill"]
        );
        let game = GameState::default();
        let expanded = expand_components([((), ore)], &Context::new(store, &game));
        let flow = &expanded.variables[0].flow;
        // 0.5 mining speed / 2 seconds, 1 unit of acid per ore.
        assert_eq!(flow[&uranium], 0.25);
        let acid = DualVar::Fluid {
            name: "sulfuric-acid".into(),
            temperature: [25.into(); 2],
        };
        assert_eq!(flow[&acid], -0.25);
        let before_rejection = rt.state().checkpoint();
        assert!(
            rt.dispatch(edit(target, Select(SelectionEdit::Machine(burner.into()))))
                .is_err()
        );
        assert_eq!(rt.state().checkpoint(), before_rejection);
        rt.undo().unwrap();
        assert_eq!(
            rt.state().read_scope(P, target).unwrap().row(0).local(),
            Some(old)
        );
    }
}

#[test]
fn changing_ore_can_retool_an_existing_row_in_one_undo_step() {
    use validate::{MechanicOptions as Choices, MechanicPicker as Pick};

    let original = IdWithQuality::new("electric-mining-drill", "rare");
    let installed =
        ["speed-module", "efficiency-module", "speed-module-2"].map(IdWithQuality::from);
    let row = json!({"type":"mining","resource":"iron-ore","machine":original,
        "module_config":{"modules":installed}});
    let mut rt = Runtime::from_document(document(row, true)).unwrap();
    let store = factorio::VANILLA.clone();
    rt.install_context("game".into(), store).unwrap();

    for target in [Factory(F), Universe(U)] {
        let before = rt.state().read_snapshot();
        let ore = before.scope(P, target).unwrap().row(0).local().unwrap();
        let choices = |field: Pick| {
            field
                .options(rt.context_store(P).unwrap(), ore)
                .unwrap()
                .unwrap()
        };
        let Choices::Prototype {
            role: metatorio_runtime::PrototypeRole::Machine,
            names,
            ..
        } = choices(Pick::Prototype(metatorio_runtime::PrototypeRole::Machine))
        else {
            panic!()
        };
        assert!(names.contains(&original.id));
        assert!(!names.iter().any(|name| name == "pumpjack"));
        let Choices::Prototype {
            role: metatorio_runtime::PrototypeRole::Resource,
            names,
            ..
        } = choices(Pick::Prototype(metatorio_runtime::PrototypeRole::Resource))
        else {
            panic!()
        };
        assert!(names.iter().any(|name| name == "crude-oil"), "{names:?}");
        let scope = before.scope(P, target).unwrap();
        let store = rt.context_store(P).unwrap();
        let id = scope.row(0).id;
        let preview = |action| {
            scope.inspect_local_edit(store, id, action, |old, row| {
                assert_eq!(old, ore);
                row.to_activity().unwrap()
            })
        };
        assert!(preview(Select(SelectionEdit::Resource("missing".into()))).is_err());
        assert!(preview(Select(SelectionEdit::Machine("pumpjack".into()))).is_err());
        let expected = preview(Select(SelectionEdit::Resource("crude-oil".into()))).unwrap();
        let plan = scope
            .preview_local_edit(
                store,
                id,
                Select(SelectionEdit::Resource("crude-oil".into())),
            )
            .unwrap();
        assert_eq!(
            plan.machine.as_ref(),
            Some(&IdWithQuality::new("pumpjack", "rare"))
        );
        assert_eq!(plan.removed_modules, 1);
        assert!(
            plan.cleared_fields.is_empty() && plan.issues.is_empty(),
            "{plan:?}"
        );
        assert!(before.is_current(rt.state()));
        assert_eq!(scope.row(0).local(), Some(ore));
        assert_eq!(ore.modules.unwrap().modules, installed);
        assert!(
            rt.dispatch(edit(
                target,
                Select(SelectionEdit::Machine("pumpjack".into()))
            ))
            .is_err()
        );
        rt.dispatch(edit(
            target,
            Select(SelectionEdit::Resource("crude-oil".into())),
        ))
        .unwrap();
        let oil = rt
            .state()
            .read_scope(P, target)
            .unwrap()
            .row(0)
            .local()
            .unwrap();
        assert_eq!(oil, expected.components());
        assert_eq!(oil.machine, Some(&IdWithQuality::new("pumpjack", "rare")));
        assert_eq!(oil.resource.map(String::as_str), Some("crude-oil"));
        assert_eq!(oil.modules.unwrap().modules, installed[..2]);
        rt.undo().unwrap();
        assert_eq!(
            rt.state().read_scope(P, target).unwrap().row(0).local(),
            Some(ore)
        );
        assert_eq!(ore.modules.unwrap().modules, installed);
    }

    // The catalog also contains an old drill with no category information.
    // It is not evidence for retooling a known-incompatible current drill.
    let rt = game(
        json!({"type":"mining","machine":IdWithQuality::from("drill"),"resource":"modded-node"}),
    );
    assert_eq!(
        Pick::Prototype(metatorio_runtime::PrototypeRole::Resource)
            .options(rt.context_store(P).unwrap(), first_row(&rt))
            .unwrap(),
        Some(Choices::Prototype {
            role: metatorio_runtime::PrototypeRole::Resource,
            inherited_name: None,
            names: vec!["modded-node".into()]
        })
    );
}

#[test]
fn explicit_pin_and_device_default_are_distinct_and_only_a_valid_default_can_be_restored() {
    use metatorio_runtime::PrototypeRole::{Fluid, Machine};
    use validate::{MechanicOptions, MechanicPicker};
    for target in [Factory(F), Universe(U)] {
        let mut rt = game(json!({"type":"generator","generator":IdWithQuality::from("engine")}));
        let inspect = |rt: &Runtime| {
            let row = rt
                .state()
                .read_scope(P, target)
                .unwrap()
                .row(0)
                .local()
                .unwrap();
            row.fluid.unwrap().clone()
        };
        assert_eq!(inspect(&rt), "");
        rt.dispatch(edit(target, Select(SelectionEdit::Fluid("steam".into()))))
            .unwrap();
        let rows = rt.state().read_scope(P, target).unwrap();
        let row = rows.row(0);
        let store = rt.context_store(P).unwrap();
        let options = MechanicPicker::Prototype(Fluid)
            .for_content(store, row.content)
            .unwrap();
        assert!(
            matches!(options, Some(MechanicOptions::Prototype { role: Fluid, inherited_name: Some(ref name), .. }) if name == "steam")
        );
        let reset = MechanicAction::Inherit(Fluid);
        let trial = rows
            .preview_local_edit(store, row.id, reset.clone())
            .unwrap();
        assert!(trial.changed && trial.cleared_fields.is_empty() && trial.issues.is_empty());
        assert_eq!(inspect(&rt), "steam");
        assert!(
            rt.dispatch(edit(target, MechanicAction::Inherit(Machine)))
                .is_err()
        );
        assert!(
            rt.dispatch(edit(target, Select(SelectionEdit::Fluid(String::new()))))
                .is_err()
        );
        rt.dispatch(edit(target, reset.clone())).unwrap();
        assert_eq!(inspect(&rt), "");
        rt.undo().unwrap();
        assert_eq!(inspect(&rt), "steam");
        rt.redo().unwrap();
        assert_eq!(inspect(&rt), "");
        rt.dispatch(edit(
            target,
            Select(SelectionEdit::Machine("unfiltered-engine".into())),
        ))
        .unwrap();
        rt.dispatch(edit(target, Select(SelectionEdit::Fluid("water".into()))))
            .unwrap();
        assert!(rt.dispatch(edit(target, reset)).is_err());
        assert_eq!(inspect(&rt), "water");
    }
}

#[test]
fn a_working_fluid_picker_preserves_the_heat_grade_until_the_user_resets_it() {
    use metatorio_runtime::PrototypeRole::Fluid;
    use validate::MechanicPicker;
    for target in [Factory(F), Universe(U)] {
        let mut rt = game(json!({"type":"fluid-heat","fluid":"steam","temperature":165}));
        let offered = |rt: &Runtime| {
            let row = rt.state().read_scope(P, target).unwrap().row(0);
            let store = rt.context_store(P).unwrap();
            let Some(validate::MechanicOptions::Prototype { names, .. }) =
                MechanicPicker::Prototype(Fluid)
                    .for_content(store, row.content)
                    .unwrap()
            else {
                panic!("missing fluid options")
            };
            names
        };
        assert_eq!(offered(&rt), ["steam"]);
        let water = Select(SelectionEdit::Fluid("water".into()));
        assert!(rt.dispatch(edit(target, water.clone())).is_err());
        assert!(
            rt.dispatch(edit(target, MechanicAction::Inherit(Fluid)))
                .is_err()
        );
        rt.dispatch(edit(
            target,
            MechanicAction::SetTemperature(TemperatureEdit::Input(None)),
        ))
        .unwrap();
        assert_eq!(offered(&rt), ["steam", "water"]);
        rt.dispatch(edit(target, water)).unwrap();
    }
}
