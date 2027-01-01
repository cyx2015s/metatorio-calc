use super::*;
use metatorio_core::dual_var::role as port;
use metatorio_factorio_engine::SolveStatus;

#[path = "../../../../tests/support/factorio.rs"]
mod factorio;

const MODDED: &str = "data-raw-dump-heavily-modded.json";

#[test]
#[ignore = "loads the repository's heavy mod pack"]
fn k2_receivers_cannot_return_energy_to_a_solar_grid() {
    use metatorio_core::{Context, GameState, SolarMechanic, solar_balance};
    let store = factorio::load(MODDED).store;
    let game = GameState::default();
    let ctx = Context::new(&store, &game);
    let balance = |panel: &str, cell: &str| {
        solar_balance(
            &ctx,
            &SolarMechanic {
                solar_panel: panel.into(),
                accumulator: cell.into(),
            },
        )
    };
    // The K2 100 kW panel needs 7.056 MJ on a 420 s cycle.
    let valid = balance("solar-panel", "accumulator").unwrap();
    close(valid.average_power, 70_000.);
    close(valid.recommended_accumulators, 0.7056);
    for cell in ["kr-intergalactic-transceiver", "kr-planetary-teleporter"] {
        let source = &store
            .entity(cell)
            .unwrap()
            .component::<metatorio_data::AccumulatorComponent>()
            .unwrap()
            .energy_source;
        assert!(source.buffer_capacity.unwrap().amount > 0.);
        assert_eq!(source.output_flow_limit.unwrap().amount, 0.);
        assert!(balance("solar-panel", cell).is_none());
        let steady = balance("kr-wind-turbine", cell).unwrap();
        close(steady.average_power, 20_000.);
        close(steady.recommended_accumulators, 0.);
    }
}

#[test]
#[ignore = "loads the repository's heavy mod pack"]
fn se_transmitter_candidates_pay_for_the_filtered_fuel_directly() {
    use metatorio_core::{Context, GameState, expand::expand};
    let name = "se-energy-transmitter-fluid";
    let key = fluid(name, 15);
    let rt = install_store(
        factorio::load(MODDED).store,
        energy_project(key.clone(), &[]),
    );
    let snapshot = rt.factory_snapshot(P, F).unwrap();
    let candidates = factory_candidates(&snapshot).unwrap();
    let game = GameState::default();
    let ctx = Context::new(&snapshot.store, &game);
    let mut checked = 0;
    for m in &candidates {
        let b = m.components();
        if b.kind != MechanicKind::Boiler
            || b.machine.unwrap().id != "se-energy-transmitter-chamber"
            || b.fluid.unwrap() == name
        {
            continue;
        }
        assert_eq!(
            b.references().fuel,
            Some(&Fuel::Fluid {
                fluid: name.into(),
                temperature: None
            })
        );
        let expanded = expand([((), &m.activity)], &ctx);
        let [v] = expanded.variables.as_slice() else {
            panic!("failed to expand {b:?}")
        };
        // 100 MW / 1 GJ per unit. Checks prototype interpretation only,
        // not the mod's scripted behaviour or factorio's inferred rate.
        close(v.flow[&key], -0.1);
        assert!(!v.flow.keys().any(|k| k.is::<port::FluidFuel>()));
        checked += 1;
    }
    assert!(checked > 0, "no transmitter candidate");
}

#[test]
#[ignore = "loads the repository's vanilla dump and enumerates every accessible planet"]
fn vanilla_165_degree_steam_supplies_30_kj_without_equipment() {
    use metatorio_core::Resource;
    use metatorio_factorio_model::budget::{Budget, Indicator};
    let mut p = energy_project(
        fluid("steam", 165),
        &[(DualVar::fluid_heat("steam".into()), 30_000.)],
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
            dimensions: Default::default(),
            location,
            flow: fluid("steam", 165),
        }),
        min: None,
        max: Some(1.),
        penalty: None,
    };
    let (ground, remote) = crate::planner::paired(&mut p);
    ground.budgets = vec![budget.clone(), supply(None)];
    remote.budgets = vec![budget, supply(Some(Location::planet("nauvis")))];
    let mut rt = install_store(factorio::VANILLA.clone(), p);
    let f = rt.auto_plan(P, F);
    let u = rt.auto_plan(P, U);
    assert!(
        f.is_ok() && u.is_ok(),
        "ordinary={:?}, universe={:?}",
        f.as_ref().err(),
        u.as_ref().err()
    );
    let factory = factory_scope(&rt);
    let universe = universe_scope(&rt);
    let convert = |row: state::read::ReadRow<'_>| {
        let m = row.content;
        m.kind == MechanicKind::FluidHeat
            && m.fluid.is_some_and(|id| id == "steam")
            && m.input == Some(&Some(165.into()))
    };
    assert!(
        factory.rows().any(convert),
        "factory {:?}, universe {:?}, f status {:?}",
        factory.rows().map(|r| r.content).collect::<Vec<_>>(),
        universe
            .rows()
            .map(|r| (r.location, r.content))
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
    let SolveStatus::Solved { cost, .. } = u.unwrap().status else {
        panic!()
    };
    close(cost, 0.);
}

#[test]
#[ignore = "loads two unfiltered generators and their fluids from the repository's heavy mod pack"]
fn se_and_k2_fluid_burners_convert_the_expected_amount_without_a_filter() {
    use metatorio_core::{Context, GameState, GeneratorMechanic, expand::expand};
    let data: Value = serde_json::from_slice(&factorio::read(MODDED)).unwrap();
    for (id, carrier, usage, power, area) in [
        ("se-fluid-burner-generator", "kr-hydrogen", 40., 2e6, 15.),
        ("kr-gas-power-station", "petroleum-gas", 5., 4.5e6, 25.),
    ] {
        // Actual collision masks on a one-tile test site. This isolates the
        // generator from competing recipes without ignoring placement rules.
        let ground = "grass-1";
        let orbit = "se-space-platform-scaffold";
        let (tile, blocked) = if id.starts_with("se-") {
            (orbit, ground)
        } else {
            (ground, orbit)
        };
        let mut d = json!({"quality":{"normal":{"level":0}},
            "planet":{"nauvis":{"map_gen_settings":{"autoplace_settings":{"tile":{"settings":{(tile):{}}}}}}},
            "tile":{(tile):data["tile"][tile],(blocked):data["tile"][blocked]},
            "fluid":{(carrier):data["fluid"][carrier]},
            "generator":{(id):data["generator"][id]}});
        let expected = LocalActivity::generator(GeneratorMechanic {
            generator: id.into(),
            fluid: carrier.into(),
            temperature: None,
        });
        let store = PrototypeStore::load(&d).unwrap();
        let game = GameState::default();
        let e = expand([((), &expected)], &Context::new(&store, &game));
        let [col] = e.variables.as_slice() else {
            panic!("{id}")
        };
        close(col.flow[&DualVar::electricity()], power);
        close(
            col.flow
                .iter()
                .filter(|(key, _)| key.get::<port::Fluid>().is_some_and(|f| f.name == carrier))
                .map(|(_, &v)| v)
                .sum(),
            -usage,
        );
        if id.starts_with("kr-") {
            close(
                col.flow[&DualVar::pollution("pollution".into())],
                30. / 60. * 1.25,
            );
        }
        check_column(
            &d,
            energy_project(fluid(carrier, 25), &[(DualVar::electricity(), power)]),
            expected.clone(),
            area,
        );
        d["planet"]["nauvis"]["map_gen_settings"]["autoplace_settings"]["tile"]["settings"] =
            json!({(blocked):{}});
        let rt = make_runtime(&d, fluid(carrier, 25), &[]);
        let candidates = factory_candidates(&rt.factory_snapshot(P, F).unwrap()).unwrap();
        assert!(
            !candidates
                .iter()
                .map(|m| &m.activity)
                .any(|m| m == &expected),
            "{id} on {blocked}"
        );
    }
}
