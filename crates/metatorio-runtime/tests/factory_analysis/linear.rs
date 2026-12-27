use super::*;

fn definition() -> LinearIndicator {
    // Each machine produces 1 gear/s. Per gear: cheap = 2+4+2+1.5+0.5 = 10,
    // lean = 0+2+1+1.5+0.5 = 5. The extra cost of lean is 9 per gear.
    LinearIndicator {
        version: 1,
        id: "workshop:load".into(),
        label: "车间负载".into(),
        unit: "点".into(),
        assumptions: vec!["按连续设备数估计".into()],
        terms: [
            (Measure::Recipe(id("cheap")), 2.),
            (Measure::NetInput(item("ore")), 2.),
            (Measure::Supply(item("ore")), 1.),
            (Measure::Machine(id("assembler")), 1.5),
            (Measure::NetOutput(item("gear")), 0.5),
        ]
        .into_iter()
        .map(|(measure, factor)| LinearTerm {
            location: None,
            measure,
            factor,
        })
        .collect(),
    }
}

fn bound(d: LinearIndicator, max: f64) -> Budget {
    Budget {
        metric: Indicator::Linear(Box::new(d)),
        ..cap(max)
    }
}

#[cfg(feature = "highs")]
#[test]
fn same_definition_drives_solve_prices_and_auto_plan() {
    let mut rt = fixture();
    let base = cost(&mut rt);
    let hard = bound(definition(), 7.5);
    save(&mut rt, vec![hard.clone()]);
    let p = prices(&rt);
    close(p.cost, base + 4.5);
    close(cost(&mut rt), p.cost);
    close(p.dual_cost, p.cost);
    close(p.budgets[0].max_price.unwrap(), -1.8);
    close(p.budgets[0].usage.value, 7.5);
    for row in &p.recipes {
        close(row.amount, 0.5);
        close(row.reduced_cost.unwrap(), 0.);
        // External supply is priced in the ore balance exactly once.
        close(
            row.budget_cost,
            if row.recipe.id == "cheap" { 14.4 } else { 7.2 },
        );
    }
    rt.publish_plan(&rt.solve_snapshot_inputs(PROJECT, FACTORY).unwrap(), vec![])
        .unwrap();
    let applied = rt.auto_plan(PROJECT, FACTORY).unwrap();
    close(applied.report.budgets[0].value, 7.5);
    close(cost(&mut rt), p.cost);
    assert_eq!(ordinary(&rt.state().read_snapshot()).len(), 2);
    save(
        &mut rt,
        vec![Budget {
            penalty: Some(1.),
            ..hard
        }],
    );
    let soft = prices(&rt);
    close(soft.cost, base + 2.5);
    close(soft.budgets[0].usage.charge, 2.5);
    close(soft.budgets[0].max_price.unwrap(), -1.);
    close(
        soft.recipes
            .iter()
            .find(|r| r.recipe.id == "lean")
            .unwrap()
            .reduced_cost
            .unwrap(),
        4.,
    );
    close(cost(&mut rt), soft.cost);
}

#[cfg(feature = "highs")]
#[test]
fn signed_coefficient_prices_a_column_missing_from_the_current_factory() {
    let mut rt = fixture();
    let lean = ordinary(&rt.state().read_snapshot())
        .factory_entry(1)
        .unwrap()
        .mechanic;
    rt.publish_plan(
        &rt.solve_snapshot_inputs(PROJECT, FACTORY).unwrap(),
        vec![lean],
    )
    .unwrap();
    let mut d = definition();
    d.terms.truncate(1);
    // A floor on -2 * cheap with a positive penalty. The existing single
    // recipe has no matching coefficient. A delayed column still must pay it.
    d.terms[0].factor = -2.;
    let mut b = bound(d, 0.);
    b.min = Some(1.);
    b.max = None;
    b.penalty = Some(3.);
    save(&mut rt, vec![b]);
    let before = rt.state().read_snapshot();
    let s = snapshot(&rt);
    let report = s
        .analyze(false, &AnalysisQuery::RecipeQuotes, |_, _| {})
        .unwrap();
    let AnalysisResult::RecipeLoss(p) = report.result else {
        panic!()
    };
    let cheap = p.recipes.iter().find(|r| r.recipe.id == "cheap").unwrap();
    close(cheap.budget_cost, 6.);
    close(cheap.reduced_cost.unwrap(), -3.);
    assert_eq!(cheap.status, RecipeStatus::Opportunity);
    let full = s
        .analyze(true, &AnalysisQuery::RecipeLoss, |_, _| {})
        .unwrap();
    let AnalysisResult::RecipeLoss(full) = full.result else {
        panic!()
    };
    close(full.cost, p.cost - 3.);
    assert_untouched(&rt, &before);
}

#[cfg(feature = "highs")]
#[test]
fn frontier_apply_reload_undo_redo_and_store_replacement() {
    let mut rt = fixture();
    let before = rt.state().read_snapshot();
    let s = snapshot(&rt);
    let q = frontier(Indicator::Linear(Box::new(definition())), vec![]);
    let report = s.analyze(false, &q, |_, _| {}).unwrap();
    let AnalysisResult::Frontier(f) = &report.result else {
        panic!()
    };
    assert_eq!(f.points.len(), 2);
    close(f.points[0].x, 5.);
    close(f.points[1].x, 10.);
    close(f.points[1].exchange.unwrap(), 1.8);
    s.apply(&mut rt, false, &q, &report, 0).unwrap();
    assert!(!s.current(&rt));
    assert!(s.apply(&mut rt, false, &q, &report, 1).is_err());
    let applied = rt.state().read_snapshot().export_document();
    let json = serde_json::to_string(&applied).unwrap();
    let restored: AppDocument = serde_json::from_str(&json).unwrap();
    assert_eq!(applied, restored);
    assert_eq!(
        restored.projects[0].factories[0].budgets,
        vec![bound(definition(), 5.)]
    );
    rt.dispatch(AppMessage::History(HistoryAction::Undo))
        .unwrap();
    assert_saved_state(&rt, &before);
    rt.dispatch(AppMessage::History(HistoryAction::Redo))
        .unwrap();
    assert_eq!(rt.state().read_snapshot().export_document(), restored);
    close(cost(&mut rt), f.points[0].cost);
    let old = snapshot(&rt);
    rt.install_context("ctx".into(), PrototypeStore::load(&json!({})).unwrap());
    assert!(!old.current(&rt));
    assert!(rt.solve_factory(PROJECT, FACTORY).is_err());
    assert!(
        snapshot(&rt)
            .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
            .is_err()
    );
    assert!(rt.auto_plan(PROJECT, FACTORY).is_err());
    assert_eq!(rt.state().read_snapshot().export_document(), applied);
}

#[test]
fn frontier_rejects_edits_that_predate_its_snapshot_in_both_scopes() {
    for located in [false, true] {
        let mut rt = fixture();
        let mut metric = definition();
        let before = rt.state().read_snapshot();
        let scope = if located {
            for t in &mut metric.terms {
                t.location = Some(Location::planet("nauvis"));
            }
            rt.dispatch(AppMessage::Universe {
                project: PROJECT,
                universe: UNIVERSE,
                action: UniverseAction::SetBudgets {
                    expected: None,
                    budgets: vec![bound(metric.clone(), 7.5)],
                    plan: None,
                },
            })
            .unwrap();
            AnalysisScope::Universe(UNIVERSE)
        } else {
            save(&mut rt, vec![bound(metric.clone(), 7.5)]);
            AnalysisScope::Factory(FACTORY)
        };
        let edited = rt.state().read_snapshot();
        let revision = rt.state().revision;
        // The axis is valid, but the draft predates the 7.5 hard limit.
        let q = frontier(Indicator::Linear(Box::new(metric)), vec![]);
        let s = rt.analysis_snapshot(PROJECT, scope).unwrap();
        let report = s.analyze(false, &q, |_, _| {}).unwrap();
        assert!(s.current(&rt));
        let error = s
            .apply_with_expected_budgets(&mut rt, false, &q, &report, 1, Some(vec![]))
            .unwrap_err();
        assert_eq!(Diagnostic::from(error).code, "stale-budgets");
        assert_untouched(&rt, &edited);
        assert_eq!(rt.state().revision, revision);
        // Explicit replacement remains available to callers without a draft.
        s.apply(&mut rt, false, &q, &report, 1).unwrap();
        assert_ne!(
            rt.state().read_snapshot().export_document(),
            edited.export_document()
        );
        rt.dispatch(AppMessage::History(HistoryAction::Undo))
            .unwrap();
        assert_saved_state(&rt, &edited);
        rt.dispatch(AppMessage::History(HistoryAction::Undo))
            .unwrap();
        assert_saved_state(&rt, &before);
    }
}

#[cfg(feature = "highs")]
#[test]
fn located_terms_are_validated_and_used_in_universe_planning() {
    let mut rt = fixture_with_items(json!({
        "ore":{"stack_size":50,"weight":2000},"copper":{"stack_size":50,"weight":2000},
        "gear":{"stack_size":50,"weight":2000},"exotic":{"stack_size":50,"weight":2000}
    }));
    let mut d = definition();
    let set = |d| AppMessage::Universe {
        project: PROJECT,
        universe: UNIVERSE,
        action: UniverseAction::SetBudgets {
            expected: None,
            budgets: vec![bound(d, 7.5)],
            plan: None,
        },
    };
    assert!(rt.dispatch(set(d.clone())).is_err());
    for t in &mut d.terms {
        t.location = Some(Location::planet("nauvis"));
    }
    rt.dispatch(set(d.clone())).unwrap();
    let base = cost(&mut rt);
    let planned = rt.auto_plan_universe(PROJECT, UNIVERSE).unwrap();
    let UniverseSolveStatus::Solved { cost: price, .. } = planned.status else {
        panic!("{planned:?}")
    };
    close(price, base + 4.5);
    close(planned.report.budgets[0].value, 7.5);
    let s = rt
        .analysis_snapshot(PROJECT, AnalysisScope::Universe(UNIVERSE))
        .unwrap();
    let AnalysisResult::RecipeLoss(report) = s
        .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
        .unwrap()
        .result
    else {
        panic!()
    };
    close(report.budgets[0].max_price.unwrap(), -1.8);
    close(report.cost, price);
    d.terms[2].location = Some(Location::Space);
    assert!(
        s.analyze(
            false,
            &frontier(Indicator::Linear(Box::new(d)), vec![]),
            |_, _| {}
        )
        .is_err()
    );
}

#[test]
fn changing_indicator_units_cannot_erase_a_binding_limit_or_a_frontier_axis() {
    let mut rt = fixture();
    let base = cost(&mut rt);
    for unit in [1., 1e-13, 1e9] {
        let mut d = definition();
        for term in &mut d.terms {
            term.factor *= unit;
        }
        let b = bound(d, 7.5 * unit);
        save(&mut rt, vec![b.clone()]);
        close(cost(&mut rt), base + 4.5);
        let p = prices(&rt);
        close(p.dual_cost, base + 4.5);
        close(p.budgets[0].max_price.unwrap() * unit, -1.8);
        let report = snapshot(&rt)
            .analyze(false, &frontier(b.metric.clone(), vec![]), |_, _| {})
            .unwrap();
        let AnalysisResult::Frontier(f) = &report.result else {
            panic!()
        };
        assert_eq!(f.points.len(), 2);
        close(f.points[0].x / unit, 5.);
        close(f.points[1].x / unit, 10.);
        close(f.points[1].exchange.unwrap() * unit, 1.8);
        save(
            &mut rt,
            vec![Budget {
                penalty: Some(1. / unit),
                ..b
            }],
        );
        close(cost(&mut rt), base + 2.5);
        close(prices(&rt).budgets[0].usage.charge, 2.5);
    }
}

#[test]
fn unknown_fields_versions_and_conflicting_definitions_cannot_change_history() {
    let mut rt = fixture();
    let d = definition();
    let mut invalid = serde_json::to_value(&d).unwrap();
    invalid["terms"][0]["limit"] = json!(12);
    assert!(LinearIndicator::parse(&invalid.to_string()).is_err());
    for extra in [
        json!({"measure":{"machine":{"id":"assembler","quality":"normal","tier":7}}}),
        json!({"measure":{"net-input":{"Item":{"id":"ore","quality":"normal","phase":"startup"}}}}),
        json!({"location":{"kind":"planet","name":"nauvis","orbit":true}}),
    ] {
        let mut v = serde_json::to_value(&d).unwrap();
        v["terms"][0]
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(LinearIndicator::parse(&v.to_string()).is_err(), "{v}");
        assert!(serde_json::from_value::<Indicator>(json!({"linear":v})).is_err());
    }
    let revision = rt.state().revision;
    let before = rt.state().read_snapshot();
    for change in 0..9 {
        let mut invalid = d.clone();
        match change {
            0 => invalid.version += 1,
            1 => invalid.id = "unscoped".into(),
            2 => invalid.terms.push(invalid.terms[0].clone()),
            3 => invalid.terms[0].factor = f64::NAN,
            4 => invalid.terms[0].measure = Measure::Recipe(id("nonexistent")),
            5 => invalid.terms[0].location = Some(Location::Space),
            6 => invalid.terms[0].measure = Measure::NetInput(DualVar::Unknown),
            7 => invalid.terms.clear(),
            _ => invalid.terms[0].factor = 0.,
        }
        let budget = bound(invalid, 7.);
        assert!(
            rt.dispatch(AppMessage::Factory {
                project: PROJECT,
                factory: FACTORY,
                action: FactoryAction::SetBudgets {
                    expected: None,
                    budgets: vec![budget],
                    plan: None
                }
            })
            .is_err(),
            "case {change}"
        );
    }
    let mut changed = d.clone();
    changed.terms[0].factor = 4.;
    let b = bound(changed, 10.);
    let original = bound(d, 10.);
    assert!(
        snapshot(&rt)
            .analyze(
                false,
                &frontier(original.metric.clone(), vec![b.clone()]),
                |_, _| {}
            )
            .is_err()
    );
    assert!(
        rt.dispatch(AppMessage::Factory {
            project: PROJECT,
            factory: FACTORY,
            action: FactoryAction::SetBudgets {
                expected: None,
                budgets: vec![original, b],
                plan: None
            }
        })
        .is_err()
    );
    assert_untouched(&rt, &before);
    assert_eq!(rt.state().revision, revision);
}

#[test]
fn offline_import_and_conflicting_editor_commits_are_atomic() {
    let doc = fixture().state().read_snapshot().export_document();
    let mut rt = Runtime::from_document(doc.clone()).unwrap();
    let b = bound(definition(), 7.5);
    let mut incoming = serde_json::to_value(&doc).unwrap();
    incoming["projects"][0]["factories"][0]["budgets"] = json!([b]);
    // A legal minimum does not make a misspelled maximum or penalty optional.
    for field in ["max", "penalty"] {
        let mut invalid = incoming.clone();
        let budget = &mut invalid["projects"][0]["factories"][0]["budgets"][0];
        budget["min"] = json!(0);
        budget.as_object_mut().unwrap().remove(field);
        budget[format!("{field}_typo")] = json!(1);
        let wire = json!({"set-budgets":{"budgets":[budget]}});
        assert!(serde_json::from_value::<FactoryAction>(wire.clone()).is_err());
        assert!(serde_json::from_value::<UniverseAction>(wire).is_err());
        let revision = rt.state().revision;
        assert!(rt.import_document_value(invalid).is_err());
        assert_eq!(rt.state().read_snapshot().export_document(), doc);
        assert_eq!(rt.state().revision, revision);
    }
    let mut unsupported = incoming.clone();
    unsupported["projects"][0]["factories"][0]["budgets"][0]["metric"]["linear"]["version"] =
        json!(2);
    assert!(rt.import_document_value(unsupported).is_err());
    assert_eq!(rt.state().read_snapshot().export_document(), doc);
    assert!(
        rt.dispatch(AppMessage::Universe {
            project: PROJECT,
            universe: UNIVERSE,
            action: UniverseAction::SetBudgets {
                expected: None,
                budgets: vec![b.clone()],
                plan: None
            }
        })
        .is_err()
    );
    assert_eq!(rt.state().read_snapshot().export_document(), doc);
    let commit = |expected, budgets| AppMessage::Factory {
        project: PROJECT,
        factory: FACTORY,
        action: FactoryAction::SetBudgets {
            expected,
            budgets,
            plan: None,
        },
    };
    rt.dispatch(commit(Some(vec![]), vec![b.clone()])).unwrap();
    let current = rt.state().read_snapshot();
    let revision = rt.state().revision;
    let error = rt
        .dispatch(commit(Some(vec![]), vec![cap(2.)]))
        .unwrap_err();
    assert_eq!(Diagnostic::from(error).code, "stale-budgets");
    assert_untouched(&rt, &current);
    assert_eq!(rt.state().revision, revision);
    rt.dispatch(commit(Some(vec![b.clone()]), vec![])).unwrap();
    rt.dispatch(AppMessage::History(HistoryAction::Undo))
        .unwrap();
    assert_saved_state(&rt, &current);
    rt.import_document_value(incoming).unwrap();
    let frame = rt.state().read_snapshot();
    let (imported, _) = frame.projects().nth(1).unwrap();
    let (scope, _) = frame.scopes(imported).next().unwrap();
    assert!(matches!(scope, AnalysisScope::Factory(_)));
    assert_eq!(frame.scope(imported, scope).unwrap().budgets(), &[b]);
}

#[test]
fn exact_temperature_keys_and_rule_weights_survive_json_replay() {
    let mut d = definition();
    d.terms.truncate(1);
    for i in 1..=256 {
        let value = f64::from(i) / 37.;
        d.terms[0].factor = value;
        d.terms[0].measure = Measure::NetInput(DualVar::HeatAt {
            temperature: metatorio_core::dual_var::HeatTemperature(500. + value),
        });
        let b = bound(d.clone(), 240. + value);
        let text = serde_json::to_string(&b).unwrap();
        let restored: Budget = serde_json::from_str(&text).unwrap();
        assert_eq!(restored, b, "changed budget after saving {text}");
    }
}

#[test]
fn unknown_filters_and_unrepresentable_coefficients_do_not_become_free() {
    let mut rt = fixture();
    let before = rt.state().read_snapshot();
    for flow in [
        DualVar::FluidHeat {
            filter: "typo".into(),
        },
        DualVar::FluidFuel {
            filter: "typo".into(),
        },
        DualVar::Pollution {
            name: "typo".into(),
        },
        DualVar::ItemFuelSupply {
            category: vec!["typo".into()],
            has_burnt_result: false,
        },
        DualVar::ItemFuel {
            category: vec!["typo".into()],
            has_burnt_result: true,
        },
        DualVar::Custom {
            name: "script".into(),
        },
    ] {
        let mut d = definition();
        d.terms.truncate(1);
        d.terms[0].measure = Measure::NetOutput(flow);
        assert!(
            rt.dispatch(AppMessage::Factory {
                project: PROJECT,
                factory: FACTORY,
                action: FactoryAction::SetBudgets {
                    expected: None,
                    budgets: vec![bound(d, 0.)],
                    plan: None
                }
            })
            .is_err()
        );
    }
    let mut d = definition();
    d.terms.truncate(1);
    d.terms[0].measure = Measure::NetInput(DualVar::Electricity);
    d.terms[0].factor = f64::from_bits(1);
    assert!(d.validate().is_err());
    d.terms[0].measure = Measure::NetInput(item("ore"));
    d.terms[0].factor = f64::MAX;
    let error = snapshot(&rt)
        .analyze(false, &frontier(bound(d, 0.).metric, vec![]), |_, _| {})
        .unwrap_err();
    assert!(error.to_string().contains("溢出"), "{error}");
    assert_untouched(&rt, &before);
}

#[test]
fn opposing_term_weights_preserve_the_net_cost_of_one_recipe() {
    let mut rt = fixture();
    let mut d = definition();
    d.terms = [
        (Measure::Machine(id("assembler")), 1e16),
        (Measure::Recipe(id("cheap")), 1.),
        (Measure::NetOutput(item("gear")), -1e16),
    ]
    .into_iter()
    .map(|(measure, factor)| LinearTerm {
        location: None,
        measure,
        factor,
    })
    .collect();
    // The equipment and output cancel exactly. The surviving +1 must
    // prohibit the cheap recipe, including under a change of term order.
    for _ in 0..2 {
        save(&mut rt, vec![bound(d.clone(), 0.)]);
        close(cost(&mut rt), 34.);
        d.terms.reverse();
    }
}

// Direct DTOs can preserve ambiguous leaf IDs for editing. Each scope
// has its own namespace, and ID 0 is also a legitimate temporary key.
fn duplicate_rows(enabled: bool, maximum: f64) -> Runtime {
    let mut rt = fixture();
    let mut doc = rt.state().read_snapshot().export_document();
    let p = &mut doc.projects[0];
    let f = &mut p.factories[0];
    let u = &mut p.universes[0];
    for i in 0..2 {
        f.mechanics[i].id = MechanicId(0);
        u.mechanics[i].id = MechanicId(0);
    }
    f.mechanics[1].enabled = enabled;
    u.mechanics[1].enabled = enabled;
    if !enabled {
        let LocatedMechanic::Local(draft) = &mut u.mechanics[1].mechanic else {
            unreachable!()
        };
        draft.location = Location::Space;
    }
    let mut limit = definition();
    limit.terms.truncate(1); // 2 * cheap, with gear demand 1/s
    f.budgets = vec![bound(limit.clone(), maximum)];
    limit.terms[0].location = Some(Location::planet("nauvis"));
    u.budgets = vec![bound(limit, maximum)];
    rt.replace_workspace(RuntimeState::new(doc).unwrap())
        .unwrap();
    rt
}

#[test]
fn a_disabled_alias_cannot_make_an_active_recipe_escape_a_hard_budget() {
    let mut rt = duplicate_rows(false, 0.);
    assert!(matches!(
        rt.solve_factory(PROJECT, FACTORY).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    let u = rt.solve_universe(PROJECT, UNIVERSE).unwrap();
    assert!(
        matches!(u.status, UniverseSolveStatus::NotSolved { .. }),
        "{u:?}"
    );
}

#[test]
fn a_disabled_alias_cannot_relabel_the_planet_or_recipe_in_a_solution() {
    let mut rt = duplicate_rows(false, 2.);
    let f = rt.solve_factory(PROJECT, FACTORY).unwrap();
    close(f.report.budgets[0].value, 2.);
    let snapshot = rt.solve_snapshot_inputs(PROJECT, FACTORY).unwrap();
    let game = snapshot.game_state(&snapshot.resolve_accessibility());
    let graph = cluster::extract_factory_graph(&snapshot, &f.status, &game, 15.).unwrap();
    assert!(
        graph
            .nodes
            .iter()
            .any(|m| m.mechanic_id == Some(MechanicId(0)) && m.name == "cheap")
    );
    let u = rt.solve_universe(PROJECT, UNIVERSE).unwrap();
    let UniverseSolveStatus::Solved { mechanics, .. } = &u.status else {
        panic!("{u:?}")
    };
    assert_eq!(mechanics.len(), 1);
    assert_eq!(mechanics[0].location, Location::planet("nauvis"));
    close(u.report.budgets[0].value, 2.);
    for target in [
        AnalysisScope::Factory(FACTORY),
        AnalysisScope::Universe(UNIVERSE),
    ] {
        let snapshot = rt.analysis_snapshot(PROJECT, target).unwrap();
        let report = snapshot
            .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
            .unwrap();
        let AnalysisResult::RecipeLoss(prices) = report.result else {
            panic!()
        };
        close(prices.budgets[0].usage.value, 2.);
        assert_eq!(prices.recipes.len(), 1);
        assert_eq!(prices.recipes[0].recipe, id("cheap"));
    }
}

#[test]
fn two_enabled_aliases_need_distinct_ids_but_file_import_repairs_them() {
    let mut rt = duplicate_rows(true, 2.);
    let before = rt.state().read_snapshot();
    for err in [
        rt.solve_factory(PROJECT, FACTORY).unwrap_err(),
        rt.solve_universe(PROJECT, UNIVERSE).unwrap_err(),
    ] {
        let message = err.to_string();
        assert!(
            message.contains("重复") && message.contains("#0"),
            "{message}"
        );
    }
    for target in [
        AnalysisScope::Factory(FACTORY),
        AnalysisScope::Universe(UNIVERSE),
    ] {
        let snapshot = rt.analysis_snapshot(PROJECT, target).unwrap();
        let err = snapshot
            .analyze(false, &AnalysisQuery::RecipeLoss, |_, _| {})
            .unwrap_err();
        assert!(err.to_string().contains("#0"), "{err}");
    }
    assert_untouched(&rt, &before);
    // The original first row remains addressable, even when a solve was rejected.
    rt.dispatch(AppMessage::Universe {
        project: PROJECT,
        universe: UNIVERSE,
        action: UniverseAction::MechanicList(metatorio_runtime::MechanicListAction::SetEnabled {
            mechanic: MechanicId(0),
            enabled: false,
        }),
    })
    .unwrap();
    let enabled = rt.solve_universe(PROJECT, UNIVERSE).unwrap();
    assert!(matches!(enabled.status, UniverseSolveStatus::Solved { .. }));
    close(enabled.report.budgets[0].value, 0.); // only lean is active
    rt.replace_workspace(RuntimeState::default()).unwrap();
    rt.import_document_value(serde_json::to_value(before.export_document()).unwrap())
        .unwrap();
    assert!(matches!(
        rt.solve_factory(PROJECT, FACTORY).unwrap().status,
        SolveStatus::Solved { .. }
    ));
    assert!(matches!(
        rt.solve_universe(PROJECT, UNIVERSE).unwrap().status,
        UniverseSolveStatus::Solved { .. }
    ));
}
