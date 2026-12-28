//! Apply choices from real egui frames to both kinds of production row.
use super::*;
use metatorio_core::IdWithQuality;
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

const P: ProjectId = ProjectId(1);
const M: MechanicId = MechanicId(7);

fn game() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "item":{"plain":{},"first-seed":{"plant_result":"tree"},"second-seed":{"plant_result":"tree"}},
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

fn paired(mechanic: Value) -> Runtime {
    let doc = serde_json::from_value(json!({"projects":[{"id":P,"context_id":"demo",
        "factories":[{"id":2,"mechanics":[{"id":M,"mechanic":mechanic,"enabled":true}]}],
        "universes":[{"id":2,"mechanics":[{"id":M,"enabled":true,"mechanic":{
            "type":"local","location":{"kind":"planet","name":"nauvis"},"mechanic":mechanic}}]}]
    }]}))
    .unwrap();
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("demo".into(), game()).unwrap();
    rt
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

#[test]
fn conversion_inputs_use_world_roles_and_preserve_the_selected_seed_grade() {
    for scope in [Scope::new(P, FactoryId(2)), Scope::new(P, UniverseId(2))] {
        for (row, open, rejected, choice, confirm, edit) in [
            (
                json!({"type":"plant","seed":IdWithQuality::new("first-seed","rare")}),
                "更换物品",
                "plain",
                "second-seed",
                "应用物品",
                MechanicAction::SetItem(IdWithQuality::new("second-seed", "rare")),
            ),
            (
                json!({"type":"fluid-fuel","fluid":""}),
                "更换流体",
                "water",
                "oil",
                "应用流体",
                MechanicAction::SetFluid("oil".into()),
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
            f.click(confirm);
            apply(&mut f, &mut rt, scope.edit(M, edit));
            rt.undo().unwrap();
            assert_eq!(
                rt.state()
                    .read_scope(P, scope.target)
                    .unwrap()
                    .row(0)
                    .local(),
                before.scope(P, scope.target).unwrap().row(0).local()
            );
        }
    }
}

#[test]
fn changing_work_and_quality_is_one_guarded_step_in_either_scope() {
    for scope in [Scope::new(P, FactoryId(2)), Scope::new(P, UniverseId(2))] {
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
            let (button, choice, commit) = if mining {
                ("更换资源", "petroleum", "应用资源")
            } else {
                ("更换配方", "wire", "应用配方")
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
            f.click(commit);
            let edit = if mining {
                MechanicAction::SetResource(choice.into())
            } else {
                MechanicAction::SetRecipe(IdWithQuality::new(choice, "rare"))
            };
            apply(&mut f, &mut rt, scope.edit(M, edit));
            let row = rt.state().read_scope(P, scope.target).unwrap().row(0);
            assert_eq!(
                row.location.is_some(),
                matches!(scope.target, analysis::AnalysisScope::Universe(_))
            );
            assert_eq!(
                row.local().unwrap().machine.unwrap().id,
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
    let there = Scope::new(P, UniverseId(2));
    for stale in [false, true] {
        let mut rt = press();
        let mut f = Frame::new(&rt);
        f.click("更换机器");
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
            f.click("应用机器");
            apply(
                &mut f,
                &mut rt,
                here.edit(
                    M,
                    MechanicAction::SetMachine(IdWithQuality::new("stamper", "rare")),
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
    f.click("更换机器");
    f.click("应用机器");
    assert!(f.action.is_none());
    f.click("normal");
    f.click("应用机器");
    apply(
        &mut f,
        &mut rt,
        Scope::new(P, FactoryId(2)).edit(M, MechanicAction::SetMachine("press".into())),
    );
}

#[test]
fn an_installed_module_can_be_removed_without_its_machine_or_catalogue() {
    fn installed(rt: &Runtime, scope: Scope) -> &[IdWithQuality] {
        let rows = rt.state().read_scope(P, scope.target).unwrap();
        &rows.row(0).local().unwrap().modules.unwrap().modules
    }

    let factory = Scope::new(P, FactoryId(2));
    let universe = Scope::new(P, UniverseId(2));
    let modules = [IdWithQuality::new("retired", "rare"), "spare".into()];
    for (scope, other) in [(factory, universe), (universe, factory)] {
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
    f.click("更换配方");
    f.click("wire");
    assert!(visible(&mut f, "将移除末尾 2 个插件"));
    f.click("rivet");
    assert!(!visible(&mut f, "将移除末尾 2 个插件"));
    assert!(before.is_current(rt.state()));
    f.click("wire");
    f.click("应用配方");
    let scope = Scope::new(P, FactoryId(2));
    apply(
        &mut f,
        &mut rt,
        scope.edit(M, MechanicAction::SetRecipe("wire".into())),
    );
    let row = rt
        .state()
        .read_scope(P, scope.target)
        .unwrap()
        .row(0)
        .local()
        .unwrap();
    assert_eq!(row.modules.unwrap().modules, [IdWithQuality::from("a")]);
    rt.undo().unwrap();
    assert_eq!(
        rt.state().read_snapshot().export_document(),
        before.export_document()
    );
}
