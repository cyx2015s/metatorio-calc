//! Exercises the downstream provider through public SDK, document commands
//! and (with HiGHS) the native loader. No access to the private compiler.
use super::*;
use metatorio_foundry::game::candidates::{Candidates, Selection};
use metatorio_games::Source;
use serde_json::json;

pub(super) fn variant_order() -> Project {
    let mut p: Project = serde_json::from_str(ORDER).unwrap();
    let mut spare = p.machines[0].clone();
    spare.id = "legacy".into();
    spare.cost = 2.;
    spare.stress = 2.;
    // The better representative comes later, not at the same dense index.
    p.machines.insert(0, spare.clone());
    spare.id = "elsewhere".into();
    spare.network = "aux".into();
    p.machines.push(spare.clone());
    spare.id = "lighter".into();
    spare.network = "mill".into();
    spare.stress = 0.5;
    p.machines.push(spare);
    p
}

#[test]
fn external_frontier_keeps_tradeoffs_networks_and_manual_selection() {
    let mut p = variant_order();
    let games = games();
    let request = |p: &Project, provider: Option<&str>| {
        let data = serde_json::to_string(p).unwrap();
        games
            .open(
                LOADER_ID,
                Source {
                    document: &data,
                    data: None,
                },
                "{}",
            )
            .unwrap()
            .run(Some(Candidates::ID), provider, "{}")
            .unwrap()
    };
    let all = request(&p, None);
    assert_eq!(all.provider.as_deref(), Some("all"));
    assert_eq!(all.result["retained"].as_array().unwrap().len(), 6);
    let shortlist = request(&p, Some("frontier"));
    assert_eq!(
        shortlist.result["retained"],
        json!(["mixer@1", "mixer@2", "mixer@3", "elsewhere", "lighter"])
    );
    // Both mixer@1 and lighter can cover legacy. The frontier keeps the
    // lowest-stress witness seen at or below legacy's cost.
    assert_eq!(
        shortlist.result["covered"],
        json!([{"machine":"legacy","representative":"lighter"}])
    );
    assert_eq!(
        shortlist.result["excluded"],
        json!([{"machine":"cold","reason":"unsupported heat mode"}])
    );

    p.selected_machine = Some("legacy".into());
    let hand = p
        .candidates(
            games
                .select::<Candidates>(Some("frontier"))
                .unwrap()
                .provider,
        )
        .unwrap();
    assert_eq!(hand.retained, ["legacy"]);
    assert!(hand.covered.is_empty());
    assert_eq!(hand.excluded.len(), p.machines.len() - 1);
    p.selected_machine = Some("cold".into());
    assert!(
        p.candidates(&|_| panic!("must validate before generation"))
            .unwrap_err()
            .contains("heat")
    );
}

#[test]
fn no_incomplete_or_unwitnessed_candidate_map_can_reach_a_pricer() {
    let mut project = variant_order();
    project.machines.truncate(2);
    let check = |p: &Project, map: &[usize]| {
        let map = map.to_vec();
        p.candidates(&move |_| Ok(Selection::Representatives(map.clone())))
            .map(|_| ())
    };
    for map in [
        vec![],
        vec![0],
        vec![0, 1, 2],
        vec![2, 1],
        vec![1, 0],
        vec![0, 0],
    ] {
        assert!(
            check(&project, &map).is_err(),
            "incorrectly accepted {map:?}"
        );
    }
    assert!(check(&project, &[1, 1]).is_ok());
    // Each violation alone invalidates the otherwise admissible witness.
    for case in ["network", "stress", "cost", "rate"] {
        let mut altered = project.clone();
        let a = &mut altered.machines[1];
        match case {
            "network" => a.network = "aux".into(),
            "stress" => a.stress = 2.0000000000000004,
            "cost" => a.cost = 2.0000000000000004,
            "rate" => a.speed = 0.9999999999999999,
            _ => unreachable!(),
        }
        assert!(
            check(&altered, &[1, 1])
                .unwrap_err()
                .contains("cannot replace"),
            "{case}"
        );
    }
}

#[cfg(feature = "highs")]
mod on_demand {
    use super::*;
    use metatorio_foundry::{
        Activity,
        game::pricing::{self, Pricer},
    };

    #[test]
    fn every_generator_pricer_pair_matches_the_full_two_network_order() {
        let mut project = variant_order();
        for network in &mut project.networks {
            network.capacity = 300.;
        }
        // Coal counts as both feedstock and fuel. The only feasible
        // allocation uses 600 low-stress mixers plus 150 on the other grid.
        project.recipe.inputs[1].item = project.fuel.item.clone();
        project.supplies[2].cost_per_unit = 2.;
        let compiled = project.compile().unwrap();
        let full = compiled.program().solve(LpSolver::Highs).unwrap();
        assert!((full.cost - (2. * 750. + 2. * 59.375)).abs() < 1e-6);
        let mut games = games();
        for candidates in ["all", "frontier"] {
            games
                .set_preference(
                    LOADER_ID,
                    Candidates::ID,
                    Preference::Provider(candidates.into()),
                )
                .unwrap();
            for pricer in ["scan", "best"] {
                let run = project
                    .plan_on_demand(&games, Some(pricer), Default::default())
                    .unwrap();
                let plan = run.solution().plan();
                assert!((plan.cost - full.cost).abs() < 1e-6);
                for (id, count) in [("lighter", 600.), ("elsewhere", 150.)] {
                    assert!((plan.amounts[&Activity::Mix(id.into())] - count).abs() < 1e-6);
                }
                assert!(
                    (plan.amounts[&Activity::Import(project.fuel.item.clone())] - 59.375).abs()
                        < 1e-6
                );
            }
        }
        project.selected_machine = Some("legacy".into());
        assert!(matches!(
            project.plan_on_demand(&games, None, Default::default()),
            Err(metatorio_solver::Error::Infeasible)
        ));
        project.networks[0].capacity = 1500.;
        let hand = project
            .plan_on_demand(&games, None, Default::default())
            .unwrap();
        assert!(
            (hand.solution().plan().amounts[&Activity::Mix("legacy".into())] - 750.).abs() < 1e-6
        );
    }

    #[test]
    fn the_selected_generator_reduces_the_real_pricing_domain_and_is_pinned_per_session() {
        let mut p: Project = serde_json::from_str(ORDER).unwrap();
        for i in 0..200 {
            let mut extra = p.machines[0].clone();
            extra.id = format!("expensive-{i}");
            extra.cost = 2. + i as f64;
            p.machines.push(extra);
        }
        // Put the dominated machines first. Admitting a prefix is unsafe.
        p.machines.rotate_right(200);
        let raw = serde_json::to_string(&p).unwrap();
        let source = Source {
            document: &raw,
            data: None,
        };
        let seen = Arc::new(AtomicUsize::new(0));
        let counter = seen.clone();
        let base = games();
        let best = base.select::<Pricer>(Some("best")).unwrap().shared();
        let mut app = App::new();
        app.provide::<Provider>(Provider::new::<Pricer>(
            "meter",
            "Meter",
            "Measure actual pricing width",
            Arc::new(move |round| {
                counter.fetch_max(round.omitted().count(), Ordering::Relaxed);
                best(round)
            }),
        ));
        let mut host = app.try_finish(|slots| base.extend(slots)).unwrap();
        host.set_preference(LOADER_ID, Pricer::ID, Preference::Provider("meter".into()))
            .unwrap();
        let original = host.open(LOADER_ID, source, "{}").unwrap();
        host.set_preference(
            LOADER_ID,
            Candidates::ID,
            Preference::Provider("frontier".into()),
        )
        .unwrap();
        let reduced = host.open(LOADER_ID, source, "{}").unwrap();
        let bound = loaders(&host);
        host.set_preference(LOADER_ID, Candidates::ID, Preference::Disabled)
            .unwrap();
        let disabled = host.open(LOADER_ID, source, "{}").unwrap();
        let input = r#"{"allow_approximate":true}"#;
        assert!(
            disabled
                .run(Some(Pricer::ID), Some("best"), input)
                .unwrap_err()
                .contains("candidates")
        );
        assert!(
            disabled
                .run(Some(Candidates::ID), Some("all"), "{}")
                .is_err()
        );
        // Edit only after the host disabled candidates. At 750 SU the
        // order needs 750 slow mixers; the previous 625-unit mix no longer fits.
        let tighten = |session: &metatorio_games::Session| {
            session
                .edited(game::Parameters::ID, None, r#"{"capacity/mill":"750"}"#)
                .unwrap()
                .unwrap()
        };
        let disabled_edit = tighten(&disabled);
        assert!(disabled_edit.run(Some(Pricer::ID), None, input).is_err());
        for (session, cost) in [(&disabled, 625.), (&disabled_edit, 750.)] {
            let reply = session.run(None, None, input).unwrap();
            assert!((reply.result["answer"]["cost"].as_f64().unwrap() - cost).abs() < 1e-6);
        }
        assert_eq!(seen.load(Ordering::Relaxed), 0);
        for (session, count) in [(original, 203), (reduced, 3)] {
            let edited = tighten(&session);
            for (order, cost) in [(&edited, 750.), (&session, 625.)] {
                let reply = order.run(Some(Pricer::ID), None, input).unwrap();
                assert_eq!(reply.provider.as_deref(), Some("meter"));
                assert_eq!(seen.swap(0, Ordering::Relaxed), count);
                assert!((reply.result["answer"]["cost"].as_f64().unwrap() - cost).abs() < 1e-6);
            }
        }
        // A frozen archive includes all 203 compatible machines, regardless
        // of either host's candidate preference.
        let unbound = loaders(&host);
        let archive = project::pack(&unbound, LOADER_ID, &raw, None).unwrap();
        assert_eq!(
            archive,
            project::pack(&bound, LOADER_ID, &raw, None).unwrap()
        );
        let catalog = project::read(&archive, None).unwrap().catalog;
        let model: Value = serde_json::from_str(&catalog).unwrap();
        assert_eq!(model["activities"].as_array().unwrap().len(), 203 + 3);
        let generated = |loader: &Loaders| {
            loader.evaluate_with_export(LOADER_ID, raw.clone(), Mode::ColumnGeneration, true)
        };
        assert_eq!(generated(&unbound).unwrap_err().code, "service-unavailable");
        let report = generated(&bound).unwrap();
        assert_eq!(seen.load(Ordering::Relaxed), 3);
        assert!(
            matches!(report.outcome(), Outcome::Solved { cost, .. } if (*cost - 625.).abs() < 1e-6)
        );
        assert!(matches!(report.export(), Some(NativeExport::Ready { .. })));
    }

    #[test]
    fn invalid_or_missing_candidates_never_fall_back_to_another_planner() {
        let mut host = App::new()
            .add(game::contracts)
            .add(pricing::install)
            .try_finish(Games::assemble)
            .unwrap();
        assert!(
            host.select::<Pricer>(None)
                .unwrap_err()
                .contains("candidates")
        );
        let mut plugin = App::new();
        plugin.provide::<Provider>(
            Provider::new::<Candidates>(
                "broken",
                "Broken",
                "Claim that the cheapest alone is enough",
                Arc::new(|pool| Ok(Selection::Representatives(vec![0; pool.len()]))),
            )
            .preferred(),
        );
        host = plugin.try_finish(|slots| host.extend(slots)).unwrap();
        let client = loaders(&host);
        let evaluate = |mode| client.evaluate(LOADER_ID, ORDER.into(), mode, true);
        assert!(evaluate(Mode::Preview).is_ok());
        assert!(evaluate(Mode::Full(None)).is_ok());
        let fail = evaluate(Mode::ColumnGeneration).unwrap_err();
        assert_eq!(fail.code, "solve-failed");
        assert!(fail.message.contains("cannot replace"));
        let project: Project = serde_json::from_str(ORDER).unwrap();
        let error = project
            .plan_on_demand(&host, None, Default::default())
            .unwrap_err();
        assert!(error.to_string().contains("cannot replace"));
    }
}
