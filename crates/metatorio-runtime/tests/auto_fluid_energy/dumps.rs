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
    let mut rt = make_runtime(
        &dump,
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
    let p = &mut rt.state.document.projects[0];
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
    let f = rt.auto_plan(P, F);
    let u = rt.auto_plan_universe(P, U);
    assert!(
        f.is_ok() && u.is_ok(),
        "ordinary={:?}, universe={:?}",
        f.as_ref().err(),
        u.as_ref().err()
    );
    let p = &rt.state.document.projects[0];
    let convert = |m: &Mechanic| matches!(m,Mechanic::FluidHeat(h) if h.fluid=="steam"&&h.temperature==Some(165));
    assert!(
        p.factories[0]
            .mechanics
            .iter()
            .any(|m| convert(&m.mechanic)),
        "factory {:?}, universe {:?}, f status {:?}",
        p.factories[0].mechanics,
        p.universes[0].mechanics,
        f.as_ref().unwrap().status
    );
    assert!(
        p.universes[0]
            .mechanics
            .iter()
            .any(|m| matches!(&m.mechanic,LocatedMechanic::Local(local)
        if local.location==Location::planet("nauvis") && convert(&local.mechanic)))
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
