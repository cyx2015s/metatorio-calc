use super::*;
#[cfg(any(feature = "highs", feature = "microlp"))]
use crate::{
    CleanupAction,
    analysis::{AnalysisQuery, Budget, Indicator},
};
use crate::{
    ExternalInputAction, ExternalInputId, HistoryAction, TimeScale,
    settings::{Definition, InspectionRegistry, SettingField, SettingImpact, fields},
};
use std::{cell::Cell, sync::Mutex};

// A shared field can be read or compared without ever being cloned.
thread_local! {
    static COPIES: Cell<usize> = const { Cell::new(0) };
    static COMPARISONS: Cell<usize> = const { Cell::new(0) };
}

fn reset_probes() {
    InspectionRegistry::take_reads();
    COPIES.set(0);
    COMPARISONS.set(0);
}

#[track_caller]
fn assert_idle() {
    assert_eq!(
        InspectionRegistry::take_reads(),
        0,
        "resolved inspection settings"
    );
    assert_eq!(COPIES.get(), 0, "cloned inspector data");
    assert_eq!(COMPARISONS.get(), 0, "called plugin comparison");
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Probe(u64);
impl PartialEq for Probe {
    fn eq(&self, other: &Self) -> bool {
        COMPARISONS.set(COMPARISONS.get() + 1);
        self.0 == other.0
    }
}
impl Clone for Probe {
    fn clone(&self) -> Self {
        COPIES.set(COPIES.get() + 1);
        Self(self.0)
    }
}
impl SettingField for Probe {
    type Value = Self;
    const DEFINITION: Definition<Self> = Definition::new(
        "test.projection@1",
        "projection",
        SettingImpact::Display,
        || Self(7),
    );
}

fn tables() -> Runtime {
    let power = json!({"location":{"kind":"space"},"flow":"Electricity"});
    let doc = serde_json::from_value(json!({
        "projects":[{"id":1,"context_id":"game",
            "factories":[
                {"id":2,"strict_source":true,
                    "targets":[{"id":10,"flow":"Electricity","amount":1.}],
                    "external_inputs":[
                        {"id":11,"flow":"Electricity","penalty":5.},
                        {"id":12,"flow":"Heat","penalty":2.}]},
                {"id":4}],
            "universes":[{"id":3,"strict_source":true,
                    "targets":[{"id":20,"flow":power,"amount":1.}],
                    "external_inputs":[{"id":21,"flow":power,"penalty":5.}]}]}]
    }))
    .unwrap();
    with_probe(doc, catalog())
}

fn with_probe(doc: crate::AppDocument, game: PrototypeStore) -> Runtime {
    let mut inspections = InspectionRegistry::default();
    inspections.register::<Probe>().unwrap();
    let mut rt = Runtime::with_document_and_inspectors(doc, inspections).unwrap();
    rt.install_context("game".into(), game).unwrap();
    rt
}

fn rename_sibling(rt: &mut Runtime) {
    rt.dispatch(AppMessage::edit(
        P,
        FactoryId(4),
        crate::ScopeAction::SetName {
            name: "renamed".into(),
        },
    ))
    .unwrap();
}

const TARGETS: [AnalysisScope; 2] = [AnalysisScope::Factory(F), AnalysisScope::Universe(U)];

#[test]
fn quality_limit_skips_the_inspection_projection() {
    let rt = tables();
    let store = rt.context_store(P).unwrap();
    for target in [None, Some(TARGETS[0]), Some(TARGETS[1])] {
        let full = rt.settings_snapshot(P, target).unwrap();
        let expected = Runtime::resolved_quality_limit(&full.selected, store);
        reset_probes();
        let actual = rt.effective_quality_limit(P, target).unwrap();
        assert_eq!(actual.as_deref(), expected);
        assert_idle();
    }
}

#[test]
fn a_sibling_edit_does_not_rebuild_the_settings_under_the_host_lock() {
    let rt = Mutex::new(tables());
    for target in TARGETS {
        let task = rt.lock().unwrap().analysis_task(P, target).unwrap();
        let snapshot = task.resolve().unwrap();
        let mut live = rt.lock().unwrap();
        rename_sibling(&mut live);
        reset_probes();
        assert!(snapshot.current(&live));
        assert_idle();
        live.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
    }
}

#[cfg(any(feature = "highs", feature = "microlp"))]
#[test]
fn sealed_frontier_apply_preserves_earlier_budgets_and_avoids_reprojection() {
    let query = AnalysisQuery::Frontier {
        x: Indicator::Cost,
        y: Indicator::Machines,
        budgets: vec![],
        budget: 5,
        tolerance: 1e-6,
    };
    for target in TARGETS {
        let rt = Mutex::new(tables());
        let task = rt.lock().unwrap().analysis_task(P, target).unwrap();
        let snapshot = task.resolve().unwrap();
        let run = snapshot
            .analyze_run(false, query.clone(), |_, _| {})
            .unwrap();
        let mut live = rt.lock().unwrap();
        let previous = vec![Budget {
            metric: Indicator::Machines,
            min: None,
            max: Some(9.),
            penalty: None,
        }];
        let original = live.input_version();
        reset_probes();
        let commit = run.prepare_point(0, Some(previous)).unwrap();
        let error = commit(&mut live).unwrap_err();
        assert_eq!(crate::Diagnostic::from(error).code, "stale-budgets");
        assert_eq!(live.input_version(), original);
        assert_idle();
        rename_sibling(&mut live);
        reset_probes();
        let written = run.apply(&mut live, 0).unwrap();
        assert!(written.changed);
        assert_idle();
        assert_eq!(
            live.state.read_scope(P, target).unwrap().budgets()[0].max,
            Some(0.)
        );
        live.dispatch(AppMessage::History {
            project: None,
            action: HistoryAction::Undo,
        })
        .unwrap();
        assert!(
            live.state
                .read_scope(P, target)
                .unwrap()
                .budgets()
                .is_empty()
        );
        assert!(
            !run.report_check(&live)(),
            "same inputs after undo are still a new lifetime"
        );
        assert!(run.apply(&mut live, 0).is_err());
    }
}

#[cfg(any(feature = "highs", feature = "microlp"))]
#[test]
fn sibling_edit_allows_cleaning_either_table_without_projecting_settings() {
    for target in TARGETS {
        let mut rt = tables();
        let cleanup = rt
            .analysis_task(P, target)
            .unwrap()
            .resolve()
            .unwrap()
            .prepare_cleanup(CleanupAction::SortBySolutionRate)
            .unwrap();
        rename_sibling(&mut rt);
        reset_probes();
        let (result, _) = cleanup.apply(&mut rt).unwrap();
        assert!(!result.changed);
        assert_idle();
    }
}

#[test]
fn the_shared_quality_dependency_is_published_or_replaced_with_the_catalog() {
    let key = |r: &Runtime| r.calculation(P, F.into()).unwrap().numerical_key().unwrap();
    let independent = |r: &Runtime| r.calculation(P, U.into()).unwrap().numerical_key().unwrap();
    let peer = crate::RuntimeCommand::Recompute {
        project: P,
        target: F.into(),
    };
    for online in [true, false] {
        let mut rt = runtime();
        let factory = rt.factory_task(P, F).unwrap().resolve().unwrap();
        let local = rt
            .analysis_task(P, AnalysisScope::Universe(U))
            .unwrap()
            .resolve()
            .unwrap();
        assert_eq!(
            factory.selected.settings.quality_limit.as_deref(),
            Some("rare")
        );
        let original = key(&rt);
        let own = independent(&rt);
        if !online {
            rt.remove_context("game");
        }
        let receipt = rt
            .dispatch(AppMessage::Project {
                project: P,
                action: ProjectAction::RemoveScope {
                    target: FactoryId(4).into(),
                },
            })
            .unwrap();
        assert_eq!(receipt.commands.contains(&peer), online);
        if !online {
            assert!(rt.calculation(P, F.into()).is_err());
            rt.install_context("game".into(), catalog()).unwrap();
        }
        // When online we invalidate exactly the dependent scopes. When
        // offline a new installation invalidates both old workers instead.
        assert_eq!(
            key(&rt).1,
            if online { receipt.revision } else { original.1 }
        );
        assert_ne!(key(&rt), original);
        assert_eq!(independent(&rt) == own, online);
        assert_eq!(
            rt.effective_settings(P, AnalysisScope::Factory(F))
                .unwrap()
                .settings
                .quality_limit,
            None
        );
        assert!(!factory.current(&rt));
        assert_eq!(local.current(&rt), online);
        let own = independent(&rt);
        for action in [HistoryAction::Undo, HistoryAction::Redo] {
            let receipt = rt
                .dispatch(AppMessage::History {
                    project: None,
                    action,
                })
                .unwrap();
            assert!(receipt.commands.contains(&peer));
            assert_eq!(key(&rt).1, receipt.revision);
            assert_ne!(original, key(&rt));
            assert_eq!(independent(&rt), own);
            assert!(!factory.current(&rt));
        }
    }
}

#[test]
fn sync_and_worker_captures_agree_for_reorders_and_inheritance() {
    let mut rt = tables();
    let target = AnalysisScope::Factory(F);
    let original = rt.analysis_task(P, target).unwrap().resolve().unwrap();
    let direct = rt.solve_snapshot_inputs(P, F).unwrap();
    let check = |rt: &Runtime, expected| {
        assert_eq!(original.current(rt), expected);
        assert_eq!(direct.current(rt), expected);
    };
    rt.dispatch(AppMessage::edit(
        P,
        F,
        crate::ScopeAction::ExternalInput(ExternalInputAction::Reorder {
            input: ExternalInputId(12),
            position: 0,
        }),
    ))
    .unwrap();
    assert_eq!(
        rt.state.read_scope(P, target).unwrap().external_input_id(0),
        Some(ExternalInputId(12))
    );
    check(&rt, true);
    rt.dispatch(AppMessage::Settings {
        target: None,
        project: P,
        action: crate::SettingAction::replace::<crate::settings::fields::TimeScale>(
            TimeScale::Hours,
        ),
    })
    .unwrap();
    check(&rt, true);
    let local = |action| AppMessage::edit(P, target, action);
    rt.dispatch(local(crate::ScopeAction::LocalizeSettings {
        fields: vec![fields::Solver::KEY],
    }))
    .unwrap();
    check(&rt, false);
    rt.dispatch(local(crate::ScopeAction::InheritSettings {
        fields: vec![fields::Solver::KEY],
    }))
    .unwrap();
    check(&rt, true);
    rt.dispatch(AppMessage::edit(
        P,
        F,
        crate::ScopeAction::SetName {
            name: "changed".into(),
        },
    ))
    .unwrap();
    check(&rt, false);
}

#[test]
fn detached_comparison_keeps_exact_rows_terms_and_orbital_roles() {
    let planet = json!({"kind":"planet","name":"nauvis"});
    let doc = crate::AppDocument::from_projects(
        serde_json::from_value(json!([{
            "id":P, "context_id":"game",
            "factories":[{"id":F, "overrides":[{"field":"quality_limit","value":"normal"}],
                "mechanics":[
                    {"id":7,"mechanic":{"type":"boiler","output_temperature":100}},
                    {"id":7,"mechanic":{"type":"boiler","output_temperature":500}}],
                "target_expressions":[{"id":8,"constant":1.,"terms":[
                    {"id":9,"flow":"Electricity","coefficient":2.},
                    {"id":9,"flow":"Heat","coefficient":-1.}]}]}],
            "universes":[{"id":U,"mechanics":[
                {"id":7,"mechanic":{"type":"rocket-export","location":planet}},
                {"id":7,"mechanic":{"type":"orbital-drop","location":planet}},
                {"id":8,"mechanic":{"type":"local","location":planet,"mechanic":{"type":"boiler"}}}
            ]}]
        }]))
        .unwrap(),
    );
    let mut rt = with_probe(doc, catalog());
    let f = rt.solve_snapshot_inputs(P, F).unwrap();
    touch_header(&mut rt, F.into());
    let check = |change: fn(&mut crate::FactoryFrame)| {
        let mut draft = f.clone();
        change(&mut draft.frame);
        assert!(!draft.current(&rt), "{:?}", draft.frame);
    };
    assert!(f.current(&rt));
    check(|d| d.id = FactoryId(30));
    check(|d| d.environment.planet = Some("vulcanus".into()));
    assert_eq!(f.selected.settings.quality_limit.as_deref(), Some("normal"));
    check(|d| d.mechanics.swap(0, 1));
    check(|d| d.mechanics[1].enabled = false);
    check(|d| d.target_expressions[0].constant = -1.);
    check(|d| d.target_expressions[0].terms.swap(0, 1));
    check(|d| d.target_expressions[0].terms[1].coefficient = 1.);
    check(|d| d.target_expressions[0].terms[1].id = crate::TargetTermId(22));
    let mut u = rt.universe_snapshot_inputs(P, U).unwrap();
    touch_header(&mut rt, U.into());
    u.frame.mechanics.swap(0, 1);
    assert!(!u.current(&rt));
    u.frame.mechanics.swap(0, 1);
    assert!(u.current(&rt), "equal detached rows");
    let metatorio_core::LocatedMechanic::Local(row) = &mut u.frame.mechanics[2].mechanic else {
        panic!()
    };
    row.location = metatorio_core::Location::space();
    assert!(!u.current(&rt));
}

#[test]
fn comparing_extracted_plans_does_not_clone_unrelated_inspector_values() {
    let mut rt = tables();
    let mut f = rt.solve_snapshot_inputs(P, F).unwrap();
    let mut u = rt.universe_snapshot_inputs(P, U).unwrap();
    touch_header(&mut rt, F.into());
    touch_header(&mut rt, U.into());
    reset_probes();
    f.frame.external_inputs.reverse();
    assert!(f.current(&rt));
    assert!(u.current(&rt));
    f.frame.external_inputs[0].penalty += 1.;
    u.frame.targets[0].amount += 1.;
    assert!(!f.current(&rt));
    assert!(!u.current(&rt));
    assert_idle();
}

#[test]
fn report_checks_are_pinned_and_plugin_comparisons_run_outside_the_mutex() {
    for target in TARGETS {
        let rt = Mutex::new(tables());
        let task = rt.lock().unwrap().analysis_task(P, target).unwrap();
        let snapshot = task.resolve().unwrap();
        let old = {
            let mut live = rt.lock().unwrap();
            rename_sibling(&mut live);
            reset_probes();
            let check = snapshot.report_check(&live, true);
            assert_idle();
            check
        };
        let after = {
            let mut live = rt.lock().unwrap();
            live.dispatch(AppMessage::Inspection {
                project: P,
                target: Some(target),
                field: "test.projection@1".into(),
                action: crate::message::InspectionAction::Set { json: "42".into() },
            })
            .unwrap();
            reset_probes();
            let check = snapshot.report_check(&live, true);
            assert_idle();
            check
        };
        assert!(old());
        assert!(!after());
        assert!(COMPARISONS.get() > 0, "did not compare the plugin values");
        assert_eq!(COPIES.get(), 0, "a comparison copied plugin data");
        assert!(
            snapshot.current(&rt.lock().unwrap()),
            "display-only edits don't stale the plan"
        );
    }
}

#[cfg(feature = "highs")]
fn press_catalog() -> PrototypeStore {
    PrototypeStore::load(&json!({
        "item":{"ore":{"stack_size":50,"weight":2000},"gear":{"stack_size":100,"weight":1000}},
        "planet":{"nauvis":{}},
        "assembling-machine":{"assembler":{
            "crafting_speed":1,"crafting_categories":["crafting"],
            "energy_usage":"0J","energy_source":{"type":"void"}}},
        "recipe":{"press":{"enabled":true,"energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"gear","amount":1}]}}
    }))
    .unwrap()
}

#[cfg(feature = "highs")]
#[test]
fn synchronous_planning_reads_settings_for_planning_and_replay_only() {
    let ore = json!({"Item": IdWithQuality::new("ore", "normal")});
    let gear = json!({"Item": IdWithQuality::new("gear", "normal")});
    let site = json!({"kind":"planet","name":"nauvis"});
    for target in TARGETS {
        let doc = serde_json::from_value(json!({
            "projects":[{"id":1,"context_id":"game","settings":{"all_accessible":true},
                "factories":[{"id":2,"targets":[{"id":10,"flow":gear,"amount":1.}],
                    "external_inputs":[{"id":11,"flow":ore,"penalty":5.}]}],
                "universes":[{"id":3,
                    "targets":[{"id":20,"flow":{"location":site,"flow":gear},"amount":1.}],
                    "external_inputs":[{"id":21,"flow":{"location":site,"flow":ore},"penalty":5.}]}]
            }]
        }))
        .unwrap();
        let mut rt = with_probe(doc, press_catalog());
        reset_probes();
        rt.analysis_task(P, target).unwrap().resolve().unwrap();
        assert_eq!(InspectionRegistry::take_reads(), 1);
        assert_eq!(COPIES.get(), 0);

        let revision = rt.state.revision();
        reset_probes();
        let report = match target {
            AnalysisScope::Factory(id) => rt.auto_plan(P, id).unwrap().into_result().report,
            AnalysisScope::Universe(id) => rt.auto_plan(P, id).unwrap().into_result().report,
        };
        assert_eq!(InspectionRegistry::take_reads(), 2, "{target:?}");
        assert_eq!(COPIES.get(), 0, "{target:?}");
        assert_eq!(rt.state.revision(), revision + 1);
        assert_eq!(
            report.plan.as_ref().unwrap().model.solver,
            metatorio_solver::LpSolver::Highs
        );
        assert_eq!(report.plan.as_ref().unwrap().candidates_used, 1);
    }
}

#[cfg(feature = "highs")]
#[test]
fn both_price_books_hold_the_worker_origin_across_sibling_edits() {
    use crate::analysis::AnalysisResult;

    for target in TARGETS {
        let mut rt = tables();
        rt.install_context("game".into(), press_catalog()).unwrap();
        rt.dispatch(AppMessage::Settings {
            target: None,
            project: P,
            action: crate::SettingAction::replace::<crate::settings::fields::AllAccessible>(true),
        })
        .unwrap();
        let snapshot = || rt.analysis_task(P, target).unwrap().resolve().unwrap();
        let books = [
            snapshot().recipe_quotes(|_, _| {}).unwrap(),
            snapshot().candidate_recipe_prices(|_, _| {}).unwrap(),
        ];
        rename_sibling(&mut rt);
        reset_probes();
        for book in &books {
            assert!(book.current(&rt));
            assert!(book.page_check(&rt)());
            assert_idle();
        }
        for book in &books {
            let AnalysisResult::RecipeLoss(page) = book.page(0, 1, Some("press")).unwrap().result
            else {
                unreachable!()
            };
            assert_eq!(page.recipes.len(), 1, "{target:?}");
            assert_eq!(page.recipes[0].recipe.id, "press");
        }
        rt.install_context("game".into(), press_catalog()).unwrap();
        for book in &books {
            assert!(!book.current(&rt));
            assert!(!book.page_check(&rt)());
        }
    }
}
