use super::factorio;
use metatorio_core::{
    DualVar, Fuel, LocalActivity, dual_var::role as port, mechanic::MechanicKind,
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, ProjectId, TargetId,
};
use metatorio_factorio_project::{AppDocument, FactoryDocument, ProjectDocument};
use metatorio_runtime::{Runtime, solve::factory_candidates};
use serde_json::{Value, json};
const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);
fn at(t: impl Into<f64>) -> metatorio_core::Temperature {
    metatorio_core::Temperature::new(t.into()).unwrap()
}
fn fluid(name: &str, t: impl Into<f64>) -> DualVar {
    DualVar::fluid(name.into(), at(t).point())
}
fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-7, "{actual} vs {expected}");
}

fn load(store: PrototypeStore, input: DualVar, output: Option<(DualVar, f64)>) -> Runtime {
    let mut project = ProjectDocument {
        id: P,
        context_id: Some("mod".into()),
        ..Default::default()
    };
    project.settings.all_accessible = true;
    project.settings.solver = metatorio_solver::LpSolver::Highs;
    let mut f = FactoryDocument {
        id: F,
        strict_source: true,
        ..Default::default()
    };
    f.settings.planet = Some("nauvis".into());
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(3),
        flow: input.into(),
        penalty: 0.,
    });
    if let Some((flow, amount)) = output {
        f.targets.push(FlowTarget {
            id: TargetId(4),
            flow: flow.into(),
            amount,
        });
    }
    project.scopes.push(f);
    let mut rt = Runtime::from_document(AppDocument::from_projects(vec![project])).unwrap();
    rt.install_context("mod".into(), store).unwrap();
    rt
}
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

    let rt = load(factorio::load(MODDED).store, key.clone(), None);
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
    let mut rt = load(
        factorio::VANILLA.clone(),
        fluid("steam", 165),
        Some((DualVar::fluid_heat("steam".into()), 30_000.)),
    );
    rt.auto_plan(P, F).unwrap();
    let saved = rt.solve(P, F).unwrap();
    assert!(
        matches!(saved.status,metatorio_factorio_engine::SolveStatus::Solved{cost,..} if cost.abs()<1e-7)
    );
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

        let mut rt = load(
            store,
            fluid(carrier, 25),
            Some((DualVar::electricity(), power)),
        );
        let result = rt.auto_plan(P, F).unwrap();
        assert!(
            matches!(result.status,metatorio_factorio_engine::SolveStatus::Solved{cost,..} if (cost-area).abs()<1e-7)
        );
        d["planet"]["nauvis"]["map_gen_settings"]["autoplace_settings"]["tile"]["settings"] =
            json!({(blocked):{}});

        let rt = load(PrototypeStore::load(&d).unwrap(), fluid(carrier, 25), None);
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
