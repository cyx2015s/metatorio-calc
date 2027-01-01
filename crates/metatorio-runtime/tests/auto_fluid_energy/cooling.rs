//! Cooling releases usable heat even when no explicit heat extractor survives.
use super::*;
use metatorio_core::Resource;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_model::FlowTarget;

const RELEASED: f64 = (500. - 165.) * 200.;

fn dump() -> Value {
    json!({
        "planet":{"nauvis":{}, "remote":{}},
        "quality":{"normal":{"level":0}},
        "fluid":{
            "steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"},
            "brine":{"default_temperature":25,"max_temperature":125,"heat_capacity":"100J"}
        }
    })
}

fn heat(filter: &str) -> DualVar {
    DualVar::fluid_heat(filter.into())
}

fn cooling(filter: &str, site: &str) -> ProjectDocument {
    // One hot unit enters via a direct negative target (a signed expression
    // for the universe). It must leave as one cold unit, never be consumed.
    let mut p = signed_project(fluid("steam", 500), 1., (fluid("steam", 165), 1.));
    let f = p.factories_mut().next().unwrap();
    f.strict_sink = true;
    f.targets.push(FlowTarget {
        id: TargetId(15),
        flow: heat(filter).into(),
        amount: RELEASED,
    });
    let u = p.factories_mut().last().unwrap();
    u.strict_sink = true;
    u.targets.push(FlowTarget {
        id: TargetId(25),
        flow: Resource::new(Location::planet(site), heat(filter)),
        amount: RELEASED,
    });
    p
}

#[test]
fn cooling_alone_can_supply_named_or_unfiltered_heat() {
    for filter in ["steam", ""] {
        let rt = install(&dump(), cooling(filter, "nauvis"));
        assert!(factory_scope(&rt).is_empty() && universe_scope(&rt).is_empty());
        let local = rt.solve(P, F).unwrap().into_result();
        let global = rt.solve(P, U).unwrap().into_result();
        let normalized = &global.report.transfers;
        assert_eq!(normalized, &local.report.transfers);
        let at = |flow| Resource::new(Location::planet("nauvis"), flow);
        let release = &normalized[0];
        assert_eq!(release.from, at(fluid("steam", 500)));
        assert_eq!(release.to, at(fluid("steam", 165)));
        close(release.amount, 1.);
        let (port, watts) = release.heat.as_ref().unwrap();
        assert_eq!(*port, at(heat("steam")));
        close(*watts, RELEASED);
        if filter.is_empty() {
            let merge = &normalized[1];
            assert_eq!(merge.from, at(heat("steam")));
            assert_eq!(merge.to, at(heat("")));
            close(merge.amount, RELEASED);
            assert!(merge.heat.is_none());
        }
        assert_eq!(normalized.len(), 1 + usize::from(filter.is_empty()));
        let SolveStatus::Solved {
            cost,
            mechanics,
            flows,
        } = local.status
        else {
            panic!("missing cooling route for filter {filter:?}")
        };
        close(cost, 0.);
        assert!(mechanics.is_empty());
        close(
            flows
                .iter()
                .find(|f| f.resource.is_balance(&at(heat(filter))))
                .unwrap()
                .amount,
            RELEASED,
        );

        let SolveStatus::Solved {
            cost,
            mechanics,
            flows,
        } = global.status
        else {
            panic!("missing located cooling route for filter {filter:?}")
        };
        close(cost, 0.);
        assert!(mechanics.is_empty());
        let key = Resource::new(Location::planet("nauvis"), heat(filter));
        close(
            flows
                .iter()
                .find(|f| f.resource.is_balance(&key))
                .unwrap()
                .amount,
            RELEASED,
        );
    }
}

#[test]
fn cooling_cannot_supply_a_different_filter_or_a_different_planet() {
    let rt = install(&dump(), cooling("brine", "nauvis"));
    assert!(matches!(
        rt.solve(P, F).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    for (filter, site) in [("brine", "nauvis"), ("", "remote")] {
        let rt = install(&dump(), cooling(filter, site));
        assert!(matches!(
            rt.solve(P, U).unwrap().status,
            SolveStatus::NotSolved { .. }
        ));
    }
}

#[test]
fn different_fluids_merge_only_once_and_only_at_their_own_site() {
    for (site, wanted, feasible) in [
        ("nauvis", RELEASED + 10_000., true),
        ("nauvis", RELEASED + 10_001., false),
        ("remote", RELEASED + 10_000., false),
    ] {
        let mut p = cooling("", "nauvis");
        let u = p.factories_mut().last().unwrap();
        u.targets[1].amount = wanted;
        // 125 -> 25 at 100 J/K supplies another 10 kW at this site.
        for (id, temperature, amount) in [(26, 125, -1.), (27, 25, 1.)] {
            u.targets.push(FlowTarget {
                id: TargetId(id),
                flow: Resource::new(Location::planet(site), fluid("brine", temperature)),
                amount,
            });
        }
        let rt = install(&dump(), p);
        let result = rt.solve(P, U).unwrap();
        assert_eq!(
            matches!(result.status, SolveStatus::Solved { .. }),
            feasible,
            "{result:?}"
        );
    }
}

#[test]
fn both_planners_replay_cooling_without_retaining_idle_heat_extractors() {
    for mode in [PlanMode::Optimized, PlanMode::Physical] {
        for strict in [false, true] {
            let mut p = energy_project(
                fluid("steam", 500),
                &[(fluid("steam", 165), 1.), (heat(""), RELEASED)],
            );
            p.settings.solver = LpSolver::Highs;
            let (local, universe) = crate::planner::paired(&mut p);
            local.strict_sink = strict;
            universe.strict_sink = strict;
            // Direct extraction consumes a second purchase. Cooling alone
            // achieves the lower bound set by the single cold fluid target.
            local.external_inputs[0].penalty = 7.;
            universe.external_inputs[0].penalty = 7.;
            let mut rt = install(&dump(), p);
            mode.install(&mut rt);
            let f = rt.auto_plan(P, F).unwrap().into_result();
            let u = rt.auto_plan(P, U).unwrap().into_result();
            expect_cost(f.status, u.status, 7.);
            assert_eq!(f.report.conversion_witnesses, None);
            assert_eq!(u.report.conversion_witnesses, None);
            assert!(factory_scope(&rt).is_empty() && universe_scope(&rt).is_empty());
            expect_cost(
                rt.solve(P, F).unwrap().into_result().status,
                rt.solve(P, U).unwrap().into_result().status,
                7.,
            );
        }
    }
}
