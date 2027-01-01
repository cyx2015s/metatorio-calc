//! Apply choices from real egui frames with and without an explicit location.
use super::*;
use metatorio_core::IdWithQuality;
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::SelectionEdit;
use serde_json::{Value, json};

const P: ProjectId = ProjectId(1);
const M: MechanicId = MechanicId(7);

fn game() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "planet":{"nauvis":{},"vulcanus":{}},
        "tile":{"stone":{},"pit":{"destroys_dropped_items":true}},
        "boiler":{"heater":{"fluid_box":{"filter":"water"},"energy_source":{"type":"void"},
            "energy_consumption":"1MW","mode":"heat-fluid-inside"}},
        "burner-generator":{"wheel":{"max_power_output":"10MW",
            "burner":{"type":"burner","fuel_inventory_size":1,"fuel_categories":["chemical"]},
            "energy_source":{"type":"electric","usage_priority":"secondary-output"}}},
        "generator":{"engine":{"fluid_box":{"filter":"water"},"maximum_temperature":500}},
        "solar-panel":{"panel":{"production":"12kW"}},
        "accumulator":{"cell":{}},
        "item":{"payload":{"weight":500,"stack_size":1,"rocket_launch_products":[{"name":"plain","amount":1}]},
                "plain":{"stack_size":100},"first-seed":{"stack_size":50,"plant_result":"tree"},"second-seed":{"plant_result":"tree"}},
        "plant":{"tree":{"growth_ticks":90}},
        "fluid":{"water":{"default_temperature":15},"oil":{"default_temperature":25,"fuel_value":"8MJ"}},
        "recipe":{"plate":{"categories":["pressing"]},"rivet":{"categories":["pressing"]},"wire":{"categories":["drawing"]}},
        "assembling-machine":{
            "press":{"crafting_categories":["pressing"],"crafting_speed":1,"module_slots":3},
            "stamper":{"crafting_categories":["pressing"],"crafting_speed":2},
            "drawer":{"crafting_categories":["drawing"],"crafting_speed":1,"module_slots":1}
        },
        "resource":{"ore":{"category":"solid"},"petroleum":{"category":"liquid"},"rock":{"category":"deep"}},
        "mining-drill":{"drill":{"resource_categories":["solid"]},"pump":{"resource_categories":["liquid"]}}
    })).unwrap()
}

fn authored(rows: impl IntoIterator<Item = (FactoryId, PlanColumn)>) -> AppDocument {
    AppDocument::from_projects(vec![ProjectDocument {
        id: P,
        context_id: Some("demo".into()),
        scopes: rows
            .into_iter()
            .map(|(id, mechanic)| FactoryDocument {
                id,
                mechanics: std::iter::once(ProductionEntry {
                    id: M,
                    enabled: true,
                    mechanic,
                })
                .collect(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }])
}

fn configured(rows: impl IntoIterator<Item = (FactoryId, PlanColumn)>) -> Runtime {
    let mut rt = Runtime::from_document(authored(rows)).unwrap();
    rt.install_context("demo".into(), game()).unwrap();
    rt
}

fn paired(mechanic: Value) -> Runtime {
    let activity: LocalActivity = serde_json::from_value(mechanic).unwrap();
    configured([
        (FactoryId(2), activity.clone().into()),
        (
            FactoryId(3),
            PlanColumn::placed(activity, Some(metatorio_core::Location::planet("nauvis"))),
        ),
    ])
}

fn press() -> Runtime {
    paired(
        json!({"type":"recipe","machine":IdWithQuality::from("press"),"recipe":IdWithQuality::from("plate")}),
    )
}

fn apply(frame: &mut Frame, rt: &mut Runtime, expected: AppMessage) {
    let Some(Intent::Apply { message, base }) = frame.action.take() else {
        panic!("no guarded production edit")
    };
    assert_eq!(message, expected);
    assert!(rt.dispatch_checked(&base, message).unwrap().changed);
}

fn visible(frame: &mut Frame, label: &str) -> bool {
    text(&frame.events(vec![]), label).is_some()
}

fn towers() -> Runtime {
    let mut rt = paired(json!({
        "type":"recipe", "machine":IdWithQuality::from("stamper"), "recipe":IdWithQuality::from("plate"),
        "module_config":{"modules":[], "beacons":[{
            "beacon":IdWithQuality::from("wide"), "modules":[[IdWithQuality::from("gain"),2]],
            "count":1, "share":1.25
        }]}
    }));
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2,"beacon_module_slots_bonus":1}},
        "planet":{"nauvis":{}},
        "recipe":{"plate":{"categories":["pressing"]}},
        "assembling-machine":{"stamper":{"crafting_categories":["pressing"],"crafting_speed":1,"allowed_effects":["speed"]}},
        "module":{"gain":{"category":"boost","effect":{"speed":1.0}}},
        "beacon":{
            "wide":{"module_slots":2,"allowed_effects":["speed"],"distribution_effectivity":1},
            "slim":{"module_slots":1,"allowed_effects":["speed"],"quality_affects_module_slots":true,"distribution_effectivity":1}
        }
    })).unwrap();
    rt.install_context("demo".into(), store).unwrap();
    rt
}

#[test]
fn tower_pairs_keep_installed_modules_and_are_bound_to_the_originating_frame() {
    for scope in [Scope::new(P, FactoryId(2)), Scope::new(P, FactoryId(3))] {
        let mut rt = towers();
        let mut frame = Frame::new(&rt);
        frame.editor.select(scope);
        frame.click("更换塔");
        assert!(!visible(&mut frame, "换为 slim · normal"));
        frame.click("换为 slim · rare");
        let value = IdWithQuality::new("slim", "rare");
        apply(
            &mut frame,
            &mut rt,
            scope.edit(
                M,
                MechanicAction::Module(ModuleAction::SetBeacon {
                    beacon: 0,
                    value: value.clone(),
                }),
            ),
        );
        let rows = rt.state().read_scope(P, scope.target).unwrap();
        let saved = &rows.row(0).content.modules.unwrap().beacons[0];
        assert_eq!(saved.beacon, value);
        assert_eq!(saved.share, 1.25);
        assert_eq!(saved.modules, [(IdWithQuality::from("gain"), 2)]);

        rt.undo().unwrap();
        let mut frame = Frame::new(&rt);
        frame.editor.select(scope);
        frame.click("添加插件塔");
        assert!(visible(&mut frame, "添加 slim · normal"));
        // Identical tower bodies can represent independent groups.
        assert!(visible(&mut frame, "添加 wide · normal"));
        rt.remove_context("demo");
        frame.view = View::capture(&rt);
        assert!(visible(&mut frame, "工程已变更，旧草稿不能直接提交。"));
        assert!(!visible(&mut frame, "添加 wide · normal"));
        assert!(frame.action.is_none());
    }
}

#[test]
fn tower_groups_edit_numbers_and_can_be_repaired_without_the_catalogue() {
    let scope = Scope::new(P, FactoryId(3));
    let mut rt = towers();
    let mut frame = Frame::new(&rt);
    frame.editor.select(scope);
    frame.click("共享比例 1.25");
    frame.type_in("1.25", "2.5");
    frame.click("应用");
    apply(
        &mut frame,
        &mut rt,
        scope.edit(
            M,
            MechanicAction::Module(ModuleAction::SetBeaconShare {
                beacon: 0,
                share: 2.5,
            }),
        ),
    );

    rt.remove_context("demo");
    for (label, expected) in [
        (
            "移除插件",
            ModuleAction::RemoveBeaconModule {
                beacon: 0,
                module: 0,
            },
        ),
        ("移除塔组", ModuleAction::RemoveBeacon { beacon: 0 }),
    ] {
        let mut frame = Frame::new(&rt);
        frame.editor.select(scope);
        assert!(visible(&mut frame, "1. wide · normal"));
        assert!(!visible(&mut frame, "添加插件塔"));
        frame.click(label);
        apply(
            &mut frame,
            &mut rt,
            scope.edit(M, MechanicAction::Module(expected)),
        );
    }
    let rows = rt.state().read_scope(P, scope.target).unwrap();
    assert!(rows.row(0).content.modules.unwrap().beacons.is_empty());
}

#[test]
fn adding_a_tower_or_a_module_never_overwrites_the_existing_group() {
    let mut rt = towers();
    let scope = Scope::new(P, FactoryId(2));
    let mut frame = Frame::new(&rt);
    frame.click("添加塔内插件");
    frame.click("选择插件");
    frame.click("gain");
    frame.click("normal");
    frame.click("rare");
    frame.click("添加塔内插件");
    let module = IdWithQuality::new("gain", "rare");
    apply(
        &mut frame,
        &mut rt,
        scope.edit(
            M,
            MechanicAction::Module(ModuleAction::AddBeaconModule {
                beacon: 0,
                module: module.clone(),
            }),
        ),
    );
    let mut frame = Frame::new(&rt);
    frame.click("添加插件塔");
    frame.click("添加 wide · normal");
    apply(
        &mut frame,
        &mut rt,
        scope.edit(
            M,
            MechanicAction::Module(ModuleAction::AddBeacon {
                beacon: "wide".into(),
            }),
        ),
    );
    let rows = rt.state().read_scope(P, scope.target).unwrap();
    let towers = &rows.row(0).content.modules.unwrap().beacons;
    assert_eq!(towers.len(), 2);
    assert_eq!(
        towers[0].modules,
        [(IdWithQuality::from("gain"), 2), (module, 0)]
    );
    assert!(towers[1].modules.is_empty());
}

#[test]
fn conversion_inputs_use_world_roles_and_preserve_the_selected_seed_grade() {
    for scope in [Scope::new(P, FactoryId(2)), Scope::new(P, FactoryId(3))] {
        for (row, open, rejected, choice, edit) in [
            (
                json!({"type":"plant","seed":IdWithQuality::new("first-seed","rare")}),
                "选择种子",
                "plain",
                "second-seed",
                MechanicAction::Select(SelectionEdit::Item(IdWithQuality::new(
                    "second-seed",
                    "rare",
                ))),
            ),
            (
                json!({"type":"fluid-fuel","fluid":""}),
                "选择热值流体（燃料）",
                "water",
                "oil",
                MechanicAction::Select(SelectionEdit::Fluid("oil".into())),
            ),
        ] {
            let mut rt = paired(row);
            let before = rt.state().read_snapshot();
            let mut f = Frame::new(&rt);
            f.editor.select(scope);
            f.events(vec![]);
            f.click(open);
            assert!(!visible(&mut f, rejected));
            f.click(choice);
            assert!(f.action.is_none());
            assert!(before.is_current(rt.state()));
            f.click("应用选择");
            apply(&mut f, &mut rt, scope.edit(M, edit));
            rt.undo().unwrap();
            assert_eq!(
                rt.state()
                    .read_scope(P, scope.target)
                    .unwrap()
                    .row(0)
                    .content,
                before.scope(P, scope.target).unwrap().row(0).content
            );
        }
    }
}

#[test]
fn changing_work_and_quality_is_one_guarded_step_in_either_scope() {
    for scope in [Scope::new(P, FactoryId(2)), Scope::new(P, FactoryId(3))] {
        for mining in [false, true] {
            let mut rt = if mining {
                paired(
                    json!({"type":"mining","machine":IdWithQuality::new("drill","rare"),"resource":"ore"}),
                )
            } else {
                press()
            };
            let before = rt.state().read_snapshot();
            let mut f = Frame::new(&rt);
            f.editor.select(scope);
            f.events(vec![]);
            let (button, choice) = if mining {
                ("选择资源", "petroleum")
            } else {
                ("选择配方", "wire")
            };
            f.click(button);
            assert!(f.editor.has_draft());
            if mining {
                assert!(
                    !visible(&mut f, "rock"),
                    "no automatic drill for this resource"
                );
            } else {
                f.click("rare");
            }
            f.type_in("搜索原型名", &choice[..2].to_uppercase());
            assert!(visible(&mut f, "匹配 1 项"));
            f.click(choice);
            let forecast = if mining {
                "换用 pump · rare"
            } else {
                "换用 drawer · normal"
            };
            assert!(visible(&mut f, forecast));
            assert!(f.action.is_none());
            f.click("应用选择");
            let edit = if mining {
                MechanicAction::Select(SelectionEdit::Resource(choice.into()))
            } else {
                MechanicAction::Select(SelectionEdit::Recipe(IdWithQuality::new(choice, "rare")))
            };
            apply(&mut f, &mut rt, scope.edit(M, edit));
            let row = rt.state().read_scope(P, scope.target).unwrap().row(0);
            assert_eq!(
                row.location,
                before.scope(P, scope.target).unwrap().row(0).location
            );
            assert_eq!(
                row.content.machine.unwrap().id,
                if mining { "pump" } else { "drawer" }
            );
            rt.undo().unwrap();
            assert_eq!(
                rt.state().read_snapshot().export_document(),
                before.export_document()
            );
        }
    }
}

#[test]
fn manual_machine_picker_uses_the_opening_row_and_catalog_generation() {
    let here = Scope::new(P, FactoryId(2));
    let there = Scope::new(P, FactoryId(3));
    for stale in [false, true] {
        let mut rt = press();
        let mut f = Frame::new(&rt);
        f.click("选择机器");
        assert!(!visible(&mut f, "drawer"));
        f.click("stamper");
        assert!(visible(&mut f, "换用 stamper · normal"));
        f.click("rare");
        assert!(visible(&mut f, "换用 stamper · rare"));
        if stale {
            // No visible change to any name or to the document revision.
            rt.install_context("demo".into(), game()).unwrap();
        } else {
            rt.dispatch(there.toggle(M, false)).unwrap();
        }
        f.view = View::capture(&rt);
        if stale {
            assert!(visible(&mut f, "工程已变更，旧草稿不能直接提交。"));
            f.click("放弃草稿");
            assert!(!f.editor.has_draft());
            assert!(f.action.is_none());
        } else {
            f.click("应用选择");
            apply(
                &mut f,
                &mut rt,
                here.edit(
                    M,
                    MechanicAction::Select(SelectionEdit::Machine(IdWithQuality::new(
                        "stamper", "rare",
                    ))),
                ),
            );
        }
    }
}

#[test]
fn a_missing_grade_requires_an_explicit_choice_even_if_only_normal_exists() {
    let mut rt = paired(
        json!({"type":"recipe","recipe":IdWithQuality::from("plate"),"machine":IdWithQuality::new("press","removed")}),
    );
    rt.install_context(
        "demo".into(),
        PrototypeStore::load(&json!({
            "recipe":{"plate":{}},"assembling-machine":{"press":{"crafting_speed":1}}
        }))
        .unwrap(),
    )
    .unwrap();
    let mut f = Frame::new(&rt);
    f.click("选择机器");
    f.click("应用选择");
    assert!(f.action.is_none());
    f.click("normal");
    f.click("应用选择");
    apply(
        &mut f,
        &mut rt,
        Scope::new(P, FactoryId(2)).edit(
            M,
            MechanicAction::Select(SelectionEdit::Machine("press".into())),
        ),
    );
}

#[test]
fn replacing_a_module_name_preserves_a_retired_grade_until_explicit_repair() {
    let mut rt = paired(json!({
        "type":"recipe","machine":IdWithQuality::from("press"),
        "recipe":IdWithQuality::from("plate"),
        "module_config":{"modules":[IdWithQuality::new("legacy","retired")]}
    }));
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"next":"rare"},"rare":{"level":2}},
        "recipe":{"plate":{"categories":["pressing"]}},
        "assembling-machine":{"press":{"crafting_categories":["pressing"],"crafting_speed":1,"module_slots":1,"allowed_effects":["speed"]}},
        "module":{"gain":{"category":"boost","effect":{"speed":1}}}
    })).unwrap();
    rt.install_context("demo".into(), store).unwrap();
    let mut f = Frame::new(&rt);
    f.click("legacy");
    f.click("gain");
    f.click("应用插件");
    assert!(f.action.is_none());
    f.click("retired");
    f.click("rare");
    f.click("应用插件");
    let set = ModuleAction::SetModuleSlot {
        slot: 0,
        module: Some(IdWithQuality::new("gain", "rare")),
    };
    apply(
        &mut f,
        &mut rt,
        Scope::new(P, FactoryId(2)).edit(M, MechanicAction::Module(set)),
    );
}

#[test]
fn an_installed_module_can_be_removed_without_its_machine_or_catalogue() {
    fn installed(rt: &Runtime, scope: Scope) -> &[IdWithQuality] {
        let rows = rt.state().read_scope(P, scope.target).unwrap();
        &rows.row(0).content.modules.unwrap().modules
    }

    let factory = Scope::new(P, FactoryId(2));
    let remote_scope = Scope::new(P, FactoryId(3));
    let modules = [IdWithQuality::new("retired", "rare"), "spare".into()];
    for (scope, other) in [(factory, remote_scope), (remote_scope, factory)] {
        for offline in [true, false] {
            let mut rt = paired(json!({
                "type":"recipe","machine":IdWithQuality::from("press"),
                "recipe":IdWithQuality::from("plate"),"module_config":{"modules":modules}
            }));
            if offline {
                rt.remove_context("demo");
            } else {
                rt.install_context("demo".into(), PrototypeStore::load(&json!({})).unwrap())
                    .unwrap();
            }
            let mut f = Frame::new(&rt);
            f.editor.select(scope);
            f.events(vec![]);
            f.click("retired");
            f.click("空槽");
            assert!(f.editor.has_draft());
            assert_eq!(installed(&rt, scope), modules);
            f.click("应用插件");
            let clear = ModuleAction::SetModuleSlot {
                slot: 0,
                module: None,
            };
            apply(
                &mut f,
                &mut rt,
                scope.edit(M, MechanicAction::Module(clear)),
            );
            assert_eq!(installed(&rt, scope), &modules[1..]);
            assert_eq!(installed(&rt, other), modules);
            rt.undo().unwrap();
            assert_eq!(installed(&rt, scope), modules);
            rt.redo().unwrap();
            assert_eq!(installed(&rt, scope), &modules[1..]);
        }
    }
}

#[test]
fn retooling_previews_module_loss_and_resets_it_when_the_choice_changes() {
    let mut rt = paired(
        json!({"type":"recipe","machine":IdWithQuality::from("press"),
        "recipe":IdWithQuality::from("plate"),
        "module_config":{"modules":(["a","b","c"].map(IdWithQuality::from))}}),
    );
    let before = rt.state().read_snapshot();
    let mut f = Frame::new(&rt);
    f.click("选择配方");
    f.click("wire");
    assert!(visible(&mut f, "将移除末尾 2 个插件"));
    f.click("rivet");
    assert!(!visible(&mut f, "将移除末尾 2 个插件"));
    assert!(before.is_current(rt.state()));
    f.click("wire");
    f.click("应用选择");
    let scope = Scope::new(P, FactoryId(2));
    apply(
        &mut f,
        &mut rt,
        scope.edit(
            M,
            MechanicAction::Select(SelectionEdit::Recipe("wire".into())),
        ),
    );
    let row = rt
        .state()
        .read_scope(P, scope.target)
        .unwrap()
        .row(0)
        .content;
    assert_eq!(row.modules.unwrap().modules, [IdWithQuality::from("a")]);
    rt.undo().unwrap();
    assert_eq!(
        rt.state().read_snapshot().export_document(),
        before.export_document()
    );
}

#[test]
fn machine_and_auxiliary_controls_are_independent() {
    let scope = Scope::new(P, FactoryId(2));
    for (row, button, sibling, pick, reject, action) in [
        (
            json!({"type":"boiler","boiler":IdWithQuality::from("retired"),"fluid":"water"}),
            "选择锅炉",
            "选择流体",
            "heater",
            "engine",
            MechanicAction::Select(SelectionEdit::Machine("heater".into())),
        ),
        (
            json!({"type":"solar","solar_panel":IdWithQuality::from("panel")}),
            "选择蓄电器",
            "选择太阳能板",
            "cell",
            "engine",
            MechanicAction::Select(SelectionEdit::Accumulator("cell".into())),
        ),
        (
            json!({"type":"tile-dispose","item":IdWithQuality::from("plain")}),
            "选择可销毁物品的地格",
            "选择物品",
            "pit",
            "stone",
            MechanicAction::Select(SelectionEdit::Tile("pit".into())),
        ),
    ] {
        let mut rt = paired(row);
        let mut f = Frame::new(&rt);
        assert!(visible(&mut f, sibling));
        f.click(button);
        assert!(!visible(&mut f, reject));
        f.click(pick);
        f.click("应用选择");
        apply(&mut f, &mut rt, scope.edit(M, action));
    }
}

#[test]
fn switching_generator_rebinds_fluid_and_temperature_without_losing_the_machine_picker() {
    let scope = Scope::new(P, FactoryId(3));
    let mut rt = paired(
        json!({"type":"generator","generator":IdWithQuality::from("wheel"),
        "fluid":"oil","temperature":87}),
    );
    let mut f = Frame::new(&rt);
    f.editor.select(scope);
    f.events(vec![]);
    assert!(!visible(&mut f, "选择流体"));
    assert!(!visible(&mut f, "输入温度"));
    f.click("选择发电机");
    assert!(!visible(&mut f, "heater"));
    f.click("engine");
    f.click("应用选择");
    apply(
        &mut f,
        &mut rt,
        scope.edit(
            M,
            MechanicAction::Select(SelectionEdit::Machine("engine".into())),
        ),
    );
    let mut f = Frame::new(&rt);
    f.editor.select(scope);
    f.events(vec![]);
    assert!(visible(&mut f, "输入温度"));
    f.click("选择流体");
    // The saved value remains visible until the user chooses a repair.
    assert!(visible(&mut f, "当前原型不可用，请重选。"));
    assert!(visible(&mut f, "匹配 1 项"));
    f.click("应用选择");
    assert!(f.action.is_none());
    f.click("water");
    f.click("应用选择");
    apply(
        &mut f,
        &mut rt,
        scope.edit(
            M,
            MechanicAction::Select(SelectionEdit::Fluid("water".into())),
        ),
    );
}

#[test]
fn route_editor_changes_the_actual_host_and_preserves_the_selected_item_grade() {
    use metatorio_core::{
        Location, ProcessMechanic,
        process::{orbital_drop, orbital_export},
    };
    let scope = Scope::new(P, FactoryId(3));
    for process in [orbital_export(), orbital_drop()] {
        let route = LocalActivity::process(ProcessMechanic {
            process: process.clone(),
            peer: Some(Location::space()),
            item: Some(IdWithQuality::new("first-seed", "rare")),
            ..Default::default()
        });
        let mut rt = configured([(
            scope.target,
            PlanColumn::placed(route, Some(Location::planet("nauvis"))),
        )]);
        let mut f = Frame::new(&rt);
        f.click("地点 · nauvis");
        assert!(!visible(&mut f, "太空"));
        f.click("vulcanus");
        apply(
            &mut f,
            &mut rt,
            AppMessage::edit(
                P,
                FactoryId(3),
                metatorio_factorio_project::ScopeAction::SetMechanicLocation {
                    mechanic: M,
                    location: Some(Location::planet("vulcanus")),
                },
            ),
        );
        let mut f = Frame::new(&rt);
        assert!(!visible(&mut f, "选择机器"));
        f.click("选择运送物品");
        f.click("plain");
        f.click("应用选择");
        let next = IdWithQuality::new("plain", "rare");
        apply(
            &mut f,
            &mut rt,
            scope.edit(M, MechanicAction::Select(SelectionEdit::Item(next.clone()))),
        );
        let row = rt.state().read_scope(P, scope.target).unwrap().row(0);
        assert_eq!(row.location, Some(&Location::planet("vulcanus")));
        assert_eq!(row.content.process, Some(&process));
        assert_eq!(row.content.item, Some(&next));
        assert_eq!(row.content.peer, Some(&Location::space()));
        assert!(row.content.machine.is_none());
    }
}

#[test]
fn a_provider_mode_owns_the_machine_and_grade_and_a_reinstall_invalidates_cached_results() {
    use metatorio_core::{ProcessKey, process::offshore::Choice};
    let make = |tile: &str, quality: &str| Choice {
        tile: tile.into(),
        machine: IdWithQuality::new("pump", quality),
    };
    let selected = make("lake", "rare");
    let scope = Scope::new(P, FactoryId(2));
    let mut rt = paired(
        json!({"type":"process","machine":IdWithQuality::from("pump"),
        "process": ProcessKey { provider:"retired".into(), revision:1,id:"18446744073709551615".into() }}),
    );
    let install = |rt: &mut Runtime| {
        let raw = json!({
            "quality":{"normal":{"next":"rare"},"rare":{"level":1}},
            "fluid":{"water":{"default_temperature":15}},
            "tile":{"sea":{"fluid":"water"},"lake":{"fluid":"water"}},
            "offshore-pump":{"pump":{"pumping_speed":1,"energy_source":{"type":"void"}}}
        });
        let store = PrototypeStore::load_with(&raw, |b| rt.catalog_passes().attach(b)).unwrap();
        rt.install_context("demo".into(), store).unwrap();
    };
    install(&mut rt);
    for stale in [true, false] {
        let mut f = Frame::new(&rt);
        assert!(!visible(&mut f, "选择机器"));
        f.click("选择生产方式");
        f.type_in("搜索工艺、参数、设备、地格、物料或来源", "LAKE");
        assert!(visible(&mut f, "匹配 2 项"));
        f.click("地格抽取 · pump · rare");
        assert!(visible(&mut f, "换用 pump · rare"));
        if stale {
            install(&mut rt);
            f.view = View::capture(&rt);
            assert!(visible(&mut f, "工程已变更，旧草稿不能直接提交。"));
            assert!(!visible(&mut f, "应用选择"));
            assert!(f.action.is_none());
        } else {
            f.click("应用选择");
            apply(
                &mut f,
                &mut rt,
                scope.edit(
                    M,
                    MechanicAction::Select(SelectionEdit::Process(selected.clone().into())),
                ),
            );
            let m = rt
                .state()
                .read_scope(P, scope.target)
                .unwrap()
                .row(0)
                .content;
            assert_eq!(m.process, Some(&selected.key()));
            assert_eq!(m.tile, Some(&selected.tile));
            assert_eq!(m.machine, Some(&selected.machine));
            rt.undo().unwrap();
            let m = rt
                .state()
                .read_scope(P, scope.target)
                .unwrap()
                .row(0)
                .content;
            assert_eq!(m.process.unwrap().id, "18446744073709551615");
        }
    }
}

#[path = "production/create.rs"]
mod create;

fn stirred(feed: &str, heat: &str) -> metatorio_core::Resource {
    use metatorio_factorio_catalog::processes::{
        DimensionValue, Dimensions, DualVar, Location, Resource, ResourceId,
    };
    let key = |id: &str| ResourceId::new("stir", 7, id).unwrap();
    Resource {
        location: Some(Location::custom(key("dock"))),
        flow: DualVar::item("plate".into()),
        dimensions: Dimensions::new([("feed", feed), ("heat", heat)].map(|(name, member)| {
            DimensionValue {
                axis: key(name),
                member: member.to_owned(),
            }
        }))
        .unwrap(),
    }
}

pub(super) fn install_stir(rt: &mut Runtime, next: &'static str) {
    use ecs_app::App;
    use metatorio_core::{
        Process,
        process::{Declaration, Facet},
    };
    use metatorio_factorio_catalog::processes;
    use metatorio_games::{Games, Provider};
    use metatorio_runtime::factorio;

    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(processes::compiled_provider(
        "stir",
        7,
        "mixer",
        "script",
        move |_| {
            let row = |id: &str, feed: &str, heat: &str, watts: f64| Declaration {
                id: id.into(),
                title: "RX".into(),
                facets: [("feed", feed), ("heat", heat)]
                    .map(|(key, value)| Facet {
                        key: key.into(),
                        label: key.into(),
                        value: value.into(),
                        text: value.into(),
                    })
                    .into(),
                process: Process {
                    machine: Some("box".into()),
                    required_tile: None,
                    watts,
                    ports: vec![(stirred(feed, heat), 1.)],
                    ..Default::default()
                },
            };
            Ok(vec![
                row("first", "A", "X", 5.),
                row("second", "B", "X", 6.),
                row(next, "B", "Y", 8.),
            ])
        },
    ));
    rt.install_games(app.try_finish(Games::assemble).unwrap())
        .unwrap();
    let dump = json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{},"vulcanus":{}},
        "item":{"plate":{"stack_size":10}},
        "container":{"box":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}
    });
    let store = PrototypeStore::load_with(&dump, |b| rt.catalog_passes().attach(b)).unwrap();
    rt.install_context("demo".into(), store).unwrap();
}

#[test]
fn scripted_parameters_only_stage_complete_published_modes() {
    use metatorio_core::ProcessKey;
    let key = |id: &str| ProcessKey::new("stir", 7, &id.to_owned()).unwrap();
    let next = "batch-18446744073709551615";
    let first = LocalActivity::process(metatorio_core::ProcessMechanic {
        machine: Some("box".into()),
        process: key("first"),
        ..Default::default()
    });
    let mut rt = Runtime::from_document(authored([(FactoryId(2), first.into())])).unwrap();
    install_stir(&mut rt, next);

    let mut f = Frame::new(&rt);
    f.click("选择生产方式");
    assert!(visible(&mut f, "匹配 3 项"));
    f.click("参数 · feed · 全部");
    f.click("A");
    f.click("参数 · heat · 全部");
    f.click("Y");
    assert!(visible(&mut f, "匹配 0 项"));
    assert!(!visible(&mut f, "应用选择"));
    f.click("仅保留最后选项");
    assert!(visible(&mut f, "匹配 1 项"));
    assert!(!visible(&mut f, "应用选择"));
    assert!(f.action.is_none());
    f.click("RX · feed B · heat Y · box · normal");
    f.click("应用选择");
    let scope = Scope::new(P, FactoryId(2));
    apply(
        &mut f,
        &mut rt,
        scope.edit(
            M,
            MechanicAction::Select(SelectionEdit::Process(key(next).into())),
        ),
    );
    assert_eq!(
        rt.state()
            .read_scope(P, scope.target)
            .unwrap()
            .row(0)
            .content
            .process,
        Some(&key(next))
    );
}

#[test]
fn explicit_zero_neighbours_and_inherited_neighbours_are_distinct() {
    let scope = Scope::new(P, FactoryId(2));
    let mut rt = paired(json!({"type":"reactor","neighbours":0}));
    let mut f = Frame::new(&rt);
    f.type_in("0", "256");
    f.click("应用");
    assert!(f.action.is_none());
    f.type_in("256", " ");
    f.click("应用");
    apply(
        &mut f,
        &mut rt,
        scope.edit(M, MechanicAction::SetNeighbours(None)),
    );
    let mut f = Frame::new(&rt);
    f.type_in("默认", "0");
    f.click("应用");
    apply(
        &mut f,
        &mut rt,
        scope.edit(M, MechanicAction::SetNeighbours(Some(0))),
    );
}

#[test]
fn leaving_a_missing_launch_silo_unlocks_the_item_picker() {
    use metatorio_core::LaunchChoice;
    let scope = Scope::new(P, FactoryId(2));
    let mut rt = paired(json!({"type":"item-launch","launch":{"silo":"retired"}}));
    let mut f = Frame::new(&rt);
    f.click("发射 · retired");
    f.click("按重量");
    apply(
        &mut f,
        &mut rt,
        scope.edit(M, MechanicAction::SetLaunch(LaunchChoice::Weight)),
    );
    let mut f = Frame::new(&rt);
    f.click("选择发射物品");
    assert!(visible(&mut f, "匹配 1 项"));
    f.click("payload");
    f.click("应用选择");
    apply(
        &mut f,
        &mut rt,
        scope.edit(
            M,
            MechanicAction::Select(SelectionEdit::Item("payload".into())),
        ),
    );
}

#[test]
fn reselecting_the_same_burner_can_repair_a_retired_inlet_in_one_step() {
    let scope = Scope::new(P, FactoryId(2));
    let mut rt = paired(
        json!({"type":"generator","generator":IdWithQuality::from("wheel"),
        "fluid":"oil","temperature":87}),
    );
    let mut f = Frame::new(&rt);
    f.click("选择发电机");
    assert!(visible(&mut f, "将清空工作流体、输入温度"));
    f.click("应用选择");
    apply(
        &mut f,
        &mut rt,
        scope.edit(
            M,
            MechanicAction::Select(SelectionEdit::Machine("wheel".into())),
        ),
    );
    let m = rt
        .state()
        .read_scope(P, scope.target)
        .unwrap()
        .row(0)
        .content;
    assert_eq!(m.fluid.map(String::as_str), Some(""));
    assert_eq!(m.input, Some(&None));
    rt.undo().unwrap();
    let m = rt
        .state()
        .read_scope(P, scope.target)
        .unwrap()
        .row(0)
        .content;
    assert_eq!(m.fluid.map(String::as_str), Some("oil"));
    assert_eq!(m.input, Some(&Some(87.into())));
}
