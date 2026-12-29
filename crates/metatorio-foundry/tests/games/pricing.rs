use super::*;
use metatorio_foundry::{
    Activity, Resource, Stack,
    game::pricing::{Pricer, Round},
};
use metatorio_solver::{
    Error,
    master::{GenerationLimits, Phase},
};

fn order() -> Project {
    serde_json::from_str(ORDER).unwrap()
}

#[test]
fn changing_cost_units_does_not_turn_an_expensive_mixer_into_an_optimum() {
    let mut project = order();
    project.networks[0].capacity = 3000.;
    let games = games();
    for unit in [1., 1e-10, 1e-15] {
        for cheapest in 0..3 {
            for (i, machine) in project.machines.iter_mut().enumerate() {
                // Costs per unit of speed differ by an order of magnitude.
                machine.cost = machine.speed * if i == cheapest { unit } else { 10. * unit };
            }
            for policy in ["scan", "best"] {
                let solved = project.plan_on_demand(&games, Some(policy), Default::default());
                match solved {
                    Ok(allocation) => {
                        let cost = allocation.solution().plan().cost / unit;
                        assert!(
                            (cost - 750.).abs() < 1e-5,
                            "{policy} {cheapest} {unit}: {cost}"
                        );
                    }
                    Err(Error::Infeasible | Error::Unbounded) => panic!("a bounded feasible order"),
                    Err(error) => assert!(unit < 1. && !error.to_string().is_empty(), "{error}"),
                }
            }
        }
    }
}

fn compare(project: &Project, provider: &str) {
    let compiled = project.compile().unwrap();
    let full = compiled.program().solve(LpSolver::Highs).unwrap();
    let allocation = project
        .plan_on_demand(&games(), Some(provider), Default::default())
        .unwrap();
    let solved = allocation.solution();
    assert!(std::ptr::eq(solved.project(), project));
    let lazy = solved.plan();
    assert!(lazy.column_generation && lazy.pricing_passes > 0);
    assert!((lazy.cost - full.cost).abs() < 1e-6);
    assert!(lazy.max_violation < 1e-6);
    assert_eq!(lazy.totals.len(), full.totals.len());
    for (key, total) in &full.totals {
        assert!((lazy.totals[key] - total).abs() < 1e-6, "{key:?}");
    }
    for column in compiled.program().activities() {
        let amount = |map: &metatorio_solver::activities::PlanValues<Resource, Activity>| {
            map.amounts.get(column.key).copied().unwrap_or(0.)
        };
        assert!(
            (amount(lazy) - amount(&full)).abs() < 1e-6,
            "{:?}",
            column.key
        );
    }
}

#[test]
fn on_demand_balance_uses_the_submitted_net_coefficient_before_scaling() {
    let mut project = order();
    project.selected_machine = Some("mixer@1".into());
    project.ticks_per_second = 1.try_into().unwrap();
    project.recipe.ticks = 4.try_into().unwrap();
    project.fuel.burn_ticks = 5.try_into().unwrap();
    project.target_per_second = 1.5;
    let coal = project.fuel.item.clone();
    project.recipe.inputs[1] = Stack {
        item: coal.clone(),
        count: 2.try_into().unwrap(),
    };

    let allocation = project
        .plan_on_demand(&games(), Some("scan"), Default::default())
        .unwrap();
    let plan = allocation.solution().plan();
    let load = plan.amounts[&Activity::Mix("mixer@1".into())];
    let bought = plan.amounts[&Activity::Import(coal.clone())];
    // 2 coal per four ticks as feedstock, 1 per five as fuel. At load 3
    // the LP uses (0.5 + 0.2) * 3, which differs from 0.5 * 3 + 0.2 * 3.
    let per_mixer = 0.5 + 0.2;
    assert!((load - 3.).abs() < 1e-9);
    assert_eq!(
        plan.totals[&Resource::Material(coal)],
        bought - per_mixer * load
    );
}

#[test]
fn two_pricers_match_the_full_program_with_repeated_materials_and_real_input_prices() {
    let mut project = order();
    for (i, supply) in project.supplies.iter_mut().enumerate() {
        supply.cost_per_unit = i as f64 + 1.;
    }
    // Coal is consumed both as a feedstock and in the heater.
    project.recipe.inputs[1] = Stack {
        item: project.fuel.item.clone(),
        count: 2.try_into().unwrap(),
    };
    for provider in ["scan", "best"] {
        compare(&project, provider);
        let plan = project
            .plan_on_demand(&games(), Some(provider), Default::default())
            .unwrap();
        let needs = &plan.solution().plan().amounts;
        assert!((needs[&Activity::Import(project.fuel.item.clone())] - 109.375).abs() < 1e-6);
        assert!((plan.solution().plan().cost - (625. + 50. + 109.375 * 3.)).abs() < 1e-6);
    }
    project.selected_machine = Some("mixer@2".into());
    assert!(matches!(
        project.plan_on_demand(&games(), None, Default::default()),
        Err(Error::Infeasible)
    ));
    project.networks[0].capacity = 1500.;
    compare(&project, "best");
    project.selected_machine = Some("cold".into());
    assert!(
        project
            .plan_on_demand(&games(), None, Default::default())
            .unwrap_err()
            .to_string()
            .contains("heat")
    );
}

#[test]
fn best_bid_plugin_leaves_expensive_alternatives_out_and_reuses_the_export_contract() {
    let mut project = order();
    for i in 0..200 {
        let mut extra = project.machines[0].clone();
        extra.id = format!("expensive-{i}");
        extra.cost = 100. + i as f64;
        project.machines.push(extra);
    }
    compare(&project, "best");
    let games = games();
    let plan = project
        .plan_on_demand(&games, Some("best"), Default::default())
        .unwrap();
    let actual = plan.solution().plan();
    assert!((actual.cost - 625.).abs() < 1e-6);
    // Three mandatory purchase columns, at most three of the 203 mixers.
    assert!(actual.submitted <= 6, "submitted {}", actual.submitted);
    assert!(!actual.amounts.contains_key(&Activity::Mix("cold".into())));
    for (id, expected) in [("mixer@1", 500.), ("mixer@2", 125.)] {
        assert!((actual.amounts[&Activity::Mix(id.into())] - expected).abs() < 1e-6);
    }
    let reserve = games.select::<Export>(Some("reserve")).unwrap();
    let output = ready((reserve.provider)(plan.solution()));
    assert_eq!(output[0]["network"], "mill");
    assert!(output[0]["free_su"].as_f64().unwrap().abs() < 1e-6);
}

fn failure(
    project: &Project,
    policy: impl Fn(&Round<'_, '_>) -> Result<Vec<usize>, Error> + Send + Sync + 'static,
) -> String {
    let mut app = App::new().add(game::install);
    app.provide::<Provider>(Provider::new::<Pricer>(
        "broken",
        "Broken",
        "Fault injection",
        Arc::new(policy),
    ));
    let games = app.try_finish(Games::assemble).unwrap();
    let error = project
        .plan_on_demand(&games, Some("broken"), Default::default())
        .unwrap_err();
    assert!(!matches!(error, Error::Infeasible | Error::Unbounded));
    error.to_string()
}

#[test]
fn a_partial_pricer_cannot_certify_either_phase_or_publish_invalid_keys() {
    let mut project = order();
    assert!(failure(&project, |_| Ok(vec![])).contains("omitted improving"));
    // The first mixer can satisfy the whole order alone at cost 750.
    // Stopping there would hide the optimum of 625.
    assert!(
        failure(&project, |round| {
            assert!(round.price(&Resource::Stress("mill".into())).is_ok());
            assert!(round.price(&Resource::Stress("absent".into())).is_err());
            Ok(if round.phase() == Phase::Feasibility {
                vec![0]
            } else {
                vec![]
            })
        })
        .contains("omitted improving")
    );
    assert!(failure(&project, |_| Ok(vec![usize::MAX])).contains("unknown"));
    assert!(failure(&project, |_| Ok(vec![0, 0])).contains("duplicate"));
    assert!(failure(&project, |r| Ok(vec![0; r.limit() + 1])).contains("limit"));
    assert!(failure(&project, |_| Err(Error::Infeasible)).contains("provider"));
    let limits = GenerationLimits {
        max_passes: 1,
        batch_size: 1,
    };
    assert!(
        project
            .plan_on_demand(&games(), Some("scan"), limits)
            .unwrap_err()
            .to_string()
            .contains("incomplete")
    );
    project.machines[1].cost = 100.;
    assert!(
        failure(&project, |r| Ok(vec![r.omitted().next().unwrap().0])).contains("no improving")
    );
}

#[test]
fn bad_input_or_disabled_pricing_does_not_switch_to_another_method() {
    let mut project = order();
    let mut host = games();
    host.set_preference(LOADER_ID, Pricer::ID, Preference::Disabled)
        .unwrap();
    assert!(
        project
            .plan_on_demand(&host, Some("scan"), Default::default())
            .is_err()
    );
    assert!(project.compile().unwrap().solve(LpSolver::Highs).is_ok());
    let reject = |p: &Project| {
        let message = p.compile().unwrap_err();
        assert!(
            p.plan_on_demand(&games(), None, Default::default())
                .unwrap_err()
                .to_string()
                .contains(&message)
        );
    };
    project.supplies.push(project.supplies[0].clone());
    reject(&project);
    project.supplies.pop();
    project.networks.push(project.networks[0].clone());
    reject(&project);
    project.networks.pop();
    project.machines[3].footprint.north_inputs = vec![0, 0];
    reject(&project);
}

#[test]
fn native_loader_uses_the_frozen_pricer_only_after_consent_and_revision_checks() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut app = App::new().add(game::install);
    app.provide::<Provider>(Provider::new::<Pricer>(
        "one",
        "One",
        "One improvement per reoptimization",
        Arc::new(move |round| {
            counter.fetch_add(1, Ordering::Relaxed);
            for (key, _) in round.omitted() {
                if round.reduced_cost(key)? < 0. {
                    return Ok(vec![key]);
                }
            }
            Ok(vec![])
        }),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference(LOADER_ID, Pricer::ID, Preference::Provider("one".into()))
        .unwrap();
    let enabled = loaders(&games);
    games
        .set_preference(LOADER_ID, Pricer::ID, Preference::Disabled)
        .unwrap();
    let disabled = loaders(&games);

    let reviewed = enabled
        .evaluate(LOADER_ID, ORDER.into(), Mode::Preview, false)
        .unwrap();
    let revision = Some(reviewed.revision());
    enabled
        .compile(LOADER_ID, ORDER.into(), revision, true)
        .unwrap();
    let full = enabled
        .evaluate(LOADER_ID, ORDER.into(), Mode::Full(None), true)
        .unwrap();
    assert_eq!(
        enabled
            .evaluate(LOADER_ID, ORDER.into(), Mode::ColumnGeneration, false)
            .unwrap_err()
            .code,
        "approximation-not-authorized"
    );
    let changed = ORDER.replace("target_per_second\": 100", "target_per_second\": 10000");
    let request = Evaluation::new(Mode::ColumnGeneration)
        .allow_approximate(true)
        .expect_revision(revision);
    assert_eq!(
        enabled.run(LOADER_ID, changed, request).unwrap_err().code,
        "stale-preview"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let optimized = enabled
        .evaluate_with_export(LOADER_ID, ORDER.into(), Mode::ColumnGeneration, true)
        .unwrap();
    assert!(
        calls.load(Ordering::Relaxed) > 0,
        "native loader bypassed its selected game pricer"
    );
    assert_eq!(optimized.revision(), full.revision());
    assert!(
        matches!(optimized.outcome(), Outcome::Solved { cost, .. } if (*cost - 625.).abs() < 1e-5)
    );
    assert!(matches!(
        optimized.export(),
        Some(NativeExport::Ready { .. })
    ));
    assert_eq!(
        disabled
            .evaluate(LOADER_ID, ORDER.into(), Mode::ColumnGeneration, true)
            .unwrap_err()
            .code,
        "service-unavailable"
    );
    let full = disabled
        .evaluate(LOADER_ID, ORDER.into(), Mode::Full(None), true)
        .unwrap();
    assert_eq!(optimized.revision(), full.revision());
    let archive = project::pack(&disabled, LOADER_ID, ORDER, revision).unwrap();
    let recovery = project::read(&archive, None).unwrap();
    let finite = Loaders::portable()
        .evaluate(DEFAULT_ID, recovery.catalog, Mode::ColumnGeneration, true)
        .unwrap();
    assert_eq!(finite.revision(), full.revision());
}

#[test]
fn a_bad_native_pricer_fails_instead_of_falling_back_to_the_finite_search() {
    let mut app = App::new().add(game::install);
    app.provide::<Provider>(Provider::new::<Pricer>(
        "lie",
        "Lie",
        "Claim complete coverage",
        Arc::new(|_| Ok(vec![])),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    games
        .set_preference(LOADER_ID, Pricer::ID, Preference::Provider("lie".into()))
        .unwrap();
    let failure = loaders(&games)
        .evaluate_with_export(LOADER_ID, ORDER.into(), Mode::ColumnGeneration, true)
        .unwrap_err();
    assert_eq!(failure.code, "solve-failed");
    assert!(failure.message.contains("incomplete pricing"));
}
