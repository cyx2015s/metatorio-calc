use super::*;
use metatorio_core::{BeaconConfig, DualVar, LocalActivity, ModuleConfig, expand::expand};
use metatorio_runtime::SelectionEdit;

fn module() -> IdWithQuality {
    IdWithQuality::from("gain")
}

fn beacon(id: &str, used: usize) -> BeaconConfig {
    BeaconConfig {
        beacon: IdWithQuality::from(id),
        modules: vec![(module(), used)],
        count: 1,
        share: 1.,
    }
}

fn config(modules: usize, beacons: Vec<BeaconConfig>) -> ModuleConfig {
    ModuleConfig {
        modules: vec![module(); modules],
        beacons,
    }
}

fn installed(row: Value, modules: ModuleConfig) -> Runtime {
    with_planning(row, modules, |_| {})
}

fn with_planning(
    mut row: Value,
    modules: ModuleConfig,
    configure: impl FnOnce(&mut PlanningPreferences),
) -> Runtime {
    row["module_config"] = json!(modules);
    let mut doc = document(row, true);
    configure(&mut doc.projects[0].planning);
    let mut rt = Runtime::from_document(doc).unwrap();
    let out = json!([{"type":"item","name":"part","amount":1}]);
    let store = PrototypeStore::load(&json!({
        "item":{"part":{}},
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":1,"crafting_machine_module_slots_bonus":1,"beacon_module_slots_bonus":1}},
        "module":{"gain":{"category":"boost","effect":{"speed":1.0}}},
        "recipe":{
            "plain":{"results":out,"energy_required":1},
            "other":{"results":out,"energy_required":1,"allowed_module_categories":["other"]},
            "slow":{"results":out,"energy_required":1,"allow_speed":false}
        },
        "assembling-machine":{
            "free":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":1,"allowed_effects":["speed"],
                "quality_affects_module_slots":true,"energy_source":{"type":"void"}},
            "restricted":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":1,"allowed_effects":["speed"],
                "allowed_module_categories":["other"],"energy_source":{"type":"void"}},
            "override":{"crafting_categories":["crafting"],"crafting_speed":1,"module_slots":1,"allowed_effects":["speed"],
                "quality_affects_module_slots":true,"module_slots_quality_bonus":{"rare":0},"energy_source":{"type":"void"}}
        },
        "beacon":{
            "tower":{"module_slots":1,"allowed_effects":["speed"],"quality_affects_module_slots":true,"distribution_effectivity":1},
            "reserved":{"module_slots":2,"allowed_effects":["speed"],"distribution_effectivity":1,"allowed_module_categories":["other"]},
            "none":{"module_slots":0,"distribution_effectivity":1},
            "legacy":{"energy_usage":"6kW","energy_source":{"type":"electric"},"distribution_effectivity":1}
        },
        "resource":{"ore":{"minable":{"mining_time":1,"result":"part"}}},
        "mining-drill":{"drill":{"resource_categories":["basic-solid"],"mining_speed":1,"module_slots":1,
            "allowed_module_categories":["other"],"energy_source":{"type":"void"}}}
    })).unwrap();
    rt.install_context("game".into(), store).unwrap();
    rt
}

fn set(action: MechanicAction) -> AppMessage {
    AppMessage::edit(
        P,
        F,
        ScopeAction::Mechanic {
            mechanic: MechanicId(4),
            action,
        },
    )
}

#[test]
fn switching_machines_retains_the_module_for_repair_and_undo_without_phantom_speed() {
    let mut rt = installed(recipe("free", "plain"), config(1, vec![]));
    let before = rt.state().read_snapshot();
    assert!(expanded(&rt));
    rt.dispatch(set(MechanicAction::Select(SelectionEdit::Machine(
        IdWithQuality::from("restricted"),
    ))))
    .unwrap();
    let after = first_row(&rt);
    assert_eq!(after.machine.unwrap().id, "restricted");
    assert_eq!(after.modules.unwrap().modules, [module()]);
    assert!(!expanded(&rt));
    assert!(
        rt.solve_factory(P, F)
            .unwrap_err()
            .to_string()
            .contains("gain")
    );
    rt.undo().unwrap();
    assert_eq!(
        rt.state().read_snapshot().export_document(),
        before.export_document()
    );
    assert!(expanded(&rt));
    rt.redo().unwrap();
    let replace = |n| {
        set(MechanicAction::Module(ModuleAction::ReplaceConfig {
            config: config(n, vec![]).into(),
        }))
    };
    rt.dispatch(replace(0)).unwrap();
    assert!(expanded(&rt));
    assert!(rt.dispatch(replace(1)).is_err());
}

#[cfg(feature = "highs")]
#[test]
fn invalid_saved_machine_modules_are_diagnosed_in_both_workspaces_and_preserve_mode() {
    for row in [
        recipe("restricted", "plain"),
        recipe("free", "other"),
        recipe("free", "slow"),
        json!({"type":"mining","machine":IdWithQuality::from("drill"),"resource":"ore"}),
    ] {
        let mut rt = installed(row, config(1, vec![]));
        check_error(&mut rt, "gain");
        preserve_existing(&mut rt);
        let before = rt.state().checkpoint();
        assert!(rt.auto_plan(P, F).unwrap_err().to_string().contains("gain"));
        assert!(
            rt.auto_plan_universe(P, U)
                .unwrap_err()
                .to_string()
                .contains("gain")
        );
        assert_eq!(before, rt.state().checkpoint());
    }
}

#[test]
fn capacities_are_quality_aware_and_towers_cannot_borrow_slots_from_neighbours() {
    let at_rare = |name| {
        let mut row = recipe(name, "plain");
        row["machine"]["quality"] = json!("rare");
        row
    };
    let mut rare_tower = beacon("tower", 2);
    rare_tower.beacon.quality = "rare".into();
    assert!(expanded(&installed(
        at_rare("free"),
        config(2, vec![rare_tower])
    )));
    check_error(
        &mut installed(at_rare("override"), config(2, vec![])),
        "1 槽",
    );
    let with = |towers| installed(recipe("restricted", "plain"), config(0, towers));
    // The towers accept this module. The receiver filters the broadcast
    // without making the stored tower configurations invalid.
    assert!(expanded(&with(vec![
        beacon("tower", 1),
        beacon("tower", 1)
    ])));
    check_error(
        &mut with(vec![beacon("tower", 2), beacon("tower", 0)]),
        "1 槽",
    );
    check_error(&mut with(vec![beacon("reserved", 1)]), "gain");
    assert!(expanded(&with(vec![beacon("reserved", 0)])));
    check_error(&mut with(vec![beacon("none", 1)]), "0 槽");
    let rt = with(vec![beacon("legacy", 1)]);
    let store = rt.context_arc(P).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let expansion = expand_components([((), first_row(&rt))], &ctx);
    let flow = &expansion.variables[0].flow;
    assert_eq!(flow[&DualVar::Item(IdWithQuality::from("part"))], 1.);
    assert_eq!(flow[&DualVar::Electricity], -6000.);
}

#[cfg(feature = "highs")]
#[test]
fn incompatible_preferences_keep_bare_machines_and_valid_alternatives() {
    // The saved preferences include an invalid automatic tower that the editor rejects.
    let mut rt = with_planning(recipe("free", "plain"), config(0, vec![]), |planning| {
        planning.enumerate_modules = vec![module()];
        planning.enumerate_beacons = ["reserved", "tower"]
            .map(|id| AutoBeaconPlan {
                strategy: BeaconLayoutStrategy::Custom,
                module_config: config(0, vec![beacon(id, 1)]),
            })
            .to_vec();
        for (modules, count) in [(2, 8), (1, 0)] {
            let mut tower = beacon("tower", modules);
            tower.count = count;
            planning.enumerate_beacons.push(AutoBeaconPlan {
                strategy: BeaconLayoutStrategy::SingleColumnDense,
                module_config: config(0, vec![tower]),
            });
        }
    });
    {
        let store = rt.context_arc(P).unwrap();
        let picker = |machine, name, tower| {
            let mut row: LocalActivity = serde_json::from_value(recipe(machine, name)).unwrap();
            row.components_mut().modules.unwrap().beacons = vec![beacon("tower", 0)];
            validate::module_options(&store, row.components(), tower)
                .unwrap()
                .unwrap()
                .names
        };
        assert_eq!(picker("free", "plain", None), ["gain"]);
        assert!(picker("free", "other", None).is_empty());
        assert!(picker("restricted", "plain", None).is_empty());
        assert_eq!(picker("free", "other", Some(0)), ["gain"]);
    }
    let candidates = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    let (mut bare, mut legal, mut tower) = (false, false, false);
    for candidate in &candidates {
        let r = candidate.components();
        let Some(recipe) = r.recipe else { continue };
        let modules = r.modules.unwrap();
        if r.machine.unwrap().id == "restricted" || recipe.id != "plain" {
            assert!(modules.modules.is_empty());
            bare = true;
        }
        legal |= !modules.modules.is_empty();
        for b in &modules.beacons {
            assert_eq!(b.beacon.id, "tower");
            tower = true;
        }
    }
    assert!(bare && legal && tower);
    let result = rt.auto_plan(P, F).unwrap();
    assert!(matches!(result.status, SolveStatus::Solved { .. }));
    let notices = result.report.planning_notices.join("\n");
    assert!(notices.contains("方案 3 未参与规划"), "{notices}");
    assert!(!notices.contains("方案 4 未参与规划"), "{notices}");
    assert!(
        result
            .report
            .planning_notices
            .iter()
            .any(|s| s.contains("reserved"))
    );
    let result = rt.auto_plan_universe(P, U).unwrap();
    assert!(matches!(result.status, UniverseSolveStatus::Solved { .. }));
    assert!(
        result
            .report
            .planning_notices
            .iter()
            .any(|s| s.contains("reserved"))
    );
}

/// K2SE admits a specialised speed module while rejecting the ordinary
/// speed module. A check of positive effects alone cannot tell them apart.
pub(super) fn check_core_miner(store: &PrototypeStore) {
    let drill = "se-core-miner-drill";
    let host = LocalActivity::mining(metatorio_core::MiningMechanic {
        machine: drill.into(),
        resource: "se-core-fragment-omni".into(),
        ..Default::default()
    });
    let choices = validate::module_options(store, host.components(), None)
        .unwrap()
        .unwrap()
        .names;
    let game = GameState::default();
    let ctx = Context::new(store, &game);
    for (module, valid) in [("speed-module", false), ("core-miner-module-1", true)] {
        assert_eq!(choices.iter().any(|name| name == module), valid);
        let row = LocalActivity::mining(metatorio_core::MiningMechanic {
            machine: drill.into(),
            resource: "se-core-fragment-omni".into(),
            module_config: ModuleConfig {
                modules: vec![module.into()],
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(!expand([((), &row)], &ctx).variables.is_empty(), valid);
    }
}

fn wrong_types() -> [(ModuleConfig, &'static str); 3] {
    let part = IdWithQuality::from("part");
    let mut bad = beacon("tower", 1);
    bad.modules[0].0 = part.clone();
    [
        (
            ModuleConfig {
                modules: vec![part],
                beacons: vec![],
            },
            "part",
        ),
        (config(0, vec![bad]), "part"),
        (config(0, vec![beacon("free", 1)]), "free"),
    ]
}

#[test]
fn a_known_item_is_not_always_a_module_or_a_known_machine_a_beacon() {
    for (cfg, name) in wrong_types() {
        let mut r = installed(recipe("free", "plain"), cfg);
        let original = r.state().read_snapshot();
        check_error(&mut r, name);
        assert_eq!(
            original.export_document(),
            r.state().read_snapshot().export_document()
        );
        // The archived rows are still editable. An invalid physical choice
        // becomes harmless when the user removes or disables it.
        r.dispatch(set(MechanicAction::Module(ModuleAction::ClearModules)))
            .unwrap();
        assert!(expanded(&r));
        r.undo().unwrap();
        assert_eq!(
            original.export_document(),
            r.state().read_snapshot().export_document()
        );
        r.dispatch(AppMessage::edit(
            P,
            U,
            ScopeAction::MechanicList(metatorio_runtime::MechanicListAction::SetEnabled {
                mechanic: MechanicId(5),
                enabled: false,
            }),
        ))
        .unwrap();
        r.solve_universe(P, U).unwrap();
    }
    // A missing mod is not evidence of a known type mismatch. Zero
    // quantities and absent towers do not contribute to production.
    let mut empty = beacon("tower", 0);
    empty.modules[0].0 = IdWithQuality::from("part");
    let mut off = beacon("free", 1);
    off.count = 0;
    let cfg = ModuleConfig {
        modules: vec![IdWithQuality::from("unknown-module")],
        beacons: vec![empty, off, beacon("unknown-beacon", 1)],
    };
    assert!(expanded(&installed(recipe("free", "plain"), cfg)));
}

#[cfg(feature = "highs")]
#[test]
fn invalid_legacy_tower_types_are_reported_without_removing_bare_candidates() {
    let mut rt = with_planning(recipe("free", "plain"), config(0, vec![]), |p| {
        for (cfg, _) in wrong_types().into_iter().skip(1) {
            p.enumerate_beacons.push(AutoBeaconPlan {
                strategy: BeaconLayoutStrategy::Custom,
                module_config: cfg,
            });
        }
    });
    let candidates = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    assert!(candidates.iter().any(|m| m.kind() == MechanicKind::Recipe));
    assert!(
        candidates
            .iter()
            .filter_map(|m| m.references().modules)
            .all(|m| m.beacons.is_empty())
    );
    let result = rt.auto_plan(P, F).unwrap();
    assert!(matches!(result.status, SolveStatus::Solved { .. }));
    let notices = result.report.planning_notices.join("\n");
    assert!(
        notices.contains("part") && notices.contains("free"),
        "{notices}"
    );
    let result = rt.auto_plan_universe(P, U).unwrap();
    assert!(matches!(result.status, UniverseSolveStatus::Solved { .. }));
    let notices = result.report.planning_notices.join("\n");
    assert!(
        notices.contains("part") && notices.contains("free"),
        "{notices}"
    );
}

#[test]
fn world_picker_uses_the_committed_recipient_and_real_quality_capacity() {
    use validate::{MechanicOptions as Choices, MechanicPicker as Pick, ModuleOptions};
    let mut tower = beacon("tower", 3);
    tower.beacon.quality = "rare".into();
    tower.count = 2;
    let mut row = recipe("override", "plain");
    row["machine"]["quality"] = json!("rare");
    let rt = installed(row, config(1, vec![tower]));
    let store = rt.context_store(P).unwrap();
    for target in [F.into(), U.into()] {
        let row = rt
            .state()
            .read_scope(P, target)
            .unwrap()
            .row(0)
            .local()
            .unwrap();
        assert_eq!(
            Pick::Module.options(store, row).unwrap(),
            Some(Choices::Module(ModuleOptions {
                slots: 1,
                used: 1,
                names: vec!["gain".into()]
            }))
        );
        assert_eq!(
            Pick::BeaconModule { beacon: 0 }
                .options(store, row)
                .unwrap(),
            Some(Choices::Module(ModuleOptions {
                slots: 4,
                used: 3,
                names: vec!["gain".into()]
            }))
        );
        for other in [
            Pick::Prototype(metatorio_runtime::PrototypeRole::Resource),
            Pick::BeaconModule { beacon: 1 },
            Pick::Fuel,
            Pick::Prototype(metatorio_runtime::PrototypeRole::Fluid),
        ] {
            assert!(other.options(store, row).is_err(), "{other:?}");
        }
    }

    let blank = MechanicKind::Recipe.default_activity().unwrap();
    assert_eq!(
        Pick::Module.options(store, blank.components()).unwrap(),
        None
    );
    let other: LocalActivity = serde_json::from_value(recipe("restricted", "plain")).unwrap();
    assert_eq!(
        Pick::Module.options(store, other.components()).unwrap(),
        Some(Choices::Module(ModuleOptions {
            slots: 1,
            used: 0,
            names: vec![]
        }))
    );
    let drill = LocalActivity::mining(metatorio_core::MiningMechanic {
        machine: "drill".into(),
        ..Default::default()
    });
    assert_eq!(
        Pick::Prototype(metatorio_runtime::PrototypeRole::Resource)
            .options(store, drill.components())
            .unwrap(),
        Some(Choices::Prototype {
            role: metatorio_runtime::PrototypeRole::Resource,
            inherited_name: None,
            names: vec!["ore".into()]
        })
    );
}

#[test]
fn world_picker_keeps_a_boilers_working_fluid_separate_from_its_fuel() {
    use validate::{MechanicOptions as Choices, MechanicPicker as Pick};
    let store=PrototypeStore::load(&json!({
        "fluid":{"water":{"default_temperature":15},"oil":{"default_temperature":15,"fuel_value":"1MJ"}},
        "boiler":{
            "b":{"fluid_box":{"filter":"water"},"energy_source":{"type":"fluid","burns_fluid":true,"fluid_box":{"filter":"oil"}}},
            "empty":{"energy_source":{"type":"fluid","burns_fluid":true,"fluid_box":{"filter":"water"}}}
        }
    })).unwrap();
    for (machine, water, oil) in [
        (
            "b",
            Some(Choices::Prototype {
                role: metatorio_runtime::PrototypeRole::Fluid,
                inherited_name: Some("water".into()),
                names: vec!["water".into()],
            }),
            vec!["oil".to_string()],
        ),
        ("empty", None, vec![]),
    ] {
        let boiler = LocalActivity::boiler(metatorio_core::BoilerMechanic {
            boiler: machine.into(),
            ..Default::default()
        });
        assert_eq!(
            Pick::Prototype(metatorio_runtime::PrototypeRole::Fluid)
                .options(&store, boiler.components())
                .unwrap(),
            water
        );
        assert_eq!(
            Pick::Fuel.options(&store, boiler.components()).unwrap(),
            Some(Choices::Fuel {
                inlet: metatorio_runtime::prototype::Inlet::Fluid,
                names: oil
            })
        );
    }
}
