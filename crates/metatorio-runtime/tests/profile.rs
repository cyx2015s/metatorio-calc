//! A force decision removes production routes. Historical rows and budgets
//! retain their original meaning until the user explicitly edits them.
#[cfg(feature = "highs")]
use metatorio_core::{
    AccessibilityOptions, Context, GameState, compute_accessibility, expand::expand_components,
};
use metatorio_core::{Accessible, DualVar, IdWithQuality, Location};
use metatorio_data::{
    profile::{context_id, materialize},
    store::PrototypeStore,
};
use metatorio_runtime::SelectionEdit;
#[cfg(feature = "highs")]
use metatorio_runtime::analysis::{
    AnalysisQuery, Budget, Indicator, LinearIndicator, LinearTerm, Measure,
};
use metatorio_runtime::{
    analysis::AnalysisScope::{self, Factory, Universe},
    *,
};
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
const U: UniverseId = UniverseId(3);
const F_ROW: MechanicId = MechanicId(4);
const U_ROW: MechanicId = MechanicId(5);

fn store() -> PrototypeStore {
    let raw = serde_json::to_vec(&json!({
        "item":{"resin":{}},
        "recipe":{
            "basic":{"energy_required":1,"enabled":true,
                "results":[{"type":"item","name":"resin","amount":10}]},
            "advanced":{"energy_required":2,"enabled":false,
                "results":[{"type":"item","name":"resin","amount":2}]}
        },
        "technology":{"research":{"enabled":true,"effects":[{"type":"unlock-recipe","recipe":"basic"}]}},
        "assembling-machine":{
            "oil-refinery":{"crafting_categories":["crafting"],"crafting_speed":1,
                "energy_usage":"100kW","energy_source":{"type":"electric","drain":"0W"},
                "effect_receiver":{"base_effect":{"speed":0.1,"consumption":0.2}}},
            "fixed":{"crafting_categories":["crafting"],"crafting_speed":99,
                "fixed_recipe":"basic","energy_source":{"type":"void"}}
        }
    })).unwrap();
    let rules = json!({
        "version":1, "base_context":context_id(&raw), "save":"fixture", "force":"player", "revision":"1",
        "selections":[{"source":"demo","choice":"advanced",
            "recipe_replacements":[{"from":"basic","to":"advanced"}],
            "machine_base_effects":[{"machine":"oil-refinery","speed":0.25,"consumption":0.30}]
        }]
    });
    let effective = materialize(&raw, &rules.to_string()).unwrap();
    PrototypeStore::load(&serde_json::from_slice(&effective).unwrap()).unwrap()
}

fn runtime(recipe: &str, machine: &str, enabled: bool, preserve: bool) -> Runtime {
    let row = json!({"type":"recipe","recipe":IdWithQuality::from(recipe),"machine":IdWithQuality::from(machine)});
    let target = DualVar::Item(IdWithQuality::from("resin"));
    let mut rt = Runtime::from_document(serde_json::from_value(json!({"projects":[{
        "id":P, "context_id":"effective",
        "settings":{"all_accessible":true, "solver":LpSolver::default(),
            "milestones":[{"node":Accessible::Recipe("basic".into()),"unlocked":true}],
            "recipe_productivity":[{"recipe":"basic","productivity":2.0}]},
        "planning":{"preserve_existing_mechanics":preserve, "machine_preferences":[IdWithQuality::from("fixed")]},
        "factories":[{"id":F,"strict_source":true,
            "external_inputs":[{"id":8,"flow":DualVar::Electricity,"penalty":0.0}],
            "targets":[{"id":6,"flow":target,"amount":5}],
            "mechanics":[{"id":F_ROW,"enabled":enabled,"mechanic":row}]}],
        "universes":[{"id":U,"strict_source":true,
            "external_inputs":[{"id":9,"flow":{"location":Location::Space,"flow":DualVar::Electricity},"penalty":0.0}],
            "targets":[{"id":7,"flow":{"location":Location::Space,"flow":target},"amount":5}],
            "mechanics":[{"id":U_ROW,"enabled":enabled,"mechanic":{"type":"local","location":Location::Space,"mechanic":row}}]}]
    }]})).unwrap())
    .unwrap();
    rt.install_context("effective".into(), store()).unwrap();
    rt
}

#[cfg(feature = "highs")]
fn factory(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, F, action)
}
fn universe(action: ScopeAction) -> AppMessage {
    AppMessage::edit(P, U, action)
}
fn row_id(scope: AnalysisScope) -> MechanicId {
    match scope {
        Factory(_) => F_ROW,
        Universe(_) => U_ROW,
    }
}
fn edit(scope: AnalysisScope, action: MechanicAction) -> AppMessage {
    AppMessage::edit(
        P,
        scope,
        ScopeAction::Mechanic {
            mechanic: row_id(scope),
            action,
        },
    )
}
#[cfg(feature = "highs")]
fn enable(scope: AnalysisScope) -> AppMessage {
    AppMessage::edit(
        P,
        scope,
        ScopeAction::MechanicList(MechanicListAction::SetEnabled {
            mechanic: row_id(scope),
            enabled: true,
        }),
    )
}
fn rejected<T>(outcome: Result<T, RuntimeError>) {
    let error = outcome
        .err()
        .expect("retired recipe unexpectedly accepted")
        .to_string();
    explanation(&error);
}
fn explanation(error: &str) {
    assert!(
        error.contains("basic") && error.contains("advanced") && error.contains("替换"),
        "{error}"
    );
}

#[cfg(feature = "highs")]
#[test]
fn force_flags_fixed_machines_and_technology_cannot_revive_a_retired_recipe() {
    let store = store();
    let old = Accessible::Recipe("basic".into());
    for all_accessible in [false, true] {
        let options = AccessibilityOptions {
            all_accessible,
            forced_accessible: [
                old.clone(),
                Accessible::Entity("fixed".into()),
                Accessible::Tech("research".into()),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let access = compute_accessibility(&store, &options);
        assert!(!access.is_accessible(&old));
        assert!(!auto_plan::recipe_unlocked(&store, &access, "basic"));
        assert!(auto_plan::recipe_unlocked(&store, &access, "advanced"));
        assert!(auto_plan::recipe_unlocked(&store, &access, "unknown-mod"));
    }
}

#[cfg(feature = "highs")]
#[test]
fn enabled_conflicts_fail_before_planning_and_are_repairable_in_sync() {
    for (recipe, machine) in [("basic", "oil-refinery"), ("advanced", "fixed")] {
        let mut rt = runtime(recipe, machine, true, true);
        let before_view = rt.state().read_snapshot();
        let before = rt.state().checkpoint();
        rejected(rt.solve_factory(P, F));
        rejected(rt.solve_universe(P, U));
        rejected(rt.auto_plan(P, F));
        rejected(rt.auto_plan_universe(P, U));
        rejected(solve::factory_candidates(
            &rt.solve_snapshot_inputs(P, F).unwrap(),
        ));
        rejected(rt.dispatch(factory(ScopeAction::MechanicList(
            MechanicListAction::Clone { mechanic: F_ROW },
        ))));
        rejected(rt.dispatch(universe(ScopeAction::MechanicList(
            MechanicListAction::Clone { mechanic: U_ROW },
        ))));
        assert_eq!(rt.state().checkpoint(), before);
        for (scope, id) in [(Factory(F), F_ROW), (Universe(U), U_ROW)] {
            let review = rt
                .machine_review_snapshot(P, scope)
                .unwrap()
                .inspect()
                .unwrap();
            assert_eq!(review.issues.len(), 1);
            assert_eq!(review.issues[0].mechanic, id);
            explanation(&review.issues[0].diagnostic.message);
            rt.dispatch_checked(
                &review.guard,
                AppMessage::DisableIncompatible {
                    project: P,
                    target: scope,
                    mechanics: vec![id],
                },
            )
            .unwrap();
            assert!(
                rt.machine_review_snapshot(P, scope)
                    .unwrap()
                    .inspect()
                    .unwrap()
                    .issues
                    .is_empty()
            );
            let disabled_view = rt.state().read_snapshot();
            let disabled = rt.state().checkpoint();
            rejected(rt.dispatch(enable(scope)));
            assert_eq!(rt.state().checkpoint(), disabled);
            rt.dispatch(edit(
                scope,
                if recipe == "basic" {
                    MechanicAction::Select(SelectionEdit::Recipe("advanced".into()))
                } else {
                    MechanicAction::Select(SelectionEdit::Machine("oil-refinery".into()))
                },
            ))
            .unwrap();
            rt.dispatch(enable(scope)).unwrap();
            assert!(
                rt.machine_review_snapshot(P, scope)
                    .unwrap()
                    .inspect()
                    .unwrap()
                    .issues
                    .is_empty()
            );
            rt.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })
            .unwrap();
            rt.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })
            .unwrap();
            assert_eq!(
                rt.state().read_snapshot().export_document(),
                disabled_view.export_document()
            );
            rt.dispatch(AppMessage::History {
                project: None,
                action: HistoryAction::Undo,
            })
            .unwrap();
            assert_eq!(
                rt.state().read_snapshot().export_document(),
                before_view.export_document()
            );
        }
    }
}

#[test]
fn new_choices_are_rejected_but_historical_settings_can_be_removed() {
    let mut rt = runtime("advanced", "oil-refinery", false, false);
    // Even a blank recipe must not offer a machine fixed to a retired one.
    for selection in ["", "advanced"] {
        assert_eq!(
            validate::allowed_machines(
                rt.context_store(P).unwrap(),
                metatorio_core::LocalActivity::recipe(metatorio_core::RecipeMechanic {
                    recipe: selection.into(),
                    ..Default::default()
                })
                .components()
            )
            .unwrap(),
            ["oil-refinery"]
        );
    }
    let before = rt.state().checkpoint();
    for scope in [Factory(F), Universe(U)] {
        rejected(rt.dispatch(edit(
            scope,
            MechanicAction::Select(SelectionEdit::Recipe("basic".into())),
        )));
        rejected(rt.dispatch(edit(
            scope,
            MechanicAction::Select(SelectionEdit::Machine("fixed".into())),
        )));
    }
    let obsolete = runtime("basic", "oil-refinery", true, false);
    let saved = obsolete.state().read_project(P).unwrap();
    let old = saved
        .scope(Factory(F))
        .unwrap()
        .factory_entry(0)
        .unwrap()
        .mechanic;
    let located = saved
        .scope(Universe(U))
        .unwrap()
        .universe_entry(0)
        .unwrap()
        .mechanic;
    rejected(
        rt.dispatch(universe(
            NewMechanic {
                kind: MechanicKind::Recipe.into(),
                fields: vec![
                    MechanicAction::Select(SelectionEdit::Recipe(
                        old.components().recipe.unwrap().clone(),
                    )),
                    MechanicAction::Select(SelectionEdit::Machine(
                        old.components().machine.unwrap().clone(),
                    )),
                ],
            }
            .replace(U_ROW),
        )),
    );
    rejected(
        rt.solve_snapshot_inputs(P, F)
            .unwrap()
            .publish(&mut rt, vec![old]),
    );
    rejected(
        rt.universe_snapshot_inputs(P, U)
            .unwrap()
            .publish(&mut rt, vec![located]),
    );
    let project = |action| AppMessage::Settings {
        project: P,
        target: None,
        action,
    };
    let node = Accessible::Recipe("basic".into());
    rejected(rt.dispatch(project(SettingAction::AddMilestone {
        node: node.clone(),
        unlocked: true,
    })));
    rejected(rt.dispatch(project(SettingAction::SetMilestoneUnlocked {
        node: node.clone(),
        unlocked: true,
    })));
    rejected(rt.dispatch(project(SettingAction::SetRecipeProductivity {
        productivity: RecipeProductivity {
            recipe: "basic".into(),
            productivity: 0.5,
        },
    })));
    assert_eq!(rt.state().checkpoint(), before);
    rt.dispatch(project(SettingAction::RemoveMilestone { node }))
        .unwrap();
    rt.dispatch(project(SettingAction::RemoveRecipeProductivity {
        recipe: "basic".into(),
    }))
    .unwrap();
    let owner = rt.state().read_project(P).unwrap();
    assert!(
        owner
            .setting::<settings::fields::RecipeProductivity>()
            .unwrap()
            .is_empty()
    );
    assert!(
        owner
            .setting::<settings::fields::Milestones>()
            .unwrap()
            .is_empty()
    );
}

#[cfg(feature = "highs")]
fn cap(location: Option<Location>) -> Budget {
    Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: "demo:basic".into(),
            label: "旧配方限额".into(),
            unit: "台".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
                location,
                measure: Measure::Recipe("basic".into()),
                factor: 1.0,
            }],
        })),
        min: None,
        max: Some(2.0),
        penalty: None,
    }
}

#[cfg(feature = "highs")]
#[test]
fn a_hard_cap_cannot_disappear_or_migrate_to_the_replacement() {
    let mut rt = runtime("advanced", "oil-refinery", true, false);
    let ordinary = vec![cap(None)];
    let located = vec![cap(Some(Location::Space))];
    rejected(rt.dispatch(factory(ScopeAction::SetBudgets(
        metatorio_runtime::BudgetEdit {
            budgets: ordinary.clone(),
            expected: None,
        },
    ))));
    rejected(rt.dispatch(universe(ScopeAction::SetBudgets(
        metatorio_runtime::BudgetEdit {
            budgets: located.clone(),
            expected: None,
        },
    ))));
    // Imported project bypasses editor validation, but execution must still fail.
    let mut doc = rt.state().read_snapshot().export_document();
    doc.projects[0].factories_mut().next().unwrap().budgets = ordinary;
    doc.projects[0].universes_mut().next().unwrap().budgets = located;
    let saved = serde_json::to_vec(&doc).unwrap();
    rt.replace_workspace(RuntimeState::new(serde_json::from_slice(&saved).unwrap()).unwrap())
        .unwrap();
    for err in [
        rt.solve_factory(P, F).unwrap_err(),
        rt.solve_universe(P, U).unwrap_err(),
    ] {
        explanation(&err.to_string());
        assert!(err.to_string().contains("demo:basic"));
    }
    rejected(rt.auto_plan(P, F));
    rejected(rt.auto_plan_universe(P, U));
    for scope in [Factory(F), Universe(U)] {
        let snapshot = rt.analysis_snapshot(P, scope).unwrap();
        rejected(snapshot.analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {}));
    }
    assert_eq!(rt.state().read_snapshot().export_document(), doc);
}

#[cfg(feature = "highs")]
#[test]
fn preserve_mode_keeps_disabled_retired_rows_verbatim_and_uses_only_the_new_route() {
    let mut rt = runtime("basic", "fixed", false, true);
    let previous = rt.state().read_snapshot();
    let all = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    assert!(
        all.iter()
            .any(|m| m.components().recipe.is_some_and(|r| r.id == "advanced"))
    );
    assert!(
        !all.iter()
            .any(|m| m.components().recipe.is_some_and(|r| r.id == "basic"))
    );
    assert!(matches!(
        rt.auto_plan(P, F).unwrap().status,
        SolveStatus::Solved { .. }
    ));
    assert!(matches!(
        rt.auto_plan_universe(P, U).unwrap().status,
        UniverseSolveStatus::Solved { .. }
    ));
    let ordinary = rt.state().read_scope(P, Factory(F)).unwrap();
    let located = rt.state().read_scope(P, Universe(U)).unwrap();
    assert_eq!(ordinary.len(), 2);
    assert_eq!(located.len(), 2);
    let original = previous.scope(P, Factory(F)).unwrap();
    let joint = previous.scope(P, Universe(U)).unwrap();
    assert_eq!(ordinary.row(0).editor_row(), original.row(0).editor_row());
    assert_eq!(located.row(0).editor_row(), joint.row(0).editor_row());
    assert!(ordinary.row(1).enabled && located.row(1).enabled);
    let advanced = ordinary.row(1).local().unwrap();
    assert_eq!(advanced.kind, MechanicKind::Recipe);
    assert_eq!(advanced.recipe.unwrap().id, "advanced");
    assert_eq!(located.row(1).local(), Some(advanced));
}

#[cfg(feature = "highs")]
#[test]
fn replacement_mode_uses_only_active_combinations_and_absolute_effects() {
    let mut rt = runtime("basic", "oil-refinery", true, false);
    let ordinary = rt.state().read_scope(P, Factory(F)).unwrap();
    let old = ordinary.row(0).local().unwrap();
    let store = rt.context_arc(P).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    assert!(expand_components([((), old)], &ctx).variables.is_empty());
    let candidates = solve::factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    let recipes: Vec<_> = candidates
        .iter()
        .filter(|m| m.kind() == MechanicKind::Recipe)
        .collect();
    assert_eq!(recipes.len(), 1);
    let valid = |m: metatorio_core::mechanic::MechanicComponents<'_>| {
        m.kind == MechanicKind::Recipe
            && m.recipe.unwrap().id == "advanced"
            && m.machine.unwrap().id == "oil-refinery"
    };
    assert!(valid(recipes[0].components()));
    let expanded = expand_components([((), recipes[0].components())], &ctx);
    let flow = &expanded.variables[0].flow;
    // 2 products every 2 s at +25% speed. The old machine had +10%.
    assert_eq!(flow[&DualVar::Item("resin".into())], 1.25);
    assert!((flow[&DualVar::Electricity] + 130_000.).abs() < 1e-8);
    let SolveStatus::Solved { mechanics, .. } = rt.auto_plan(P, F).unwrap().status else {
        panic!("factory")
    };
    assert_eq!(mechanics.len(), 1);
    assert!((mechanics[0].amount - 4.).abs() < 1e-6);
    let ordinary = rt.state().read_scope(P, Factory(F)).unwrap();
    assert!(valid(ordinary.row(0).local().unwrap()));
    let UniverseSolveStatus::Solved { mechanics, .. } = rt.auto_plan_universe(P, U).unwrap().status
    else {
        panic!("universe")
    };
    assert_eq!(mechanics.len(), 1);
    assert!((mechanics[0].amount - 4.).abs() < 1e-6);
    let located = rt.state().read_scope(P, Universe(U)).unwrap();
    assert!(valid(located.row(0).local().unwrap()));
}
