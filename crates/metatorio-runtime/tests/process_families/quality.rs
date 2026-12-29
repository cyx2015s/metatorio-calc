//! A normal sorter needs a rare die and returns it unchanged. Only the
//! frozen gross ports mention "rare": no machine, target or net LP row does.
use super::*;
use metatorio_core::Accessible;
use metatorio_runtime::{analysis::AnalysisScope as Scope, settings::fields::QualityLimit};

fn scenario(unlocked: bool) -> (Runtime, ProcessKey) {
    let (games, data) = rare_die();
    let mut doc = document();
    let project = &mut doc["projects"][0];
    project["settings"]["all_accessible"] = json!(false);
    project["settings"]["quality_limit"] = json!("normal");
    project["settings"]["milestones"] = json!([
        {"node":Accessible::Planet("nauvis".into()),"unlocked":true},
        {"node":Accessible::Entity("sorter".into()),"unlocked":true},
        {"node":Accessible::Entity("press".into()),"unlocked":true},
        {"node":Accessible::Item("ore".into()),"unlocked":true},
        {"node":Accessible::Item("die".into()),"unlocked":true},
        {"node":Accessible::Item("fast".into()),"unlocked":true},
        {"node":Accessible::Quality("rare".into()),"unlocked":unlocked}
    ]);
    // U owns its setting. F inherits the project limit.
    project["universes"][0]["overrides"] = json!([{"field":"quality_limit","value":"normal"}]);
    let rt = setup(doc, games, data);
    let key = Processes::choices(rt.context_store_by_id("book").unwrap())
        .next()
        .unwrap()
        .process;
    (rt, key)
}

fn add(rt: &mut Runtime, scope: Scope, row: NewMechanic) -> MechanicId {
    let message = match scope {
        Scope::Factory(factory) => AppMessage::Factory {
            project: P,
            factory,
            action: FactoryAction::AddMechanic(row),
        },
        Scope::Universe(universe) => AppMessage::Universe {
            project: P,
            universe,
            action: UniverseAction::AddMechanic {
                location: Location::planet("nauvis"),
                mechanic: row,
            },
        },
    };
    rt.dispatch(message).unwrap().created.mechanics[0]
}

fn sorter(key: &ProcessKey) -> NewMechanic {
    NewMechanic::new(MechanicKind::Process)
        .with(MechanicAction::Select(SelectionEdit::Process(key.clone())))
}

fn candidate(rt: &Runtime, key: &ProcessKey) -> bool {
    solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap())
        .unwrap()
        .iter()
        .any(|r| r.components().process == Some(key))
}

fn ceilings(rt: &Runtime, shared: &str, local: &str) {
    for (scope, expected) in [
        (None, shared),
        (Some(F.into()), shared),
        (Some(U.into()), local),
    ] {
        assert_eq!(
            rt.effective_quality_limit(P, scope).unwrap().as_deref(),
            Some(expected),
            "{scope:?}"
        );
    }
}

fn replay(rt: &mut Runtime, key: &ProcessKey) {
    let SolveStatus::Solved { cost, .. } = rt.solve_factory(P, F).unwrap().status else {
        panic!()
    };
    close(cost, 12.);
    let UniverseSolveStatus::Solved { cost, .. } = rt.solve_universe(P, U).unwrap().status else {
        panic!()
    };
    close(cost, 12.);
    for scope in [F.into(), U.into()] {
        let rows = rt.state().read_scope(P, scope).unwrap();
        assert!(
            rows.rows()
                .any(|r| r.enabled && r.local().unwrap().process == Some(key))
        );
    }
}

#[test]
fn returned_die_raises_only_its_quality_owner_and_survives_replanning() {
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let (mut rt, key) = scenario(true);
        mode.install(&mut rt);
        // Six gear/s need three double-speed presses, six sorters and
        // six purchased ore at 0.5 each. The die has zero steady demand.
        for scope in [F.into(), U.into()] {
            let press = NewMechanic::new(MechanicKind::Recipe)
                .with(MechanicAction::Select(SelectionEdit::Recipe("gear".into())))
                .with(MechanicAction::Select(SelectionEdit::Machine(
                    "press".into(),
                )))
                .with(MechanicAction::Module(ModuleAction::SetModuleSlot {
                    slot: 0,
                    module: Some("fast".into()),
                }));
            add(&mut rt, scope, press);
        }
        ceilings(&rt, "normal", "normal");
        add(&mut rt, U.into(), sorter(&key));
        ceilings(&rt, "normal", "rare");
        assert!(!candidate(&rt, &key));
        add(&mut rt, F.into(), sorter(&key));
        ceilings(&rt, "rare", "rare");
        assert!(candidate(&rt, &key));
        replay(&mut rt, &key);

        // preserve_existing_mechanics=false: both planners must rediscover
        // the unique source of plates even when no authored row is retained.
        let local = rt.auto_plan(P, F).unwrap();
        let joint = rt.auto_plan_universe(P, U).unwrap();
        for plan in [local.report.plan.unwrap(), joint.report.plan.unwrap()] {
            close(plan.objective, 12.);
            match mode {
                PlanMode::Physical => assert_eq!(plan.method, PlanMethod::Enumerated),
                PlanMode::Optimized => assert!(
                    matches!(plan.method, PlanMethod::ColumnGeneration { added_columns, .. } if added_columns > 0)
                ),
            }
        }
        replay(&mut rt, &key);
    }
}

#[test]
fn disabled_die_reference_blocks_lowering_but_cannot_bypass_a_technology_ban() {
    let (mut rt, key) = scenario(false);
    let mechanic = add(&mut rt, F.into(), sorter(&key));
    ceilings(&rt, "rare", "normal");
    assert!(!candidate(&rt, &key));
    let edit = |action| AppMessage::edit(P, F, ScopeAction::MechanicList(action));
    let lower = || AppMessage::Settings {
        project: P,
        target: None,
        action: SettingAction::replace::<QualityLimit>(Some("normal".into())),
    };
    rt.dispatch(edit(MechanicListAction::SetEnabled {
        mechanic,
        enabled: false,
    }))
    .unwrap();
    assert!(!rt.dispatch(lower()).unwrap().changed);
    ceilings(&rt, "rare", "normal");
    // Removing a row frees the floor without resetting the user's limit.
    rt.dispatch(edit(MechanicListAction::Remove { mechanic }))
        .unwrap();
    assert!(rt.dispatch(lower()).unwrap().changed);
    ceilings(&rt, "normal", "normal");
}
