//! The only test data shared with the material router are the prototype
//! catalog, LP harness and a mixed-site fixture. There is no recipe in the
//! standalone factories.
mod energy;

use super::*;
use crate::{
    Blueprint, Planner, ProductionDemand, Proposal, build_with_planners, schema::BlueprintEntity,
    standard_planners, verify_generated,
};
use metatorio_core::mechanic::{BoilerMechanic, Fuel, GeneratorMechanic, SpoilMechanic};
use std::sync::Arc;

fn site(machine: LocalActivity, target: DualVar, amount: f64) -> FactoryDocument {
    let mut f = FactoryDocument {
        id: FactoryId(2),
        strict_source: true,
        strict_sink: true,
        mechanics: vec![MechanicEntry {
            id: MechanicId(5),
            mechanic: machine,
            enabled: true,
        }]
        .into(),
        targets: vec![FlowTarget {
            id: TargetId(3),
            flow: target,
            amount,
        }],
        ..Default::default()
    };
    f.settings.planet = Some("nauvis".into());
    f
}

fn aging() -> FactoryDocument {
    let bacteria = IdWithQuality::new("iron-bacteria", "legendary");
    let mut f = site(
        LocalActivity::spoil(SpoilMechanic {
            item: bacteria.clone(),
        }),
        DualVar::Item(IdWithQuality::new("iron-ore", "legendary")),
        50.,
    );
    let input = DualVar::Item(bacteria);
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(4),
        flow: input.clone(),
        penalty: 1.,
    });
    f.budgets.push(floor(source(input), 50.));
    f
}

fn sunny() -> FactoryDocument {
    site(
        LocalActivity::solar(SolarMechanic {
            solar_panel: id("solar-panel"),
            accumulator: id("accumulator"),
        }),
        DualVar::Electricity,
        423_000.,
    )
}

#[test]
fn aging_uses_stock_lifetime_and_actual_capacity_not_an_invented_recipe() {
    let (store, ports) = &*DATA;
    let f = aging();
    let (game, solved, snapshot) = solve(&f);
    let src =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    // 60 s × 2.5 legendary × 50/s, no hardcoded chest stack or duration.
    let [row] = src.rows() else { panic!() };
    assert!((row.sol.amount - 7500.).abs() < 1e-8, "{row:?}");
    let cut = src.boundary([MechanicId(5)]).unwrap();
    assert_eq!(cut.planet.as_deref(), Some("nauvis"));
    assert_eq!(cut.flows.len(), 2);
    let ore = cut
        .flows
        .iter()
        .find(|p| p.flow == f.targets[0].flow)
        .unwrap();
    assert!((ore.output - 50.).abs() < 1e-9 && ore.input == 0.);
    assert_eq!(ore.goal, Some(50.));
    let opts = LayoutOptions::default();
    let bp = build_with_planners(&src, &opts, &standard_planners(), None).unwrap();
    assert_eq!(bp.planner.id, "factorio.aging-bank");
    assert_eq!(bp.boundary, cut);
    assert!(bp.plan.branches.is_empty() && bp.plan.offsite.is_empty());
    assert_eq!(bp.plan.installations[0].mechanic, MechanicId(5));
    assert_eq!(bp.production.entities, 4); // ceil(7500 / (48 slots × 50 items))
    let mut stored = decode_blueprint_string(&bp.blueprint_string).unwrap();
    assert!(
        stored
            .entities
            .iter()
            .all(|e| e.name == "steel-chest" && e.recipe.is_none())
    );
    assert!(bp.verification.routing_passed());
    assert!(!bp.verification.passed);
    assert_eq!(bp.verification.unverified.len(), 1, "{:?}", bp.verification);
    assert!(stored.description.as_deref().unwrap().contains("待腐库存"));
    stored.entities[0].filters.push(crate::schema::ItemFilter {
        index: 1,
        name: "coal".into(),
        quality: None,
    });
    let report = verify_generated(&stored, &opts, &bp.plan, &bp.layout_report, store, ports);
    assert!(!report.routing_passed(), "{report:?}");
}

/// An independently supplied implementation chooses another container
/// and layout. It cannot choose the count or mark the result as verified.
struct WoodenColumn(usize);

impl Planner for WoodenColumn {
    fn id(&self) -> &str {
        "example.wood"
    }
    fn label(&self) -> &str {
        "木箱单列"
    }
    fn propose<'a>(
        &self,
        d: &'a ProductionDemand<'_>,
        _: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        let mut bp = Blueprint::new("storage", None, vec![]);
        let plan = d
            .equipment_plan(Some("wooden-chest"))
            .map_err(|e| e.to_string())?;
        let load = &plan.installations[0].devices[0];
        let n = load.dedicated_count()?.saturating_sub(self.0);
        for j in 0..n {
            bp.entities.push(BlueprintEntity::new(
                j as u32 + 1,
                &load.entity.id,
                0.5,
                j as f64 + 0.5,
            ));
        }
        let owner = plan.installations[0].mechanic;
        Proposal::equipment(
            d,
            Some("wooden-chest"),
            bp,
            (1..=n as u32).map(|id| (owner, id)),
        )
        .map(Some)
    }
}

#[test]
fn explicit_choice_never_falls_back_or_invents_capacity() {
    let (store, ports) = &*DATA;
    let f = aging();
    let (game, solved, snapshot) = solve(&f);
    let src =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let mut planners = standard_planners();
    let opts = LayoutOptions::default();
    let wood = Some("example.wood");
    assert!(build_with_planners(&src, &opts, &planners, wood).is_err());
    assert!(build_with_planners(&src, &opts, &planners, Some("factorio.dense")).is_err());
    planners.push(Arc::new(WoodenColumn(1)));
    assert!(
        build_with_planners(&src, &opts, &planners, wood)
            .unwrap_err()
            .contains("缺少")
    );
    planners.push(Arc::new(WoodenColumn(0)));
    assert!(
        build_with_planners(&src, &opts, &planners, wood)
            .unwrap_err()
            .contains("重复")
    );
    planners.remove(planners.len() - 2);
    let bp = build_with_planners(&src, &opts, &planners, wood).unwrap();
    assert_eq!(bp.production.entities, 10);
    assert_eq!(bp.layout_report.dimensions(), (1, 10));
    assert_eq!(bp.planner.id, "example.wood");
    assert!(
        bp.blueprint
            .entities
            .iter()
            .all(|e| e.name == "wooden-chest")
    );
    let mut shorter = opts;
    shorter.search.max_height = Some(9);
    assert!(build_with_planners(&src, &shorter, &planners, wood).is_err());
}

#[test]
fn solar_is_a_complete_electrical_layout_and_needs_its_night_storage() {
    let (store, ports) = &*DATA;
    let f = sunny();
    let (game, solved, snapshot) = solve(&f);
    let d =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let row = &d.rows()[0];
    assert!(row.mechanic.accumulator.is_some());
    let balance =
        metatorio_core::expand::solar_balance_components(&d.context(), row.mechanic).unwrap();
    let duty = 423_000. / balance.average_power;
    assert!((row.sol.amount - duty).abs() < 1e-9);
    let opts = LayoutOptions::default();
    let bp = build_with_planners(&d, &opts, &standard_planners(), None).unwrap();
    assert_eq!(bp.planner.id, "factorio.solar-array");
    assert!(bp.covers_all_activities(), "{:?}", bp.verification);
    assert!(bp.plan.branches.is_empty());
    assert_eq!(bp.verification.power_grid_components, 1);
    let devices = &bp.blueprint.entities;
    assert_eq!(
        devices.iter().filter(|e| e.name == "solar-panel").count(),
        duty.ceil() as usize
    );
    let n = (balance.recommended_accumulators * duty).ceil() as usize;
    assert!(n > 0);
    assert_eq!(
        devices.iter().filter(|e| e.name == "accumulator").count(),
        n
    );
    let mut bad = decode_blueprint_string(&bp.blueprint_string).unwrap();
    bad.entities.remove(
        devices
            .iter()
            .position(|e| e.name == "accumulator")
            .unwrap(),
    );
    let report = verify_generated(&bad, &opts, &bp.plan, &bp.layout_report, store, ports);
    assert!(!report.routing_passed(), "{report:?}");
}

#[test]
fn a_purchase_can_cover_part_of_an_electricity_goal_without_inventing_more_panels() {
    let (store, ports) = &*DATA;
    let mut f = sunny();
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(4),
        flow: DualVar::Electricity,
        penalty: 0.,
    });
    // The energy Supply indicator is in MW, the actual boundary in W.
    f.budgets.push(Budget {
        max: Some(0.381),
        ..floor(source(DualVar::Electricity), 0.381)
    });
    let (game, solved, snapshot) = solve(&f);
    let d =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let opts = LayoutOptions::default();
    let generated = build_with_planners(&d, &opts, &standard_planners(), None).unwrap();
    let grid = generated
        .boundary
        .flows
        .iter()
        .find(|p| p.flow == DualVar::Electricity)
        .unwrap();
    assert_eq!(grid.goal, Some(423_000.));
    assert!((grid.output - 42_000.).abs() < 1e-6);
    assert!(generated.verification.routing_passed());
    assert!(!generated.covers_all_activities());
    assert!(
        generated
            .verification
            .unverified
            .iter()
            .any(|s| s.contains("外供") && s.contains("381000"))
    );
    assert!(
        generated
            .verification
            .unverified
            .iter()
            .all(|s| !s.contains("预算"))
    );
}

#[test]
fn storage_capacity_alone_does_not_prove_the_peak_discharge_rate() {
    // Minimize the fixture: retain the actual vanilla cycle and devices,
    // changing only the accumulator's discharge rate.
    let dump =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let mut base: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dump).unwrap()).unwrap();
    let mut raw = serde_json::json!({});
    for kind in [
        "quality",
        "planet",
        "surface-property",
        "solar-panel",
        "accumulator",
        "electric-pole",
    ] {
        raw[kind] = base[kind].take();
    }
    drop(base);
    raw["accumulator"]["accumulator"]["energy_source"]["output_flow_limit"] = "1W".into();
    let store = metatorio_data::store::PrototypeStore::load(&raw).unwrap();
    let ports = crate::FluidPortRegistry::from_raw_dump(&raw);
    let f = sunny();
    let (game, solved, snapshot) = solve_using(&f, &store);
    let site =
        ProductionDemand::extract(snapshot.frame(), &solved.status, &store, &ports, &game).unwrap();
    let bp =
        build_with_planners(&site, &LayoutOptions::default(), &standard_planners(), None).unwrap();
    assert!(bp.verification.routing_passed());
    assert!(!bp.covers_all_activities());
    assert!(
        bp.verification
            .unverified
            .iter()
            .any(|s| s.contains("限流") && s.contains("accumulator"))
    );
}

#[test]
fn snapshot_carries_the_label_separately_and_rejects_a_mismatched_solve() {
    let (_, ports) = &*DATA;
    let mut input = sunny();
    input.name = "独立供电区".into();
    // An old disabled row can share an ID with the activated installation.
    // Keep it in World order, but never use its configuration for this solve.
    let origin = input.mechanics[0].id;
    input.mechanics.insert(
        0,
        MechanicEntry {
            id: origin,
            enabled: false,
            ..Default::default()
        },
    );
    let (game, solved, snapshot) = solve(&input);
    let demand = ProductionDemand::from_snapshot(&snapshot, &solved, ports, &game).unwrap();
    assert!(std::ptr::eq(
        demand.factory().environment,
        &snapshot.frame().environment
    ));
    assert_eq!(demand.factory().id, snapshot.frame().id);
    let [inactive, solar] = snapshot.frame().mechanics.as_slice() else {
        panic!()
    };
    assert!(!inactive.enabled && solar.enabled && inactive.id == solar.id);
    let [row] = demand.rows() else { panic!() };
    let original = solar.mechanic.components();
    assert_eq!(row.mechanic, original);
    assert!(std::ptr::eq(
        row.mechanic.machine.unwrap(),
        original.machine.unwrap()
    ));
    assert!(std::ptr::eq(
        row.mechanic.accumulator.unwrap(),
        original.accumulator.unwrap()
    ));
    assert_eq!(
        demand
            .production_plan(&LayoutOptions::default())
            .unwrap()
            .name,
        input.name
    );
    drop(demand);
    let reject = |mismatch: SolveResult| {
        assert!(ProductionDemand::from_snapshot(&snapshot, &mismatch, ports, &game).is_err());
    };
    let mut other = solved.clone();
    other.project = ProjectId(24);
    reject(other);
    let mut other = solved.clone();
    other.revision += 1;
    reject(other);
    let mut other = solved.clone();
    other.report.context_generation = Some(snapshot.context_generation.wrapping_add(1));
    reject(other);
    let mut other = solved;
    other.report.accessibility_epoch = snapshot.accessibility_epoch.wrapping_add(1);
    reject(other);
}

#[test]
fn every_placement_has_one_real_active_origin() {
    let (store, ports) = &*DATA;
    let (game, solved, snapshot) = solve(&sunny());
    let mut f = snapshot.frame().clone();
    let idle = MechanicEntry {
        enabled: false,
        ..f.mechanics[0].clone()
    };
    f.mechanics.insert(0, idle);
    let d = ProductionDemand::extract(&f, &solved.status, store, ports, &game).unwrap();
    assert!(d.boundary([MechanicId(5), MechanicId(5)]).is_err());
    assert!(d.boundary([MechanicId(3)]).is_err());
    assert_eq!(d.boundary([]).unwrap().offsite, [MechanicId(5)]);
    drop(d);
    let mut status = solved.status.clone();
    let SolveStatus::Solved { mechanics, .. } = &mut status else {
        panic!()
    };
    mechanics.push(mechanics[0].clone());
    assert!(ProductionDemand::extract(&f, &status, store, ports, &game).is_err());
    f.mechanics[0].enabled = true;
    assert!(ProductionDemand::extract(&f, &solved.status, store, ports, &game).is_err());
}

fn steam(name: &str, t: impl Into<Temperature>) -> LocalActivity {
    LocalActivity::generator(GeneratorMechanic {
        generator: id(name),
        fluid: "steam".into(),
        temperature: Some(t.into()),
    })
}

fn fluid(name: &str, t: impl Into<Temperature>) -> DualVar {
    let t: Temperature = t.into();
    DualVar::Fluid {
        name: name.into(),
        temperature: t.point(),
    }
}

#[test]
fn disjoint_offsite_steam_supplies_never_become_a_gear_factory_pipe() {
    let (store, ports) = &*DATA;
    let mut f = gears();
    f.external_inputs.pop();
    f.strict_sink = true;
    for (i, (machine, t)) in [("steam-engine", 165), ("steam-turbine", 500)]
        .into_iter()
        .enumerate()
    {
        f.mechanics.push(MechanicEntry {
            id: MechanicId(6 + i as u64),
            enabled: true,
            mechanic: steam(machine, t),
        });
        f.external_inputs.push(ExternalInput {
            id: ExternalInputId(8 + i as u64),
            flow: fluid("steam", t),
            penalty: 1.,
        });
        f.budgets
            .push(floor(Indicator::Machine(id(machine)), 0.001));
    }
    let (game, solved, snapshot) = solve(&f);
    let d =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let plan = d.material_plan(&LayoutOptions::default()).unwrap();
    assert!(plan.external_fluids.is_empty() && plan.fluid_temperatures.is_empty());
    assert_eq!(plan.offsite.len(), 2);
    let boundary = d.boundary([f.mechanics[0].id]).unwrap();
    for t in [165, 500] {
        let flow = boundary
            .flows
            .iter()
            .find(|r| r.flow == fluid("steam", t))
            .unwrap();
        assert!(flow.offsite < 0. && flow.input == 0. && flow.output == 0.);
    }
}

#[test]
fn a_fractional_steam_inlet_keeps_its_enthalpy_and_identity_in_the_power_plan() {
    let (_, ports) = &*DATA;
    let grade = Temperature::new(164.875).unwrap();
    // 30 steam/s × (164.875 - 15) °C × 200 J/°C = 899250 W, not 900 kW.
    let mut f = site(steam("steam-engine", grade), DualVar::Electricity, 899_250.);
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(6),
        flow: fluid("steam", grade),
        penalty: 1.,
    });
    let (game, solved, snapshot) = solve(&f);
    let demand = ProductionDemand::from_snapshot(&snapshot, &solved, ports, &game).unwrap();
    let bp = build_with_planners(
        &demand,
        &LayoutOptions::default(),
        &standard_planners(),
        None,
    )
    .unwrap();
    let [inlet] = bp.plan.circuits.as_slice() else {
        panic!("expected one steam inlet")
    };
    assert_eq!(inlet.flow, fluid("steam", grade));
    assert!((inlet.rate + 30.).abs() < 1e-8);
    assert!(bp.verification.routing_passed(), "{:?}", bp.verification);
}

#[test]
fn a_virtual_temperature_drop_is_not_a_pipe_or_a_heat_engine() {
    let (store, ports) = &*DATA;
    let mut f = site(steam("steam-engine", 165), DualVar::Electricity, 900_000.);
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(6),
        flow: fluid("steam", 500),
        penalty: 1.,
    });
    // The LP can cool 30/s of 500 °C steam to the requested 165 °C,
    // liberating 30 * (500 - 165) * 200 J/s for a separate demand.
    let heat = DualVar::FluidHeat {
        filter: "steam".into(),
    };
    f.targets.push(FlowTarget {
        id: TargetId(7),
        flow: heat.clone(),
        amount: 2_010_000.,
    });
    let (game, solved, snapshot) = solve(&f);
    let demand =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    for (key, rate) in [(fluid("steam", 500), -30.), (heat, 2_010_000.)] {
        let b = demand.balances().iter().find(|b| b.flow == key).unwrap();
        assert!((b.amount - rate).abs() < 1e-7, "{b:?}");
    }
    let opts = LayoutOptions::default();
    let bp = build_with_planners(&demand, &opts, &standard_planners(), None).unwrap();
    let [inlet] = bp.plan.circuits.as_slice() else {
        panic!()
    };
    assert_eq!(inlet.flow, fluid("steam", 165));
    assert!((inlet.rate + 30.).abs() < 1e-9);
    assert!(bp.verification.routing_passed());
    assert!(
        !bp.covers_all_activities(),
        "no installed device converts 500 °C to 165 °C"
    );
    assert!(
        bp.verification
            .unverified
            .iter()
            .any(|s| s.contains("降温"))
    );
    assert!(
        bp.boundary
            .flows
            .iter()
            .any(|b| b.flow == fluid("steam", 500)
                && b.solved.is_some_and(|amount| (amount + 30.).abs() < 1e-8))
    );
}

#[test]
fn a_grade_with_zero_net_flow_keeps_both_transfers_and_neither_is_a_pipe() {
    let (store, ports) = &*DATA;
    let mut f = site(steam("steam-engine", 165), DualVar::Electricity, 900_000.);
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(6),
        flow: fluid("steam", 500),
        penalty: 1.,
    });
    f.targets.extend([
        FlowTarget {
            id: TargetId(7),
            flow: fluid("steam", 350),
            amount: 0.,
        },
        FlowTarget {
            id: TargetId(8),
            flow: DualVar::FluidHeat {
                filter: String::new(),
            },
            amount: 2_010_000.,
        },
    ]);
    let (game, solved, snapshot) = solve(&f);
    let demand = ProductionDemand::from_snapshot(&snapshot, &solved, ports, &game).unwrap();
    let cut = demand.boundary([MechanicId(5)]).unwrap();
    let edges = cut.transfers.as_ref().unwrap();
    assert_eq!(edges.len(), 3);
    for (a, b, q) in [(500, 350, 900_000.), (350, 165, 1_110_000.)] {
        let transfer = edges
            .iter()
            .find(|e| e.from == fluid("steam", a) && e.to == fluid("steam", b))
            .unwrap();
        assert!(
            (transfer.amount - 30.).abs() < 1e-8 && (transfer.released_heat_watts - q).abs() < 1e-6
        );
    }
    let mid = cut
        .flows
        .iter()
        .find(|b| b.flow == fluid("steam", 350))
        .unwrap();
    assert_eq!((mid.input, mid.output, mid.offsite), (0., 0., 0.));
    assert!(mid.solved.is_some_and(|v| v.abs() < 1e-8));
    let original =
        ProductionDemand::from_result(snapshot.frame(), &solved, store, ports, &game).unwrap();
    assert_eq!(original.transfers(), Some(edges.as_slice()));
    assert_eq!(original.boundary([MechanicId(5)]).unwrap().flows, cut.flows);
    let inlet = cut
        .flows
        .iter()
        .find(|p| p.flow == fluid("steam", 500))
        .unwrap();
    assert!((inlet.exchange.unwrap().purchase - 30.).abs() < 1e-8);
    assert_eq!(demand.boundary([]).unwrap().transfers, cut.transfers);
    drop((demand, original));

    // Do not let the aggregate heat difference mask an incorrect quantity
    // at an intermediate grade or an edge borrowed from another location.
    let invalid = |result: &SolveResult| {
        ProductionDemand::from_snapshot(&snapshot, result, ports, &game).is_err()
    };
    let i = edges
        .iter()
        .position(|e| e.released_heat_watts > 0.)
        .unwrap();
    let mut bad = solved.clone();
    bad.factory = FactoryId(42);
    assert!(invalid(&bad));
    let mut bad = solved.clone();
    bad.report.transfers[i].amount += 1.;
    assert!(invalid(&bad));
    let j = edges
        .iter()
        .rposition(|e| e.released_heat_watts > 0.)
        .unwrap();
    assert_ne!(i, j);
    let mut bad = solved.clone();
    bad.report.transfers[i].released_heat_watts += 5.;
    bad.report.transfers[j].released_heat_watts -= 5.;
    assert!(
        invalid(&bad),
        "two wrong heat rates must not cancel across grades"
    );
    let mut bad = solved.clone();
    bad.report.transfers[i].released_heat_watts += 5.;
    assert!(invalid(&bad));
    let mut bad = solved.clone();
    bad.report.transfers[i].location = Some(metatorio_core::Location::space());
    assert!(invalid(&bad));
    let mut bad = solved;
    bad.report.transfers.clear();
    assert!(invalid(&bad));
}

#[test]
fn a_narrow_inlet_widening_is_not_a_cooler() {
    let (_, ports) = &*DATA;
    let mut f = site(steam("steam-engine", 165), DualVar::Electricity, 900_000.);
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(6),
        flow: fluid("steam", 165),
        penalty: 1.,
    });
    f.targets.push(FlowTarget {
        id: TargetId(7),
        flow: DualVar::Fluid {
            name: "steam".into(),
            temperature: [100, 200].map(Temperature::from),
        },
        amount: 2.,
    });
    let (game, solved, snapshot) = solve(&f);
    let demand = ProductionDemand::from_snapshot(&snapshot, &solved, ports, &game).unwrap();
    let Some([t]) = demand.transfers() else {
        panic!("{:?}", demand.transfers())
    };
    assert!((t.amount - 2.).abs() < 1e-8);
    assert_eq!(t.released_heat_watts, 0.);
    assert!(demand.unplaced_heat.is_none());
    let bp = build_with_planners(
        &demand,
        &LayoutOptions::default(),
        &standard_planners(),
        None,
    )
    .unwrap();
    assert_eq!(bp.boundary.transfers.as_deref(), demand.transfers());
    assert_eq!(bp.plan.circuits[0].flow, fluid("steam", 165));
    assert!((bp.plan.circuits[0].rate + 30.).abs() < 1e-9);
    assert!(
        !bp.verification
            .unverified
            .iter()
            .any(|s| s.contains("降温"))
    );
}

#[test]
fn physical_steam_and_a_heat_goal_share_one_conversion_without_a_phantom_inlet() {
    // A small Mod machine. One 120 kW unit draws exactly four steam/s.
    // The fifth steam/s is not an inlet to that machine.
    let raw = serde_json::json!({
        "quality":{"normal":{"level":0}},
        "item":{"iron-plate":{}, "iron-gear-wheel":{}},
        "fluid":{"steam":{"default_temperature":15, "max_temperature":500,"heat_capacity":"200J"}},
        "recipe":{"iron-gear-wheel":{
            "category":"crafting","energy_required":0.5,
            "ingredients":[{"type":"item","name":"iron-plate","amount":2}],
            "results":[{"type":"item","name":"iron-gear-wheel","amount":1}]
        }},
        "assembling-machine":{"steam-press":{
            "crafting_categories":["crafting"],"crafting_speed":0.75,"energy_usage":"120kW",
            "collision_box":[[-1.2,-1.2],[1.2,1.2]],
            "energy_source":{"type":"fluid","effectivity":1,"burns_fluid":false,
                "scale_fluid_usage":true,"fluid_usage_per_tick":1,
                "fluid_box":{"production_type":"input","filter":"steam","volume":100,
                    "pipe_connections":[{"flow_direction":"input","direction":4,"position":[1,0]}]}}
        }}
    });
    let store = metatorio_data::store::PrototypeStore::load(&raw).unwrap();
    let ports = crate::FluidPortRegistry::from_raw_dump(&raw);
    let mut f = gears();
    f.strict_sink = true;
    *f.mechanics[0].mechanic.components_mut().machine.unwrap() = id("steam-press");
    f.targets[0].amount = 1.5;
    f.external_inputs[1].flow = fluid("steam", 165);
    f.external_inputs[1].penalty = 1.;
    f.mechanics.push(MechanicEntry {
        id: MechanicId(6),
        enabled: true,
        mechanic: LocalActivity::fluid_heat(metatorio_core::FluidHeatMechanic {
            fluid: "steam".into(),
            temperature: Some(165.into()),
        }),
    });
    f.targets.push(FlowTarget {
        id: TargetId(7),
        flow: DualVar::FluidHeat {
            filter: "steam".into(),
        },
        amount: 30_000.,
    });
    f.budgets.push(Budget {
        max: Some(5.),
        ..floor(source(fluid("steam", 165)), 5.)
    });
    let (game, solved, snapshot) = solve_using(&f, &store);
    let d =
        ProductionDemand::from_result(snapshot.frame(), &solved, &store, &ports, &game).unwrap();
    let site = d.boundary([f.mechanics[0].id]).unwrap();
    let full = ProductionDemand::from_snapshot(&snapshot, &solved, &ports, &game).unwrap();
    let full_site = full.boundary([f.mechanics[0].id]).unwrap();
    assert_eq!(full_site.flows, site.flows);
    assert_eq!(full_site.fuel_assignments, site.fuel_assignments);
    assert!(full.unplaced_heat.is_none());
    let [load] = site.fuel_assignments.as_slice() else {
        panic!()
    };
    assert_eq!(load.source, Some(MechanicId(6)));
    assert_eq!(load.consumer, f.mechanics[0].id);
    assert_eq!(load.fuel, fluid("steam", 165));
    assert!((load.watts - 120_000.).abs() < 1e-8);
    assert!((load.rate - 4.).abs() < 1e-9);
    let steam = site.flows.iter().find(|r| r.flow == load.fuel).unwrap();
    assert!((steam.input - 4.).abs() < 1e-9 && (steam.offsite + 1.).abs() < 1e-9);
    assert!((steam.exchange.unwrap().purchase - 5.).abs() < 1e-9);
    let plan = full.production_plan(&LayoutOptions::default()).unwrap();
    assert!(plan.unverified_production.is_empty(), "{plan:?}");
    assert_eq!(plan.offsite[0].mechanic, MechanicId(6));
    assert!((plan.offsite[0].amount - 1.).abs() < 1e-9);
    assert_eq!(plan.external_fluids.len(), 1);
    assert!((plan.external_fluids[0].1 - 4.).abs() < 1e-9);
    drop((d, full));
    let mut stale = solved.status;
    let SolveStatus::Solved { mechanics, .. } = &mut stale else {
        panic!()
    };
    mechanics
        .iter_mut()
        .find(|r| r.mechanic == MechanicId(6))
        .unwrap()
        .amount -= 2.;
    let error = ProductionDemand::extract(snapshot.frame(), &stale, &store, &ports, &game)
        .err()
        .unwrap();
    assert!(error.to_string().contains("转换量"), "{error}");
}

#[test]
fn two_uses_of_one_fluid_have_independent_handoffs_until_physically_joined() {
    let (store, ports) = &*DATA;
    let mut f = site(steam("steam-engine", 165), DualVar::Electricity, 1_100_000.);
    f.mechanics.push(MechanicEntry {
        id: MechanicId(6),
        mechanic: steam("steam-turbine", 500),
        enabled: true,
    });
    for (i, t) in [165, 500].into_iter().enumerate() {
        f.external_inputs.push(ExternalInput {
            id: ExternalInputId(7 + i as u64),
            flow: fluid("steam", t),
            penalty: 1.,
        });
    }
    f.budgets
        .push(floor(Indicator::Machine(id("steam-engine")), 0.5));
    f.budgets
        .push(floor(Indicator::Machine(id("steam-turbine")), 0.05));
    let (game, solved, snapshot) = solve(&f);
    let opts = LayoutOptions::default();
    let bp = build_factory_blueprint(snapshot.frame(), &solved.status, store, ports, &game, &opts)
        .unwrap();
    assert_eq!(bp.planner.id, "factorio.fluid-power");
    assert!(bp.verification.routing_passed(), "{:?}", bp.verification);
    assert!(!bp.covers_all_activities());
    assert!(
        bp.verification
            .unverified
            .iter()
            .any(|s| s.contains("调度"))
    );
    assert_eq!(bp.plan.circuits.len(), 2);
    for t in [165, 500] {
        let circuit = bp
            .plan
            .circuits
            .iter()
            .find(|r| r.flow == fluid("steam", t))
            .unwrap();
        let access = circuit.access.as_ref().unwrap();
        let physical = bp
            .boundary
            .flows
            .iter()
            .find(|r| r.flow == circuit.flow)
            .unwrap();
        assert!(physical.input > 0. && (circuit.rate + physical.input).abs() < 1e-7);
        assert_eq!(circuit.entities, [access.entity]);
        assert!(matches!(access.direction, 0 | 8));
    }
    let mut bad = bp.blueprint.clone();
    // North/South openings on a 3×5 machine. Accidentally joining two
    // distinct grades of steam is a physical error even without any pipe.
    let engine = bad
        .entities
        .iter()
        .find(|e| e.name == "steam-engine")
        .unwrap()
        .position
        .clone();
    let turbine = bad
        .entities
        .iter_mut()
        .find(|e| e.name == "steam-turbine")
        .unwrap();
    turbine.position.x = engine.x;
    turbine.position.y = engine.y + 5.;
    let diagnosis = verify_generated(&bad, &opts, &bp.plan, &bp.layout_report, store, ports);
    assert!(
        diagnosis.site_errors.iter().any(|s| s.contains("温区")),
        "{diagnosis:?}"
    );
}

#[test]
fn facing_boxes_carry_one_boiler_and_two_engines_without_a_recipe() {
    let (store, ports) = &*DATA;
    let mut f = site(
        LocalActivity::boiler(BoilerMechanic {
            boiler: id("boiler"),
            fluid: "water".into(),
            temperature: Some(15.into()),
            fuel: Some(Fuel::Item { item: id("coal") }),
            ..Default::default()
        }),
        DualVar::Electricity,
        1_620_000.,
    );
    f.mechanics.push(MechanicEntry {
        id: MechanicId(6),
        mechanic: steam("steam-engine", 165),
        enabled: true,
    });
    for (i, flow) in [fluid("water", 15), DualVar::Item(id("coal"))]
        .into_iter()
        .enumerate()
    {
        f.external_inputs.push(ExternalInput {
            id: ExternalInputId(7 + i as u64),
            flow,
            penalty: 1.,
        });
    }
    let (game, solved, snapshot) = solve(&f);
    let opts = LayoutOptions::default();
    let bp = build_factory_blueprint(snapshot.frame(), &solved.status, store, ports, &game, &opts)
        .unwrap();
    assert_eq!(bp.planner.id, "factorio.fluid-power");
    assert!(bp.plan.branches.is_empty());
    assert!(bp.verification.routing_passed());
    assert!(!bp.verification.passed);
    assert!(
        bp.verification
            .unverified
            .iter()
            .any(|s| s.contains("燃料"))
    );
    assert_eq!(bp.plan.circuits.len(), 2);
    // The dump specifies 2 kJ/K for water and 0.2 kJ/K for steam.
    // 1.62 MW / 150 K gives 5.4 water/s and 54 steam/s, feeding two
    // 900 kW engines at 90% each. The water hand-off remains external.
    let steam = bp
        .plan
        .circuits
        .iter()
        .find(|c| c.flow == fluid("steam", 165))
        .unwrap();
    assert!(steam.rate == 0. && steam.access.is_none());
    assert_eq!(steam.entities.len(), 3);
    assert_eq!(steam.links.len(), 2);
    assert_eq!(steam.extent, 2 + 5 + 5);
    assert_eq!(bp.verification.max_pipe_extent, steam.extent);
    let water = bp
        .plan
        .circuits
        .iter()
        .find(|c| c.flow == fluid("water", 15))
        .unwrap();
    assert!((water.rate + 5.4).abs() < 1e-8, "{water:?}");
    assert_eq!(water.extent, 3 + 1);
    assert!(matches!(water.access.as_ref().unwrap().direction, 4 | 12));
    let steam_balance = bp
        .boundary
        .flows
        .iter()
        .find(|p| p.flow == steam.flow)
        .unwrap();
    assert!((steam_balance.output - 54.).abs() < 1e-8 && (steam_balance.input - 54.).abs() < 1e-8);
    let mut moved = decode_blueprint_string(&bp.blueprint_string).unwrap();
    moved
        .entities
        .iter_mut()
        .find(|e| e.name == "boiler")
        .unwrap()
        .direction = Some(8);
    let report = verify_generated(&moved, &opts, &bp.plan, &bp.layout_report, store, ports);
    assert!(!report.site_errors.is_empty(), "{report:?}");
}

struct SharedStock(Vec<f64>);

impl Planner for SharedStock {
    fn id(&self) -> &str {
        "example.trays"
    }
    fn label(&self) -> &str {
        "分装库存"
    }
    fn propose<'a>(
        &self,
        d: &'a ProductionDemand<'_>,
        _: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        let owner = d.activities().next().unwrap().sol.mechanic;
        let mut bp = Blueprint::new("split", None, vec![]);
        let assignments = self
            .0
            .iter()
            .enumerate()
            .map(|(i, &load)| {
                let entity = (i + 1) as u32;
                bp.entities.push(BlueprintEntity::new(
                    entity,
                    "steel-chest",
                    i as f64 + 0.5,
                    0.5,
                ));
                (owner, crate::DevicePlacement { entity, load })
            })
            .collect::<Vec<_>>();
        Proposal::assigned(d, Some("steel-chest"), [owner], bp, assignments).map(Some)
    }
}

#[test]
fn equipment_capacity_and_user_limits_do_not_require_a_specific_rounding_strategy() {
    let (store, ports) = &*DATA;
    let f = aging();
    let (game, solved, snapshot) = solve(&f);
    let src =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let build = |loads: &[f64], extra| {
        let mut opts = LayoutOptions::default();
        opts.search.max_extra_machines = extra;
        build_with_planners(&src, &opts, &[Arc::new(SharedStock(loads.to_vec()))], None)
    };
    // Demand = 7500 / 2400 = 3.125. A policy can split the stock over 5
    // containers, including unequal shares. It may not overfill a single bin.
    let split = [1., 0.5, 0.25, 0.75, 0.625];
    let bp = build(&split, Some(1)).unwrap();
    assert_eq!(bp.layout_report.additional_machines, 1);
    assert!(bp.verification.routing_passed());
    assert!(build(&split, Some(0)).is_err());
    assert!(build(&[1.125, 1., 0.5, 0.5], None).is_err());
    assert!(build(&[1., 1., 0.5, 0.5], None).is_err());
    assert!(build(&[1., 1., 1., 0.25], None).is_err());
    assert!(build(&[1., 1., 1., f64::NAN], None).is_err());
    let mut fake = bp.plan;
    fake.installations[0].devices[0].placements[4].load = 0.5;
    let report = verify_generated(
        &bp.blueprint,
        &LayoutOptions::default(),
        &fake,
        &bp.layout_report,
        store,
        ports,
    );
    assert!(!report.routing_passed(), "{report:?}");
}

#[test]
fn closed_electric_balance_keeps_offsite_solar_and_storage_obligations() {
    let (store, ports) = &*DATA;
    let mut f = accelerated_gears();
    f.strict_sink = true;
    f.external_inputs.pop();
    f.mechanics.push(sunny().mechanics[0].clone());
    let (game, solved, snapshot) = solve(&f);
    let site =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let boundary = site.boundary([f.mechanics[0].id]).unwrap();
    assert_eq!(boundary.offsite, [MechanicId(5)]);
    let electricity = boundary
        .flows
        .iter()
        .find(|p| p.flow == DualVar::Electricity)
        .unwrap();
    assert!(electricity.input > 0.);
    assert!((electricity.input - electricity.offsite).abs() < 1e-6);
    let material = site.material_plan(&LayoutOptions::default()).unwrap();
    assert_eq!(material.offsite[0].devices[1].entity, id("accumulator"));
    let solar = site.equipment_plan_for(None, [MechanicId(5)]).unwrap();
    assert_eq!(solar.offsite[0].mechanic, f.mechanics[0].id);
    assert_eq!(solar.installations[0].devices[1].entity, id("accumulator"));
    let array = build_with_planners(
        &site,
        &LayoutOptions::default(),
        &standard_planners(),
        Some("factorio.solar-array"),
    )
    .unwrap();
    assert_eq!(array.boundary.onsite, [MechanicId(5)]);
    assert_eq!(array.boundary.offsite, [f.mechanics[0].id]);
    assert!(array.verification.routing_passed());
    assert!(!array.covers_all_activities());
    assert!(
        array
            .blueprint
            .entities
            .iter()
            .any(|e| e.name == "accumulator")
    );
    assert!(array.blueprint.entities.iter().all(|e| e.recipe.is_none()));
    let grid = array
        .boundary
        .flows
        .iter()
        .find(|p| p.flow == DualVar::Electricity)
        .unwrap();
    assert_eq!(grid.output, electricity.offsite);
    assert_eq!(grid.offsite, -electricity.input);
    // Same duty but a different electric draw is not a closed solution.
    let delta = super::super::EquipmentDelta {
        machine: id("assembling-machine-2"),
        recipe: id("iron-gear-wheel"),
        amount: 0.2,
    };
    assert!(
        material
            .check_loads(&site, &[delta])
            .unwrap_err()
            .contains("电力")
    );
}

#[test]
fn one_fuel_converter_can_serve_a_device_and_an_independent_energy_obligation() {
    let (store, ports) = &*DATA;
    let coal = IdWithQuality::new("coal", "rare");
    let mut f = site(
        LocalActivity::generator(GeneratorMechanic {
            generator: id("burner-generator"),
            fluid: String::new(),
            temperature: None,
        }),
        DualVar::Electricity,
        600_000.,
    );
    f.mechanics.push(MechanicEntry {
        id: MechanicId(6),
        enabled: true,
        mechanic: LocalActivity::item_fuel(metatorio_core::ItemFuelMechanic { item: coal.clone() }),
    });
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(7),
        flow: DualVar::Item(coal.clone()),
        penalty: 1.,
    });
    let mut limit = floor(source(DualVar::Item(coal.clone())), 0.3);
    limit.max = Some(0.3);
    f.budgets.push(limit);
    for extra in [0., 200_000.] {
        if extra != 0. {
            f.targets.push(FlowTarget {
                id: TargetId(8),
                flow: DualVar::ItemFuel {
                    category: vec!["chemical".into()],
                    has_burnt_result: false,
                },
                amount: extra,
            });
            f.budgets[0].min = Some(0.35);
            f.budgets[0].max = Some(0.35);
        }
        let (game, solved, snapshot) = solve(&f);
        let opts = LayoutOptions::default();
        let bp =
            build_factory_blueprint(snapshot.frame(), &solved.status, store, ports, &game, &opts)
                .unwrap();
        assert_eq!(bp.boundary.onsite, [MechanicId(5)]);
        let [assignment] = bp.boundary.fuel_assignments.as_slice() else {
            panic!()
        };
        assert_eq!(assignment.source, Some(MechanicId(6)));
        assert_eq!(assignment.consumer, MechanicId(5));
        assert_eq!(assignment.fuel, DualVar::Item(coal.clone()));
        assert!((assignment.rate - 0.3).abs() < 1e-9);
        assert!((assignment.watts - 1_200_000.).abs() < 1e-6);
        assert!(bp.plan.circuits.is_empty());
        assert!(bp.verification.routing_passed(), "{:?}", bp.verification);
        assert!(!bp.verification.passed);
        assert!(
            bp.verification
                .unverified
                .iter()
                .all(|s| !s.contains("预算"))
        );
        let input = bp
            .boundary
            .flows
            .iter()
            .find(|b| b.flow == DualVar::Item(coal.clone()))
            .unwrap();
        assert!((input.input - 0.3).abs() < 1e-9);
        assert!((input.offsite + extra / 4_000_000.).abs() < 1e-9);
        assert!(
            !bp.plan.installations[0]
                .ports
                .iter()
                .any(|p| matches!(p.flow, DualVar::ItemFuel { .. }))
        );
        if extra == 0. {
            assert_eq!(bp.boundary.allocated, [MechanicId(6)]);
            assert!(bp.boundary.offsite.is_empty());
        } else {
            assert_eq!(bp.boundary.offsite, [MechanicId(6)]);
            assert!((bp.plan.offsite[0].amount - 0.05).abs() < 1e-9);
            assert!(bp.boundary.allocated.is_empty());
        }
    }
}

#[test]
fn local_boiler_receives_the_sum_of_purchased_and_terrain_water() {
    let (store, ports) = &*DATA;
    let mut f = site(
        LocalActivity::boiler(BoilerMechanic {
            boiler: id("boiler"),
            fluid: "water".into(),
            temperature: Some(15.into()),
            fuel: Some(Fuel::Item { item: id("coal") }),
            ..Default::default()
        }),
        fluid("steam", 165),
        54.,
    );
    f.mechanics.push(MechanicEntry {
        id: MechanicId(6),
        enabled: true,
        mechanic: LocalActivity::from(metatorio_core::process::offshore::Choice {
            tile: "water".into(),
            machine: id("offshore-pump"),
        }),
    });
    for (i, flow) in [fluid("water", 15), DualVar::Item(id("coal"))]
        .into_iter()
        .enumerate()
    {
        f.external_inputs.push(ExternalInput {
            id: ExternalInputId(7 + i as u64),
            flow,
            penalty: 1.,
        });
    }
    f.budgets.push(Budget {
        max: Some(2.),
        ..floor(source(fluid("water", 15)), 2.)
    });
    let (game, solved, snapshot) = solve(&f);
    let opts = LayoutOptions::default();
    let bp = build_factory_blueprint(snapshot.frame(), &solved.status, store, ports, &game, &opts)
        .unwrap();
    assert_eq!(bp.boundary.offsite, [MechanicId(6)]);
    assert!(bp.blueprint.description.as_ref().unwrap().contains("场外"));
    let w = bp
        .boundary
        .flows
        .iter()
        .find(|b| b.flow == fluid("water", 15))
        .unwrap();
    assert!((w.input - 5.4).abs() < 1e-8);
    assert!((w.offsite - 3.4).abs() < 1e-8);
    let water = bp.plan.circuits.iter().find(|c| c.flow == w.flow).unwrap();
    assert!((water.rate + 5.4).abs() < 1e-8);
    assert!(bp.verification.routing_passed());
    assert!(
        bp.verification
            .unverified
            .iter()
            .all(|s| !s.contains("预算")),
        "{:?}",
        bp.verification
    );
}

#[test]
fn an_offsite_boiler_does_not_multiply_the_chemical_plants_water_or_delivery_ports() {
    let (store, ports) = &*DATA;
    let mut f = fixture("chemical-plant", "sulfur");
    f.strict_sink = true;
    f.strict_source = true;
    f.targets.push(FlowTarget {
        id: TargetId(3),
        flow: DualVar::Item(id("sulfur")),
        amount: 2.,
    });
    f.targets.push(FlowTarget {
        id: TargetId(4),
        flow: fluid("steam", 165),
        amount: 54.,
    });
    f.mechanics.push(MechanicEntry {
        id: MechanicId(5),
        enabled: true,
        mechanic: LocalActivity::boiler(BoilerMechanic {
            boiler: id("boiler"),
            fluid: "water".into(),
            temperature: Some(15.into()),
            fuel: Some(Fuel::Item { item: id("coal") }),
            ..Default::default()
        }),
    });
    f.mechanics.push(MechanicEntry {
        id: MechanicId(6),
        enabled: true,
        mechanic: LocalActivity::from(metatorio_core::process::offshore::Choice {
            tile: "water".into(),
            machine: id("offshore-pump"),
        }),
    });
    for (i, flow) in [
        fluid("water", 15),
        DualVar::Item(id("coal")),
        fluid("petroleum-gas", 25),
        DualVar::Electricity,
    ]
    .into_iter()
    .enumerate()
    {
        f.external_inputs.push(ExternalInput {
            id: ExternalInputId(7 + i as u64),
            flow,
            penalty: 1.,
        });
    }
    f.budgets.push(Budget {
        max: Some(2.),
        ..floor(source(fluid("water", 15)), 2.)
    });
    let (game, solved, snapshot) = solve(&f);
    let site =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let plan = production_plan(
        snapshot.frame(),
        &solved.status,
        store,
        ports,
        &game,
        &LayoutOptions::default(),
    )
    .unwrap();
    // Pump 33.4/s + purchase 2/s − boiler 5.4/s, leaving 30/s for sulfur.
    let cut = site.boundary([f.mechanics[0].id]).unwrap();
    let w = cut
        .flows
        .iter()
        .find(|r| r.flow == fluid("water", 15))
        .unwrap();
    assert!((w.offsite - 28.).abs() < 1e-8);
    let water = plan
        .external_fluids
        .iter()
        .find(|(s, _)| s == "water")
        .unwrap()
        .1;
    assert!((water - 30.).abs() < 1e-8, "{plan:?}");
    assert!(plan.terrain_demand_fluids.is_empty());
    assert!(!plan.fluid_temperatures.contains_key("steam"));
    assert!(plan.external_fluids.iter().all(|(s, _)| s != "steam"));
    assert!(plan.target_outputs.iter().all(|(s, _)| s != "fluid:steam"));
    assert!(
        plan.unverified_production
            .iter()
            .all(|s| !s.contains("预算")),
        "{plan:?}"
    );
    assert!(
        plan.unverified_production
            .iter()
            .any(|s| s.contains("steam") && s.contains("场外"))
    );
}

#[test]
fn purchased_part_of_a_target_is_not_throughput_of_a_local_machine() {
    let (store, ports) = &*DATA;
    let mut f = gears();
    f.strict_sink = true;
    f.targets[0].amount = 3.4;
    let gear = f.targets[0].flow.clone();
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(7),
        flow: gear.clone(),
        penalty: 3.,
    });
    f.budgets.push(Budget {
        max: Some(1.),
        ..floor(source(gear.clone()), 1.)
    });
    let (game, solved, snapshot) = solve(&f);
    let plan = production_plan(
        snapshot.frame(),
        &solved.status,
        store,
        ports,
        &game,
        &LayoutOptions::default(),
    )
    .unwrap();
    assert!((solved.report.budgets[0].value - 1.).abs() < 1e-8);
    assert!(
        plan.external_items
            .iter()
            .all(|(k, _)| k != "iron-gear-wheel")
    );
    assert_eq!(plan.target_outputs.len(), 1);
    assert!((plan.target_outputs[0].1 - 2.4).abs() < 1e-8, "{plan:?}");
    assert!(
        plan.unverified_production
            .iter()
            .any(|s| s.contains("iron-gear-wheel") && s.contains("外供"))
    );
    assert!(
        plan.unverified_production
            .iter()
            .all(|s| !s.contains("预算")),
        "{plan:?}"
    );

    // The zero-trial packer used to demand the full 3.4/s as a local
    // production goal after the physical cut had already assigned 2.4/s.
    let site =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let mut opts = LayoutOptions::default();
    opts.search.placement_trials = 0;
    let built =
        build_with_planners(&site, &opts, &standard_planners(), Some("factorio.dense")).unwrap();
    assert!(built.verification.routing_passed());
    assert_eq!(built.plan.target_outputs, plan.target_outputs);
    assert_eq!(built.plan.external_items, plan.external_items);
    let delivery = built
        .boundary
        .flows
        .iter()
        .find(|b| b.flow == gear)
        .unwrap();
    assert!((delivery.output - 2.4).abs() < 1e-8);
    assert!(
        built
            .plan
            .unverified_production
            .iter()
            .any(|s| s.contains("外供"))
    );
    assert!(
        built
            .plan
            .unverified_production
            .iter()
            .all(|s| !s.contains("预算"))
    );
}

#[test]
fn an_isolated_slow_port_still_has_to_cross_the_physical_boundary() {
    let (store, ports) = &*DATA;
    let (mut f, status) = scenario("assembling-machine-2", &[("iron-gear-wheel", 1e-9)]);
    let game = GameState::default();
    let plan =
        production_plan(&f, &status, store, ports, &game, &LayoutOptions::default()).unwrap();
    // A fast internal circuit may have a roundoff residual. Here neither
    // flow has an internal counterflow, and both ports are mandatory.
    assert_eq!(plan.external_items[0].0, "iron-plate");
    assert!((plan.external_items[0].1 - 3e-9).abs() < 1e-20);
    assert_eq!(plan.overflow_items[0].0, "iron-gear-wheel");
    assert!((plan.overflow_items[0].1 - 1.5e-9).abs() < 1e-20);
    f.strict_sink = true;
    assert!(production_plan(&f, &status, store, ports, &game, &LayoutOptions::default()).is_err());
}

#[test]
fn compact_and_panel_sites_use_opposite_sides_of_the_same_electric_cut() {
    let (store, ports) = &*DATA;
    let mut f = gears();
    f.strict_sink = true;
    f.external_inputs.pop();
    f.mechanics.push(sunny().mechanics[0].clone());
    let (game, solved, snapshot) = solve(&f);
    let site =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let mut opts = LayoutOptions::default();
    opts.search.placement_trials = 0;
    let run = |id| build_with_planners(&site, &opts, &standard_planners(), Some(id)).unwrap();
    let factory = run("factorio.dense");
    let panels = run("factorio.solar-array");
    assert!(factory.verification.routing_passed());
    assert_eq!(factory.boundary.offsite, panels.boundary.onsite);
    assert_eq!(factory.boundary.onsite, panels.boundary.offsite);
    assert_eq!(factory.plan.offsite[0].devices[1].entity, id("accumulator"));
    let elec = |b: &crate::GeneratedBlueprint| {
        let p = b
            .boundary
            .flows
            .iter()
            .find(|f| f.flow == DualVar::Electricity)
            .unwrap();
        (p.output - p.input, p.offsite)
    };
    let (used, supplied) = elec(&factory);
    assert!(used < 0. && supplied > 0.);
    assert_eq!((supplied, used), elec(&panels));
    assert!(!panels.covers_all_activities() && !factory.covers_all_activities());
}

#[test]
fn material_loads_keep_independent_ids_through_splits_and_reordering() {
    use crate::{extract::scaled_branch, planner::material::audit};
    let (store, ports) = &*DATA;
    let (f, status) = scenario(
        "assembling-machine-2",
        &[("iron-gear-wheel", 0.8), ("iron-gear-wheel", 0.2)],
    );
    let game = metatorio_core::GameState::default();
    let site = ProductionDemand::extract(&f, &status, store, ports, &game).unwrap();
    let plan = site.material_plan(&LayoutOptions::default()).unwrap();
    let load = |p: &crate::FactoryPlan| {
        audit(
            &site,
            p,
            &crate::LayoutReport::default(),
            &Blueprint::new("test", None, vec![]),
        )
    };
    let mut split = plan.clone();
    split.branches = vec![
        scaled_branch(&plan.branches[0], 0.75, 1),
        plan.branches[1].clone(),
        scaled_branch(&plan.branches[0], 0.25, 1),
    ];
    for (i, b) in split.branches.iter_mut().enumerate() {
        b.index = i;
    }
    let certificate = load(&split).unwrap();
    assert_eq!(
        certificate
            .effects
            .recipes
            .iter()
            .map(|a| a.mechanic)
            .collect::<Vec<_>>(),
        [MechanicId(1), MechanicId(2)]
    );
    assert_eq!((certificate.machines, certificate.extra), (3, 1));

    // The recipe total and every port total still agree. An ambiguous
    // matching by recipe, equipment or label would incorrectly accept.
    let mut mixed = split.clone();
    mixed.branches[2].activity = Some(MechanicId(2));
    assert!(load(&mixed).is_err());
    let mut wrong = split.clone();
    wrong.branches[2].machine_quality = "legendary".into();
    assert!(load(&wrong).is_err());
    let mut borrowed = split.clone();
    borrowed.branches[0].item_inputs[0].1 -= 0.1;
    borrowed.branches[1].item_inputs[0].1 += 0.1;
    assert!(load(&borrowed).is_err());
    split.branches.pop();
    assert!(load(&split).is_err());
}

#[test]
fn a_late_coverage_claim_cannot_overload_or_reassign_a_receiver() {
    use crate::{
        layout::{BeaconAdjustment, ReceiverLoad},
        planner::material::audit,
    };
    let (store, ports) = &*DATA;
    let f = accelerated_gears();
    let (game, solved, snapshot) = solve(&f);
    let site =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let mut plan = site.material_plan(&LayoutOptions::default()).unwrap();
    let original = plan.branches[0].exact_machines;
    let mut layout = crate::LayoutReport::default();
    let load = ReceiverLoad {
        branch: 0,
        ordinal: 0,
        coverage: 1,
        relative_capacity: 0.625,
        utilization: original / 0.625,
    };
    layout.beacon_adjustments.push(BeaconAdjustment {
        recipe: plan.branches[0].recipe.clone(),
        planned_coverage: 4,
        required: original,
        installed: 0.625,
        receivers: vec![load.clone()],
    });
    plan.branches[0].exact_machines = load.utilization;
    let mut built = Blueprint::new("test", None, vec![]);
    built
        .entities
        .push(BlueprintEntity::new(1, "beacon", 1.5, 1.5));
    let audit = |layout: &crate::LayoutReport| audit(&site, &plan, layout, &built);
    let allocation = audit(&layout).unwrap();
    let [transfer] = allocation.effects.recipes.as_slice() else {
        panic!()
    };
    assert_eq!(transfer.mechanic, f.mechanics[0].id);
    assert!((transfer.solved - 0.4).abs() < 1e-9 && (transfer.duty - 0.64).abs() < 1e-9);

    // An independent LP with one dedicated tower at the same throughput
    // agrees on working emissions. It scales the fixed draw by duty, so
    // account separately for the idle 36% of the installed hardware.
    let mut alternative = f.clone();
    let activity = &mut alternative.mechanics[0].mechanic;
    let beacon = &mut activity.modules_mut().unwrap().beacons[0];
    beacon.count = 1;
    beacon.share = 1.;
    beacon.modules[0].1 = 2;
    let fixed = metatorio_core::expand::RecipeTerms::from_components(
        activity.components(),
        &site.context(),
    )
    .unwrap()
    .fixed_watts;
    let (_, alt, _) = solve(&alternative);
    let SolveStatus::Solved { flows, .. } = &alt.status else {
        panic!()
    };
    let delta = &allocation.effects.changes;
    assert!(delta.iter().any(|p| p.flow == DualVar::Electricity));
    assert!(
        delta
            .iter()
            .any(|p| matches!(p.flow, DualVar::Pollution { .. }))
    );
    for p in delta {
        let old = site
            .balances()
            .iter()
            .find(|b| b.flow == p.flow)
            .unwrap()
            .amount;
        let new = flows.iter().find(|b| b.flow == p.flow).unwrap().amount;
        let idle = if p.flow == DualVar::Electricity {
            fixed * (1. - transfer.duty)
        } else {
            0.
        };
        assert!(
            (p.rate - (new - old - idle)).abs() < 1e-7,
            "{p:?}, {old} -> {new}, idle={idle}"
        );
    }
    // Public unverified geometry cannot smuggle an arbitrary multiplier.
    let options = LayoutOptions::default();
    assert!(
        Proposal::material(
            &site,
            &options,
            Blueprint::new("x", None, vec![]),
            layout.clone()
        )
        .is_err()
    );
    // Arithmetic still sums to 0.4, but a different number of actual
    // towers cannot implement the claimed conversion factor.
    layout.beacon_adjustments[0].receivers[0].coverage = 3;
    assert!(audit(&layout).is_err());
    layout.beacon_adjustments[0].receivers[0] = load.clone();
    layout.beacon_adjustments[0].receivers[0].utilization = 1.1;
    assert!(audit(&layout).is_err());
    layout.beacon_adjustments[0].receivers = vec![load.clone(), load];
    assert!(audit(&layout).is_err());

    // Both receivers see exactly the same tower. A duty-weighted average
    // of 0.625 and equal throughput on every arm can hide two false ratios.
    let mut split = plan.clone();
    split.branches[0].machine_count = 2;
    let adjustment = &mut layout.beacon_adjustments[0];
    adjustment.installed = 1.25;
    for (i, receiver) in adjustment.receivers.iter_mut().enumerate() {
        receiver.ordinal = i;
        receiver.utilization *= 0.5;
    }
    let check = |plan: &crate::FactoryPlan, layout: &crate::LayoutReport| {
        crate::planner::material::audit(&site, plan, layout, &built)
    };
    assert!(check(&split, &layout).is_ok());
    let adjustment = &mut layout.beacon_adjustments[0];
    adjustment.installed = 0.5 + 5. / 6.;
    for (receiver, ratio) in adjustment.receivers.iter_mut().zip([0.5, 5. / 6.]) {
        receiver.relative_capacity = ratio;
        receiver.utilization = original * 0.5 / ratio;
    }
    assert!(check(&split, &layout).is_err());

    // Dropping the conversion claim cannot turn a different configuration
    // into the original one just because the declared port totals agree.
    split.branches[0].exact_machines = original;
    split.branches[0].beacon = None;
    assert!(check(&split, &Default::default()).is_err());
}

#[test]
fn a_recipe_site_exposes_integer_idle_power_separately_from_its_material_witness() {
    let (store, ports) = &*DATA;
    let mut f = gears();
    let (_, initial, _) = solve(&f);
    let SolveStatus::Solved { flows, .. } = &initial.status else {
        panic!()
    };
    let watts = -flows
        .iter()
        .find(|b| b.flow == DualVar::Electricity)
        .unwrap()
        .amount;
    f.budgets.push(Budget {
        metric: Indicator::Power,
        min: None,
        max: Some(watts),
        penalty: None,
    });
    let (game, solved, snapshot) = solve(&f);
    let site =
        ProductionDemand::extract(snapshot.frame(), &solved.status, store, ports, &game).unwrap();
    let mut opts = LayoutOptions::default();
    opts.search.placement_trials = 0;
    let built =
        build_with_planners(&site, &opts, &standard_planners(), Some("factorio.dense")).unwrap();
    assert!(
        built.verification.routing_passed(),
        "{:?}",
        built.verification
    );
    assert_eq!(built.layout_report.total_machines, 2);
    let row = &built.effects.recipes[0];
    assert_eq!(row.mechanic, f.mechanics[0].id);
    assert!((row.duty - 1.6).abs() < 1e-8 && (row.duty - row.solved).abs() < 1e-8);
    let [power] = built.effects.changes.as_slice() else {
        panic!()
    };
    assert_eq!(power.flow, DualVar::Electricity);
    // Unpowered idle time in an LP-equivalent machine (0.4 x 5 kW)
    // becomes an extra load when both machines remain connected.
    assert!(
        (power.rate + 2000.).abs() < 1e-5,
        "{power:?}, original={watts}"
    );
    assert!(
        built
            .effects
            .unverified
            .iter()
            .any(|note| note.contains("附属") || note.contains("机械臂"))
    );
    assert!(!built.covers_all_activities());
    assert!(
        decode_blueprint_string(&built.blueprint_string)
            .unwrap()
            .description
            .unwrap()
            .contains("电力")
    );
}

#[test]
fn stale_equipment_sources_and_direct_goals_cannot_invent_grid_or_purchases() {
    let (store, ports) = &*DATA;
    let f = gears();
    let (game, solved, snapshot) = solve(&f);
    let f = snapshot.frame();
    let err = |f: &FactoryFrame| {
        ProductionDemand::extract(f, &solved.status, store, ports, &game)
            .err()
            .expect("a stale input must be rejected")
            .to_string()
    };
    let mut changed = f.clone();
    *changed.mechanics[0]
        .mechanic
        .components_mut()
        .machine
        .unwrap() = id("assembling-machine-3");
    assert!(err(&changed).contains("求解记录"));
    changed = f.clone();
    changed.external_inputs.pop();
    assert!(err(&changed).contains("外供来源"));
    changed = f.clone();
    changed.targets[0].amount += 1.;
    assert!(err(&changed).contains("外供来源"));
    changed.targets[0].amount -= 2.;
    assert!(err(&changed).contains("已超出"));
    // Declaring a negative target can supply the physical input directly.
    changed = f.clone();
    changed.targets.push(FlowTarget {
        id: TargetId(8),
        flow: plate(),
        amount: -4.8,
    });
    changed.external_inputs.remove(0);
    assert!(ProductionDemand::extract(&changed, &solved.status, store, ports, &game).is_ok());
    // A missing input can also be implicit when the user chose loose mode.
    changed = f.clone();
    changed.strict_source = false;
    changed.external_inputs.clear();
    assert!(ProductionDemand::extract(&changed, &solved.status, store, ports, &game).is_ok());
}
