use super::*;

#[test]
#[ignore = "loads the repository's heavy mod pack"]
fn se_transmitter_candidates_pay_for_the_filtered_fuel_directly() {
    use metatorio_core::{Context, GameState, expand::expand};
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/data-raw-dump-heavily-modded.json");
    let dump: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let name = "se-energy-transmitter-fluid";
    let key = fluid(name, 15);
    let rt = make_runtime(&dump, key.clone(), &[]);
    let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
    let candidates = factory_candidates(&snapshot).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&snapshot.store, &game);
    let mut checked = 0;
    for m in &candidates {
        let Mechanic::Boiler(b) = m else { continue };
        if b.boiler.id != "se-energy-transmitter-chamber" || b.fluid == name {
            continue;
        }
        assert_eq!(
            b.fuel,
            Some(Fuel::Fluid {
                fluid: name.into(),
                temperature: None
            })
        );
        let expanded = expand([((), m)], &ctx);
        let [v] = expanded.variables.as_slice() else {
            panic!("failed to expand {b:?}")
        };
        // 100 MW / 1 GJ per unit. Checks prototype interpretation only,
        // not the mod's scripted behaviour or factorio's inferred rate.
        close(v.flow[&key], -0.1);
        assert!(
            !v.flow
                .keys()
                .any(|k| matches!(k, DualVar::FluidFuel { .. }))
        );
        checked += 1;
    }
    assert!(checked > 0, "no transmitter candidate");
}

#[test]
#[ignore = "loads the repository's vanilla dump and enumerates every accessible planet"]
fn vanilla_165_degree_steam_supplies_30_kj_without_equipment() {
    use metatorio_runtime::analysis::{Budget, Indicator, Resource};
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let dump: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut p = energy_project(
        fluid("steam", 165),
        &[(
            DualVar::FluidHeat {
                filter: "steam".into(),
            },
            30_000.,
        )],
    );
    let budget = Budget {
        metric: Indicator::Machines,
        min: None,
        max: Some(0.),
        penalty: None,
    };
    p.settings.solver = LpSolver::Highs;
    // Without a steam limit the model can also cool 165 to 100 and
    // consume 30/13 units per second, wasting the remaining heat.
    let supply = |location| Budget {
        metric: Indicator::Supply(Resource {
            location,
            flow: fluid("steam", 165),
        }),
        min: None,
        max: Some(1.),
        penalty: None,
    };
    p.factories[0].budgets = vec![budget.clone(), supply(None)];
    p.universes[0].budgets = vec![budget, supply(Some(Location::planet("nauvis")))];
    let mut rt = install(&dump, p);
    let f = rt.auto_plan(P, F);
    let u = rt.auto_plan_universe(P, U);
    assert!(
        f.is_ok() && u.is_ok(),
        "ordinary={:?}, universe={:?}",
        f.as_ref().err(),
        u.as_ref().err()
    );
    let factory = factory_scope(&rt);
    let universe = universe_scope(&rt);
    let convert = |row: state::read::ReadRow<'_>| {
        row.local().is_some_and(|m| {
            m.kind == MechanicKind::FluidHeat
                && m.fluid.is_some_and(|id| id == "steam")
                && m.input == Some(&Some(165))
        })
    };
    assert!(
        factory.rows().any(convert),
        "factory {:?}, universe {:?}, f status {:?}",
        factory.rows().map(|r| r.local()).collect::<Vec<_>>(),
        universe
            .rows()
            .map(|r| (r.location, r.local()))
            .collect::<Vec<_>>(),
        f.as_ref().unwrap().status
    );
    assert!(
        universe
            .rows()
            .any(|r| { r.location == Some(&Location::planet("nauvis")) && convert(r) })
    );
    let SolveStatus::Solved { cost, .. } = f.unwrap().status else {
        panic!()
    };
    close(cost, 0.);
    let UniverseSolveStatus::Solved { cost, .. } = u.unwrap().status else {
        panic!()
    };
    close(cost, 0.);
}
