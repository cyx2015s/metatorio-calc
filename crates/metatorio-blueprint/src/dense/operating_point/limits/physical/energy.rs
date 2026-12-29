//! Same carrier, same temperature, different jobs and different boxes.
use super::*;
use crate::{FluidPortRegistry, FluidPower, build_with_planner};
use metatorio_core::mechanic::FluidFuelMechanic;
use metatorio_data::store::PrototypeStore;
use serde_json::{Value, json};

fn catalog() -> Value {
    json!({
        "planet":{"nauvis":{}}, "quality":{"normal":{"level":0}},
        "utility-constants":{"default":{"default_pipeline_extent":12}},
        "fluid":{
            "oil":{"default_temperature":15,"max_temperature":15,"heat_capacity":"1J","fuel_value":"75J"},
            "steam":{"default_temperature":15,"max_temperature":165,"heat_capacity":"1J"}
        },
        "boiler":{"heater":{
            "collision_box":[[-1.4,-1.4],[1.4,1.4]],
            "mode":"output-to-separate-pipe","target_temperature":165,"energy_consumption":"150W",
            "fluid_box":{"production_type":"input","filter":"oil","pipe_connections":[{"position":[-1,0],"direction":12}]},
            "output_fluid_box":{"production_type":"output","filter":"steam","pipe_connections":[{"position":[0,-1],"direction":0}]},
            "energy_source":{"type":"fluid","burns_fluid":true,
                "fluid_box":{"production_type":"input","filter":"oil","pipe_connections":[{"position":[1,0],"direction":4}]}}
        }}
    })
}

fn heater(explicit: bool) -> FactoryDocument {
    let mut f = site(
        LocalActivity::boiler(BoilerMechanic {
            boiler: id("heater"),
            fluid: "oil".into(),
            temperature: Some(15.into()),
            fuel: explicit.then(|| Fuel::Fluid {
                fluid: "oil".into(),
                temperature: Some(15.into()),
            }),
            ..Default::default()
        }),
        fluid("steam", 165),
        0.5,
    );
    if !explicit {
        f.mechanics.push(MechanicEntry {
            id: MechanicId(6),
            enabled: true,
            mechanic: LocalActivity::fluid_fuel(FluidFuelMechanic {
                fluid: "oil".into(),
            }),
        });
    }
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(7),
        flow: fluid("oil", 15),
        penalty: 1.,
    });
    f
}

#[test]
fn one_trade_requires_two_oil_inlets_even_when_their_temperatures_are_identical() {
    for explicit in [true, false] {
        let raw = catalog();
        let ports = FluidPortRegistry::from_raw_dump(&raw);
        let store = PrototypeStore::load(&raw).unwrap();
        let (game, result, snapshot) = solve_using(&heater(explicit), &store);
        let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
        let oil = fluid("oil", 15);
        // 0.5 * 150 J/s buys 0.5 oil/s in the boiler and burns 1 oil/s.
        let row = d
            .activities()
            .find(|r| r.sol.mechanic == MechanicId(5))
            .unwrap();
        let mut rates = row
            .ports()
            .filter_map(|(k, q)| (k == &oil).then_some(q))
            .collect::<Vec<_>>();
        rates.sort_by(f64::total_cmp);
        assert_eq!(rates, [-1., -0.5]);
        assert_eq!(d.fuel_assignments().len(), usize::from(!explicit));
        let out = build_with_planner(&d, &LayoutOptions::default(), &FluidPower).unwrap();
        let input = out.boundary.flows.iter().find(|f| f.flow == oil).unwrap();
        assert_eq!(input.input, 1.5);
        let mut boxes = out
            .plan
            .circuits
            .iter()
            .filter(|c| c.flow == oil)
            .map(|c| (c.access.as_ref().unwrap().direction, c.rate))
            .collect::<Vec<_>>();
        boxes.sort_by_key(|c| c.0);
        assert_eq!(boxes, [(4, -1.), (12, -0.5)]);
        assert!(out.verification.routing_passed(), "{:?}", out.verification);
    }
}

#[test]
fn missing_energy_nozzle_does_not_cancel_the_demand_or_allow_the_body_to_carry_both_loads() {
    let mut raw = catalog();
    raw["boiler"]["heater"]["energy_source"]["fluid_box"]["pipe_connections"] = json!([]);
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let store = PrototypeStore::load(&raw).unwrap();
    let (game, result, snapshot) = solve_using(&heater(true), &store);
    let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    assert!(build_with_planner(&d, &LayoutOptions::default(), &FluidPower).is_err());
}

#[test]
fn the_same_temperature_change_only_has_two_working_boxes_in_separate_pipe_mode() {
    let mut raw = catalog();
    raw["boiler"]["heater"]["fluid_box"]["filter"] = json!("steam");
    let mut f = heater(true);
    *f.mechanics[0].mechanic.components_mut().fluid.unwrap() = "steam".into();
    f.external_inputs.push(ExternalInput {
        id: ExternalInputId(8),
        flow: fluid("steam", 15),
        penalty: 1.,
    });
    let opts = LayoutOptions::default();
    let original = FluidPortRegistry::from_raw_dump(&raw);
    let store = PrototypeStore::load(&raw).unwrap();
    let (game, solved, snapshot) = solve_using(&f, &store);
    let demand = ProductionDemand::from_snapshot(&snapshot, &solved, &original, &game).unwrap();
    let independent = build_with_planner(&demand, &opts, &FluidPower).unwrap();
    assert_eq!(independent.plan.circuits.len(), 3); // steam in, steam out, oil in
    let saved = decode_blueprint_string(&independent.blueprint_string).unwrap();

    // The output box is mandatory in the prototype, even when ignored.
    // Both modes have the very same LP result and gross material ports.
    for mode in [Some("heat-fluid-inside"), None] {
        if let Some(mode) = mode {
            raw["boiler"]["heater"]["mode"] = json!(mode);
        } else {
            raw["boiler"]["heater"]
                .as_object_mut()
                .unwrap()
                .remove("mode");
        }
        let ports = FluidPortRegistry::from_raw_dump(&raw);
        assert_eq!(ports.device_boxes("heater").unwrap().len(), 2);
        let store = PrototypeStore::load(&raw).unwrap();
        let (game, solved, snapshot) = solve_using(&f, &store);
        let d = ProductionDemand::from_snapshot(&snapshot, &solved, &ports, &game).unwrap();
        assert_eq!(
            d.boundary([MechanicId(5)]).unwrap().flows,
            independent.boundary.flows
        );
        let error = build_with_planner(&d, &opts, &FluidPower).err().unwrap();
        assert!(error.contains("同一流体箱"), "{error}");
        // Replay against the new installation, even with the old pipe registry.
        let report = verify_generated(
            &saved,
            &opts,
            &independent.plan,
            &independent.layout_report,
            &store,
            &original,
        );
        assert!(
            report.site_errors.iter().any(|s| s.contains("同一流体箱")),
            "{report:?}"
        );
    }
}

// Independent products fix each boiler's duty. Negative orders fix the
// exact oil and gas inputs without relying on a solver's tie breaking.
fn two_burners(dedicated: bool, oil_burn: f64) -> (Value, FactoryDocument) {
    let mut raw = catalog();
    raw["fluid"]["gas"] = raw["fluid"]["oil"].clone();
    raw["fluid"]["vapour"] = raw["fluid"]["steam"].clone();
    raw["boiler"]["flex"] = raw["boiler"]["heater"].clone();
    raw["boiler"]["flex"]["output_fluid_box"]["filter"] = json!("vapour");
    for name in ["flex", "heater"] {
        if name == "flex" || !dedicated {
            raw["boiler"][name]["energy_source"]["fluid_box"]
                .as_object_mut()
                .unwrap()
                .remove("filter");
        }
    }
    let mut f = heater(false);
    f.external_inputs.clear();
    f.mechanics.push(MechanicEntry {
        id: MechanicId(8),
        enabled: true,
        mechanic: LocalActivity::boiler(BoilerMechanic {
            boiler: id("flex"),
            fluid: "oil".into(),
            temperature: Some(15.into()),
            ..Default::default()
        }),
    });
    f.mechanics.push(MechanicEntry {
        id: MechanicId(9),
        enabled: true,
        mechanic: LocalActivity::fluid_fuel(FluidFuelMechanic {
            fluid: "gas".into(),
        }),
    });
    // The two working inlets together require (oil_burn + 1)/2 oil/s
    // in addition to the oil_burn oil/s and 1 gas/s used as fuel.
    f.targets[0].amount = oil_burn * 0.5;
    f.targets.extend([
        FlowTarget {
            id: TargetId(10),
            flow: fluid("vapour", 165),
            amount: 0.5,
        },
        FlowTarget {
            id: TargetId(11),
            flow: fluid("oil", 15),
            amount: -(1.5 * oil_burn + 0.5),
        },
        FlowTarget {
            id: TargetId(12),
            flow: fluid("gas", 15),
            amount: -1.,
        },
    ]);
    (raw, f)
}

#[test]
fn a_wildcard_inlet_cannot_take_the_dedicated_draw_even_when_it_comes_first() {
    let (raw, f) = two_burners(true, 1.);
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, mut result, snapshot) = solve_using(&f, &store);
    for _ in 0..2 {
        {
            let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
            assert_eq!(d.fuel_assignments().len(), 2);
            for (consumer, source, name) in [(5, 6, "oil"), (8, 9, "gas")] {
                let draw = d
                    .fuel_assignments()
                    .iter()
                    .find(|a| a.consumer == MechanicId(consumer))
                    .unwrap();
                assert_eq!(draw.source, Some(MechanicId(source)));
                assert_eq!(draw.fuel, fluid(name, 15));
                assert_eq!((draw.rate, draw.watts), (1., 75.));
            }
            let out = build_with_planner(&d, &LayoutOptions::default(), &FluidPower).unwrap();
            assert!(out.verification.routing_passed(), "{:?}", out.verification);
            assert_eq!(out.plan.circuits.len(), 6);
        }
        let SolveStatus::Solved { mechanics, .. } = &mut result.status else {
            panic!()
        };
        mechanics.reverse();
    }
    // A plausible, directionally valid transfer with the same total energy
    // must not conceal a mismatch in the named source's own balance.
    let edge = result
        .report
        .transfers
        .iter_mut()
        .find(|e| matches!(&e.from, DualVar::FluidFuel { filter } if filter == "gas"))
        .unwrap();
    assert_eq!(edge.amount, 75.);
    edge.from = DualVar::FluidFuel {
        filter: "oil".into(),
    };
    let error = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game)
        .err()
        .unwrap();
    assert!(error.to_string().contains("燃料转换"), "{error}");
}

// This planner supplies only stable row IDs, not self-reported fluids,
// flow rates, capacities or an unchecked geometry.
struct Feed<'a>(&'a [(u64, u64)]);

impl Planner for Feed<'_> {
    fn id(&self) -> &str {
        "example.burners"
    }
    fn label(&self) -> &str {
        "独立锅炉供给"
    }
    fn propose<'a>(
        &self,
        d: &'a ProductionDemand<'_>,
        options: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        Proposal::with_fluid_fuels(
            d,
            self.0
                .iter()
                .map(|&(consumer, source)| (MechanicId(consumer), MechanicId(source), 1.)),
            |resolved| FluidPower.propose(resolved, options),
        )
    }
}

#[test]
fn wildcard_supply_is_selected_by_the_layout_and_checked_against_both_accounts() {
    for oil_burn in [1., 2.] {
        let (raw, mut f) = two_burners(false, oil_burn);
        // Let the smaller receiver come first both in ID order and in
        // reverse file order, so local elimination needs a second pass.
        f.targets[0].amount = 0.5;
        f.targets[1].amount = 0.5 * oil_burn;
        f.mechanics.reverse();
        let store = PrototypeStore::load(&raw).unwrap();
        let ports = FluidPortRegistry::from_raw_dump(&raw);
        let (game, mut result, snapshot) = solve_using(&f, &store);
        let SolveStatus::Solved { mechanics, .. } = &mut result.status else {
            panic!()
        };
        mechanics.sort_by_key(|m| m.mechanic != MechanicId(5));
        let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
        let [group] = d.fluid_fuel_groups() else {
            panic!()
        };
        assert!(d.fuel_assignments().is_empty());
        assert_eq!(group.inlets.len(), 2);
        let oil = &group.supplies[&MechanicId(6)];
        assert_eq!(oil.liquid, fluid("oil", 15));
        assert_eq!((oil.rate, oil.joules), (oil_burn, 75.));
        assert_eq!((oil.named_watts, oil.wildcard_watts), (0., 75. * oil_burn));
        for inlet in group.inlets.values() {
            assert_eq!(inlet.sources.as_ref(), [MechanicId(6), MechanicId(9)]);
            assert!(!inlet.has_abstract_supply);
        }
        let opts = LayoutOptions::default();
        let direct = build_with_planner(&d, &opts, &FluidPower);
        if oil_burn == 1. {
            let error = direct.err().unwrap();
            assert!(error.contains("无法确认唯一归属"), "{error}");
            for (first, second) in [(6, 9), (9, 6)] {
                let bp = build_with_planner(&d, &opts, &Feed(&[(5, first), (8, second)])).unwrap();
                assert!(bp.verification.routing_passed(), "{:?}", bp.verification);
                assert_eq!(bp.plan.circuits.len(), 6);
                assert!(bp.boundary.offsite.is_empty());
                assert_eq!(bp.boundary.allocated.len(), 2);
                for (consumer, source) in [(5, first), (8, second)] {
                    let receipt = bp
                        .boundary
                        .fuel_assignments
                        .iter()
                        .find(|r| r.consumer == MechanicId(consumer))
                        .unwrap();
                    assert_eq!(receipt.source, Some(MechanicId(source)));
                    let expected = fluid(if source == 6 { "oil" } else { "gas" }, 15);
                    assert_eq!(receipt.fuel, expected);
                    assert_eq!((receipt.rate, receipt.watts), (1., 75.));
                    let unit = bp
                        .plan
                        .installations
                        .iter()
                        .find(|a| a.mechanic == receipt.consumer)
                        .unwrap();
                    assert!(unit.ports.iter().any(|p| p.role == crate::PortRole::Fuel
                        && p.flow == expected
                        && p.rate == -1.));
                }
            }
            for choices in [
                &[(5, 6), (8, 6)][..],      // double spend
                &[(5, 6)], // consumes a share without accounting for the second load
                &[(5, 6), (5, 6), (8, 9)], // duplicate consumer
                &[(5, 6), (8, 9), (91, 9)], // extraneous consumer
                &[(5, 999), (8, 6)], // invented supply
            ] {
                assert!(
                    build_with_planner(&d, &opts, &Feed(choices)).is_err(),
                    "{choices:?}"
                );
            }
            assert!(d.fuel_assignments().is_empty());
            assert_eq!(d.fluid_fuel_groups().len(), 1);
        } else {
            let direct = direct.unwrap();
            let draw = direct
                .boundary
                .fuel_assignments
                .iter()
                .find(|a| a.consumer == MechanicId(5))
                .unwrap();
            assert_eq!(draw.fuel, fluid("gas", 15));
            assert_eq!(draw.rate, 1.);
        }
    }
}

fn third_product(raw: &mut Value, f: &mut FactoryDocument, explicit: bool, output: f64) {
    raw["fluid"]["fog"] = raw["fluid"]["steam"].clone();
    raw["boiler"]["other"] = raw["boiler"]["heater"].clone();
    raw["boiler"]["other"]["output_fluid_box"]["filter"] = json!("fog");
    let mut entry = heater(explicit).mechanics[0].clone();
    entry.id = MechanicId(13);
    *entry.mechanic.components_mut().machine.unwrap() = id("other");
    f.mechanics.push(entry);
    f.targets.push(FlowTarget {
        id: TargetId(14),
        flow: fluid("fog", 165),
        amount: output,
    });
}

#[test]
fn whole_row_solution_can_be_unique_without_a_locally_forced_choice() {
    // Fuel budgets 3 and 4 (75 W each), loads 2, 2, 3. Every row fits
    // both fuels initially. The only unsplit solution gives oil to #13.
    let (mut raw, mut f) = two_burners(false, 2.);
    third_product(&mut raw, &mut f, false, 1.5);
    f.targets[1].amount = 1.;
    f.targets[2].amount = -6.5; // 3.5 working + 3 burning
    f.targets[3].amount = -4.;
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, result, snapshot) = solve_using(&f, &store);
    let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    let opts = LayoutOptions::default();
    let error = build_with_planner(&d, &opts, &FluidPower).err().unwrap();
    assert!(error.contains("无法确认唯一归属"), "{error}");
    let bp = build_with_planner(&d, &opts, &Feed(&[(5, 9), (8, 9), (13, 6)])).unwrap();
    let mut amounts: Vec<_> = bp
        .boundary
        .fuel_assignments
        .iter()
        .map(|r| (r.consumer.0, r.source.unwrap().0, r.watts))
        .collect();
    amounts.sort_by_key(|a| a.0);
    assert_eq!(amounts, [(5, 9, 150.), (8, 9, 150.), (13, 6, 225.)]);
    assert!(bp.verification.routing_passed());
    assert!(build_with_planner(&d, &opts, &Feed(&[(5, 6), (8, 9), (13, 9)])).is_err());
}

#[test]
fn a_mixed_load_retains_both_partial_sources_without_claiming_a_single_inlet() {
    let (raw, mut f) = two_burners(false, 2.);
    f.targets[0].amount = 2.;
    f.targets[1].amount = 0.;
    f.targets[2].amount = -4.; // 2 working + 2 burning
    f.targets[3].amount = -2.;
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, result, snapshot) = solve_using(&f, &store);
    let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    let [group] = d.fluid_fuel_groups() else {
        panic!()
    };
    assert_eq!(group.inlets.len(), 1);
    let inlet = &group.inlets[&MechanicId(5)];
    assert_eq!(inlet.watts, 300.);
    assert_eq!(inlet.sources.len(), 2);
    for supply in group.supplies.values() {
        assert_eq!(supply.rate * supply.joules, 150.);
        assert_eq!(supply.share(&inlet.energy), 150.);
    }
    let opts = LayoutOptions::default();
    let error = build_with_planner(&d, &opts, &FluidPower).err().unwrap();
    assert!(error.contains("单一来源"), "{error}");
    for supply in [6, 9] {
        assert!(build_with_planner(&d, &opts, &Feed(&[(5, supply)])).is_err());
    }
    assert!(d.fuel_assignments().is_empty());
    assert_eq!(d.activities().count(), 3);
}

struct IndependentHeater;
impl Planner for IndependentHeater {
    fn id(&self) -> &str {
        "example.independent"
    }
    fn label(&self) -> &str {
        "独立锅炉"
    }
    fn propose<'a>(
        &self,
        d: &'a ProductionDemand<'_>,
        _: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        let mut bp = Blueprint::new("separate", None, vec![]);
        bp.entities.push(BlueprintEntity::new(1, "other", 1.5, 1.5));
        let id = MechanicId(13);
        Proposal::assigned(
            d,
            None,
            [id],
            bp,
            [(
                id,
                crate::DevicePlacement {
                    entity: 1,
                    load: 0.5,
                },
            )],
        )
        .map(Some)
    }
}

#[test]
fn independent_site_keeps_unresolved_fuel_and_conversion_loads_offsite() {
    let (mut raw, mut f) = two_burners(false, 1.);
    third_product(&mut raw, &mut f, true, 0.5);
    f.targets[2].amount -= 1.5; // #13: 0.5 working oil plus 1 oil fuel
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, result, snapshot) = solve_using(&f, &store);
    let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    let bp = build_with_planner(&d, &LayoutOptions::default(), &IndependentHeater).unwrap();
    assert!(bp.verification.routing_passed());
    assert!(!bp.covers_all_activities());
    assert_eq!(bp.boundary.onsite, [MechanicId(13)]);
    assert_eq!(bp.boundary.offsite.len(), 4);
    assert!(bp.boundary.allocated.is_empty() && bp.boundary.fuel_assignments.is_empty());
    let oil = bp
        .boundary
        .flows
        .iter()
        .find(|f| f.flow == fluid("oil", 15))
        .unwrap();
    assert_eq!((oil.input, oil.offsite), (1.5, -2.));
    for id in [5, 8] {
        let row = bp
            .plan
            .offsite
            .iter()
            .find(|a| a.mechanic == MechanicId(id))
            .unwrap();
        assert!(row.ports.iter().any(|p| p.role == crate::PortRole::Fuel
            && p.rate == -75.
            && matches!(&p.flow, DualVar::FluidFuel { filter } if filter.is_empty())));
    }
    assert_eq!(
        bp.boundary.transfers.as_ref().unwrap(),
        &result.report.transfers
    );
}

#[test]
fn imported_watts_are_not_a_physical_oil_inlet() {
    let raw = catalog();
    let mut f = heater(false);
    f.mechanics[1].enabled = false;
    f.targets.push(FlowTarget {
        id: TargetId(21),
        flow: DualVar::FluidFuel {
            filter: "oil".into(),
        },
        amount: -75.,
    });
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, result, snapshot) = solve_using(&f, &store);
    let demand = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    let [group] = demand.fluid_fuel_groups() else {
        panic!()
    };
    assert!(group.supplies.is_empty());
    let inlet = &group.inlets[&MechanicId(5)];
    assert_eq!(inlet.watts, 75.);
    assert!(inlet.has_abstract_supply);
    assert!(inlet.sources.is_empty());
    let opts = LayoutOptions::default();
    let err = build_with_planner(&demand, &opts, &FluidPower)
        .err()
        .unwrap();
    assert!(err.contains("无物料凭据"), "{err}");
    assert!(build_with_planner(&demand, &opts, &Feed(&[(5, 6)])).is_err());
    assert!(demand.fuel_assignments().is_empty());
}

#[test]
fn a_planner_cannot_replace_the_checked_view_with_another_solved_site() {
    // Even a different, static solve (whose lifetime can escape the
    // callback) with perfectly valid geometry cannot stand in for this one.
    use std::sync::LazyLock;
    static OTHER: LazyLock<(GameState, SolveResult, SolveSnapshot, FluidPortRegistry)> =
        LazyLock::new(|| {
            let raw = catalog();
            let store = PrototypeStore::load(&raw).unwrap();
            let (game, solved, snapshot) = solve_using(&heater(true), &store);
            (
                game,
                solved,
                snapshot,
                FluidPortRegistry::from_raw_dump(&raw),
            )
        });
    static FOREIGN: LazyLock<ProductionDemand<'static>> = LazyLock::new(|| {
        let (game, solved, snapshot, ports) = &*OTHER;
        ProductionDemand::from_snapshot(snapshot, solved, ports, game).unwrap()
    });
    let (raw, f) = two_burners(false, 1.);
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, result, snapshot) = solve_using(&f, &store);
    let demand = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    let error = Proposal::with_fluid_fuels(
        &demand,
        [
            (MechanicId(5), MechanicId(6), 1.),
            (MechanicId(8), MechanicId(9), 1.),
        ],
        |_| FluidPower.propose(&FOREIGN, &LayoutOptions::default()),
    )
    .err()
    .unwrap();
    assert!(error.contains("同一输入快照"), "{error}");
}

struct SplitSite<'a>(&'a [(u64, u64, f64)]);
impl Planner for SplitSite<'_> {
    fn id(&self) -> &str {
        "example.split-site"
    }
    fn label(&self) -> &str {
        "独立供给切口"
    }
    fn propose<'a>(
        &self,
        d: &'a ProductionDemand<'_>,
        _: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        let shares = self
            .0
            .iter()
            .map(|&(c, s, f)| (MechanicId(c), MechanicId(s), f));
        Proposal::with_fluid_fuels(d, shares, |view| {
            let mut bp = Blueprint::new("boiler", None, vec![]);
            bp.entities
                .push(BlueprintEntity::new(1, "heater", 1.5, 1.5));
            let id = MechanicId(5);
            Proposal::assigned(
                view,
                None,
                [id],
                bp,
                [(
                    id,
                    crate::DevicePlacement {
                        entity: 1,
                        load: 0.5,
                    },
                )],
            )
            .map(Some)
        })
    }
}

#[test]
fn a_shared_supply_can_reserve_fractional_loads_offsite_but_not_mix_an_installed_box() {
    let (raw, mut f) = two_burners(false, 2.);
    for (row, amount) in f.targets.iter_mut().zip([0.5, 1.5, -4., -2.]) {
        row.amount = amount;
    }
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, result, snapshot) = solve_using(&f, &store);
    let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    let opts = LayoutOptions::default();
    // 150 W of each fuel. The site uses 75 W oil. The other row needs
    // all 225 W of the remaining supply, with one third from oil.
    let plan = build_with_planner(
        &d,
        &opts,
        &SplitSite(&[(5, 6, 1.), (8, 6, 1. / 3.), (8, 9, 2. / 3.)]),
    )
    .unwrap();
    assert!(plan.verification.routing_passed());
    assert!(!plan.covers_all_activities());
    assert_eq!(plan.boundary.onsite, [MechanicId(5)]);
    assert_eq!(plan.boundary.offsite, [MechanicId(8)]);
    let mut actual: Vec<_> = plan
        .boundary
        .fuel_assignments
        .iter()
        .map(|a| (a.consumer.0, a.source.unwrap().0, a.rate, a.watts))
        .collect();
    actual.sort_by_key(|&(c, s, _, _)| (c, s));
    assert_eq!(actual, [(5, 6, 1., 75.), (8, 6, 1., 75.), (8, 9, 2., 150.)]);
    for (fluid_name, local, remote) in [("oil", 1.5, -2.5), ("gas", 0., -2.)] {
        let p = plan
            .boundary
            .flows
            .iter()
            .find(|f| f.flow == fluid(fluid_name, 15))
            .unwrap();
        assert_eq!((p.input, p.offsite), (local, remote));
    }
    let remote = &plan.plan.offsite[0];
    assert_eq!(
        remote
            .ports
            .iter()
            .filter(|p| p.role == crate::PortRole::Fuel)
            .count(),
        2
    );
    for (oil, gas) in [
        (0.5, 0.5),
        (0.25, 0.75),
        (0.25, 0.5),
        (f64::NAN, 0.5),
        (0., 1.),
        (-1., 2.),
    ] {
        let split = SplitSite(&[(5, 6, 1.), (8, 6, oil), (8, 9, gas)]);
        assert!(build_with_planner(&d, &opts, &split).is_err());
    }
    let split = SplitSite(&[(5, 6, 0.5), (5, 9, 0.5), (8, 6, 0.5), (8, 9, 0.5)]);
    let error = build_with_planner(&d, &opts, &split).err().unwrap();
    assert!(error.contains("分组接入"), "{error}");
    assert!(d.fuel_assignments().is_empty());
}

#[test]
fn real_oil_still_proves_a_burner_when_abstract_gas_serves_an_energy_order() {
    let mut raw = catalog();
    raw["fluid"]["gas"] = raw["fluid"]["oil"].clone();
    raw["boiler"]["heater"]["energy_source"]["fluid_box"]
        .as_object_mut()
        .unwrap()
        .remove("filter");
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    for real in [1., 0.5] {
        let mut f = heater(false);
        f.external_inputs.clear();
        f.targets.extend([
            FlowTarget {
                id: TargetId(10),
                flow: fluid("oil", 15),
                amount: -(0.5 + real),
            },
            FlowTarget {
                id: TargetId(11),
                flow: DualVar::FluidFuel {
                    filter: "gas".into(),
                },
                amount: -(150. - real * 75.),
            },
            FlowTarget {
                id: TargetId(12),
                flow: DualVar::FluidFuel {
                    filter: String::new(),
                },
                amount: 75.,
            },
        ]);
        let (game, result, snapshot) = solve_using(&f, &store);
        let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
        let [group] = d.fluid_fuel_groups() else {
            panic!()
        };
        assert!(group.inlets[&MechanicId(5)].has_abstract_supply);
        assert_eq!(group.supplies[&MechanicId(6)].wildcard_watts, real * 75.);
        let built = build_with_planner(&d, &LayoutOptions::default(), &Feed(&[(5, 6)]));
        if real < 1. {
            assert!(built.is_err());
        } else {
            let bp = built.unwrap();
            let [draw] = bp.boundary.fuel_assignments.as_slice() else {
                panic!()
            };
            assert_eq!(draw.fuel, fluid("oil", 15));
            assert_eq!((draw.rate, draw.watts), (1., 75.));
            assert_eq!(
                bp.boundary.transfers.as_ref().unwrap(),
                &result.report.transfers
            );
            assert_eq!(bp.plan.circuits.len(), 3);
        }
    }
}

#[test]
fn a_fixed_fuel_transfer_can_narrow_an_interval_once_and_preserve_the_residual() {
    let mut raw = catalog();
    raw["fluid"]["oil"]["max_temperature"] = json!(100);
    raw["boiler"]["heater"]["energy_source"]["minimum_input_temperature"] = json!(50);
    for residual in [0., 1.] {
        let mut f = heater(false);
        f.external_inputs.clear();
        f.targets.extend([
            FlowTarget {
                id: TargetId(10),
                flow: fluid("oil", 15),
                amount: -0.5,
            },
            FlowTarget {
                id: TargetId(11),
                flow: fluid("oil", 80),
                amount: -(1. + residual),
            },
            FlowTarget {
                id: TargetId(12),
                flow: DualVar::FluidFuel {
                    filter: "oil".into(),
                },
                amount: 75. * residual,
            },
        ]);
        let store = PrototypeStore::load(&raw).unwrap();
        let ports = FluidPortRegistry::from_raw_dump(&raw);
        let (game, result, snapshot) = solve_using(&f, &store);
        let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
        let [draw] = d.fuel_assignments() else {
            panic!(
                "missing draw: {:?}, {:?}",
                d.fluid_fuel_groups(),
                result.report.transfers
            )
        };
        assert_eq!(draw.fuel, fluid("oil", 80));
        assert_eq!((draw.rate, draw.watts), (1., 75.));
        let wide = DualVar::Fluid {
            name: "oil".into(),
            temperature: [15.into(), 100.into()],
        };
        let transfer = result
            .report
            .transfers
            .iter()
            .find(|e| e.from == draw.fuel && e.to == wide)
            .unwrap();
        assert_eq!(transfer.amount, 1. + residual);
        assert_eq!(transfer.released_heat_watts, 0.);
        let out = build_with_planner(&d, &LayoutOptions::default(), &FluidPower).unwrap();
        assert!(out.verification.routing_passed());
        let balance = out
            .boundary
            .flows
            .iter()
            .find(|b| b.flow == draw.fuel)
            .unwrap();
        assert_eq!(
            (balance.input, balance.solved),
            (1., Some(-(1. + residual)))
        );
        if residual != 0. {
            let broad = out.boundary.flows.iter().find(|b| b.flow == wide).unwrap();
            assert_eq!(broad.offsite, -residual);
            assert_eq!(out.boundary.offsite, [MechanicId(6)]);
        }
        assert_eq!(
            out.boundary.transfers.as_ref().unwrap(),
            &result.report.transfers
        );
    }

    // Only one of the two required fuel units is hot. The two identical
    // minimum-temperature inlets cannot both spend the receipt for 80 °C.
    let mut f = heater(false);
    third_product(&mut raw, &mut f, false, 0.5);
    f.external_inputs.clear();
    f.targets.extend([
        FlowTarget {
            id: TargetId(10),
            flow: fluid("oil", 15),
            amount: -2.,
        },
        FlowTarget {
            id: TargetId(11),
            flow: fluid("oil", 80),
            amount: -1.,
        },
    ]);
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, result, snapshot) = solve_using(&f, &store);
    let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    assert!(d.fuel_assignments().is_empty());
    let err = build_with_planner(&d, &LayoutOptions::default(), &FluidPower)
        .err()
        .unwrap();
    assert!(err.contains("定温转移凭据"), "{err}");
}

#[test]
fn identical_controls_share_compatibility_without_coalescing_inlet_loads() {
    let (raw, mut f) = two_burners(false, 1.);
    let mut same = f.mechanics[0].clone();
    same.id = MechanicId(20);
    f.mechanics.push(same);
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let (game, mut result, snapshot) = solve_using(&f, &store);
    // Repartition identical columns without changing a single LP total.
    let SolveStatus::Solved { mechanics, .. } = &mut result.status else {
        panic!()
    };
    let duplicate = |m: &metatorio_runtime::solve::MechanicSolution| matches!(m.mechanic.0, 5 | 20);
    let base = mechanics.iter().find(|r| duplicate(r)).unwrap().clone();
    mechanics.retain(|r| !duplicate(r));
    for (id, amount) in [(5, 0.125), (20, 0.375)] {
        let mut row = base.clone();
        row.mechanic = MechanicId(id);
        row.amount = amount;
        mechanics.push(row);
    }
    let d = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game).unwrap();
    let [group] = d.fluid_fuel_groups() else {
        panic!()
    };
    let a = &group.inlets[&MechanicId(5)];
    let b = &group.inlets[&MechanicId(20)];
    assert!(Arc::ptr_eq(&a.sources, &b.sources));
    assert_eq!((a.watts, b.watts), (18.75, 56.25));
    let bp = build_with_planner(
        &d,
        &LayoutOptions::default(),
        &Feed(&[(5, 6), (20, 6), (8, 9)]),
    )
    .unwrap();
    assert_eq!(bp.boundary.fuel_assignments.len(), 3);
}
