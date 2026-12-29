use super::*;
use metatorio_core::{IdWithQuality, RecipeMechanic, Temperature};
use serde_json::json;

fn id(name: &str) -> IdWithQuality {
    IdWithQuality::new(name, "normal")
}

#[cfg(feature = "highs")]
fn check_ambiguous_supply(
    factory: &metatorio_runtime::solve::FactoryFrame,
    solved: &metatorio_runtime::solve::SolveStatus,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    game: &metatorio_core::GameState,
) {
    use metatorio_core::{FluidHeatMechanic, LocalActivity};
    use metatorio_runtime::{MechanicEntry, MechanicId, solve::SolveStatus};
    let rejected = |doc: &metatorio_runtime::solve::FactoryFrame, status: &SolveStatus| {
        crate::extract::production_plan(
            doc,
            status,
            store,
            ports,
            game,
            &crate::LayoutOptions::default(),
        )
        .unwrap_err()
        .to_string()
    };
    let mut changed = solved.clone();
    let SolveStatus::Solved { mechanics, .. } = &mut changed else {
        unreachable!()
    };
    let source = mechanics
        .iter_mut()
        .find(|m| m.mechanic == MechanicId(16))
        .unwrap();
    source.amount -= 2.;
    let mut hotter = source.clone();
    // Partial conversion and a virtual cooling contribution cannot be
    // projected onto a single physical source without a matching quantity.
    assert!(rejected(factory, &changed).contains("转换量"));
    let mut doc = factory.clone();
    *doc.mechanics[0].mechanic.components_mut().machine.unwrap() = id("steam-exhaust");
    assert!(rejected(&doc, solved).contains("副产物"));
    // 4 units at 165 °C plus 1 at 315 °C have the same total heat as
    // 6 at 165 °C. They cannot feed a shared, isothermal inlet.
    let mut doc = factory.clone();
    hotter.mechanic = MechanicId(20);
    hotter.amount = 1.;
    doc.mechanics.push(MechanicEntry {
        id: hotter.mechanic,
        enabled: true,
        mechanic: LocalActivity::fluid_heat(FluidHeatMechanic {
            fluid: "steam".into(),
            temperature: Some(315.into()),
        }),
    });
    let SolveStatus::Solved { mechanics, .. } = &mut changed else {
        unreachable!()
    };
    mechanics.push(hotter);
    assert!(rejected(&doc, &changed).contains("多个流体来源或供给温区"));
}

#[test]
fn energy_boxes_are_disjoint_from_recipe_storage_in_both_directions() {
    let raw = json!({
        "assembling-machine":{"unit":{
            "fluid_boxes":[
                {"production_type":"input","pipe_connections":[{"direction":0,"position":[0,-1]}]},
                {"production_type":"output","pipe_connections":[{"direction":8,"position":[0,1]}]}
            ],
            "energy_source":{"type":"fluid",
                "fluid_box":{"filter":"steam","pipe_connections":[
                    {"direction":4,"position":[1,0],"flow_direction":"input"},
                    {"direction":4,"position":[1,1],"flow_direction":"output"},
                    {"direction":4,"position":[1,-1],"connection_category":["special","default"]}
                ]},
                "output_fluid_box":{"pipe_connections":[{"direction":12,"position":{"x":-1,"y":0}}]},
                "spent_fluid":{"name":"condensate","amount":0.75}
            }
        }},
        "recipe":{"cycle":{
            "ingredients":[{"type":"fluid","name":"water","amount":1}],
            "results":[{"type":"fluid","name":"waste","amount":1}]
        }}
    });
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let ids = |fluid: &str, kind| ports.recipe_ports("unit", "cycle", fluid, kind, 0);
    assert_eq!(ids("water", Kind::Input), [0]);
    assert_eq!(ids("waste", Kind::Output), [1]);
    assert_eq!(ids("steam", Kind::Input), [2, 3]);
    assert_eq!(ids("condensate", Kind::Output), [4]);
    assert!(ids("acid", Kind::Input).is_empty());
    assert!(ids("acid", Kind::Output).is_empty());
    assert_eq!(ports.box_for_port("unit", 2), ports.box_for_port("unit", 3));
    assert_ne!(ports.box_for_port("unit", 0), ports.box_for_port("unit", 2));
    let rm = |name: &str| RecipeMechanic {
        machine: id("unit"),
        recipe: id("cycle"),
        fuel: Some(Fuel::Fluid {
            fluid: name.into(),
            temperature: None,
        }),
        ..Default::default()
    };
    ports
        .check_energy(MechanicComponents::recipe(&rm("steam")), &store)
        .unwrap();
    assert!(
        ports
            .check_energy(MechanicComponents::recipe(&rm("acid")), &store)
            .unwrap_err()
            .contains("过滤")
    );
    assert!(
        ports
            .check_energy(MechanicComponents::recipe(&rm("water")), &store)
            .unwrap_err()
            .contains("独立管口")
    );
}

#[test]
fn spent_temperature_must_be_unambiguous_and_representable() {
    let store = PrototypeStore::load(&json!({"fluid":{"brine":{
        "name":"brine","default_temperature":-15,"max_temperature":50
    }}}))
    .unwrap();
    let mut plan = FactoryPlan::default();
    let mut spec = SpentFluidSpecification {
        name: "brine".into(),
        amount: 1.,
        temperature: 0.,
    };
    plan.fluid_temperatures
        .insert("brine".into(), Temperature::from(-15).point());
    assert!(!exact_temperature(&store, &spec, &plan));
    plan.fluid_temperatures
        .insert("brine".into(), Temperature::from(0).point());
    assert!(exact_temperature(&store, &spec, &plan));
    spec.temperature = 152.;
    plan.fluid_temperatures
        .insert("brine".into(), Temperature::from(50).point());
    assert!(exact_temperature(&store, &spec, &plan));
    plan.fluid_temperatures
        .insert("brine".into(), Temperature::from(12).point());
    spec.temperature = 12.;
    assert!(exact_temperature(&store, &spec, &plan));
    spec.temperature = 12.5;
    assert!(!exact_temperature(&store, &spec, &plan));
    let exact = Temperature::new(12.5).unwrap();
    plan.fluid_temperatures
        .insert("brine".into(), exact.point());
    assert!(exact_temperature(&store, &spec, &plan));
    plan.fluid_temperatures
        .insert("brine".into(), [exact, 13.into()]);
    assert!(!exact_temperature(&store, &spec, &plan));
}

#[test]
fn unsupported_energy_connections_never_fall_back_to_a_recipe_inlet() {
    for port in [
        json!({"direction":4,"position":[1,0],"flow_direction":"output"}),
        json!({"direction":4,"position":[1,0],"connection_type":"underground"}),
        json!({"direction":4,"position":[1,0],"connection_category":"steam-pipe"}),
        json!({"direction":4,"positions":[[1,0],[0,1],[-1,0],[0,1]]}),
    ] {
        let raw = json!({"assembling-machine":{"unit":{
            "fluid_boxes":[{"production_type":"input","pipe_connections":[{"direction":0,"position":[0,-1]}]}],
            "energy_source":{"type":"fluid","fluid_box":{"filter":"steam","pipe_connections":[port]}}
        }}});
        let p = FluidPortRegistry::from_raw_dump(&raw);
        assert!(p.input_port_for_recipe("unit", "dry", "steam", 0).is_none());
        let rm = RecipeMechanic {
            machine: id("unit"),
            recipe: id("dry"),
            fuel: Some(Fuel::Fluid {
                fluid: "steam".into(),
                temperature: Some(165.into()),
            }),
            ..Default::default()
        };
        let err = p
            .check_energy(
                MechanicComponents::recipe(&rm),
                &PrototypeStore::load(&raw).unwrap(),
            )
            .unwrap_err();
        assert!(err.contains("能源入口") && err.contains("steam"), "{err}");
    }
}

#[cfg(feature = "highs")]
#[test]
fn solve_and_route_explicit_steam_and_report_unverified_heat_supply() {
    use crate::{LayoutOptions, ProductionDemand, verify_generated};
    use metatorio_core::{DualVar, LocalActivity};
    use metatorio_runtime::{
        document::*,
        id::*,
        solve::{Runtime, SolveStatus},
    };

    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let mut raw: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    raw["fluid"]["steam"]["spent_fluid"] = json!({"name":"water","amount":0.5,"temperature":35});
    raw["fluid"]["probe-oil"] = json!({
        "name":"probe-oil","default_temperature":15,"max_temperature":100,"fuel_value":"30kJ"
    });
    let names = [
        "steam-probe",
        "steam-only",
        "heat-probe",
        "steam-exhaust",
        "steam-auto",
        "steam-inherited",
        "oil-burner",
    ];
    let mut project = ProjectDocument {
        id: ProjectId(1),
        context_id: Some("probe".into()),
        ..Default::default()
    };
    project.settings.all_accessible = true;
    project.settings.solver = metatorio_solver::LpSolver::Highs;
    for (i, name) in names.into_iter().enumerate() {
        let heat = name == "heat-probe";
        let burns = name == "oil-burner";
        let (liquid, grade) = if burns {
            ("probe-oil", 16)
        } else {
            ("steam", 165)
        };
        let mut machine = raw["assembling-machine"]["assembling-machine-2"].clone();
        machine["name"] = json!(name);
        machine["energy_usage"] = json!("120kW");
        if name == "steam-only" {
            machine["fluid_boxes"] = json!([]);
        }
        machine["energy_source"] = if heat {
            json!({"type":"heat","min_working_temperature":500,"max_temperature":1000,"specific_heat":"1kJ","max_transfer":"1MW",
                   "connections":[{"direction":4,"position":[1,0]}]})
        } else {
            json!({"type":"fluid","burns_fluid":burns,"effectivity":1.0,"scale_fluid_usage":true,"fluid_usage_per_tick":1.0,
                   "fluid_box":{"filter":liquid,"production_type":"input","volume":100,
                                "pipe_connections":[{"flow_direction":"input","direction":4,"position":[1,0]}]}})
        };
        if burns {
            machine["energy_source"]["minimum_input_temperature"] = json!(15.5);
            machine["energy_source"]["maximum_input_temperature"] = json!(16.9);
        }
        if matches!(name, "steam-exhaust" | "steam-inherited") {
            machine["energy_source"]["output_fluid_box"] = json!({
                "production_type":"output","volume":100,"filter":"water",
                "pipe_connections":[{"flow_direction":"output","direction":12,"position":[-1,0]}]
            });
        }
        if name == "steam-exhaust" {
            machine["energy_source"]["spent_fluid"] = json!({"name":"water","amount":0.75});
        }
        raw["assembling-machine"][name] = machine;
        let mut doc = FactoryDocument {
            id: FactoryId(2 + i as u64),
            strict_source: true,
            strict_sink: false,
            ..Default::default()
        };
        doc.targets.push(FlowTarget {
            id: TargetId(10),
            flow: DualVar::Item(id("iron-gear-wheel")),
            amount: 1.5,
        });
        let recipe = RecipeMechanic {
            recipe: id("iron-gear-wheel"),
            machine: id(name),
            fuel: (!heat && name != "steam-auto").then(|| Fuel::Fluid {
                fluid: liquid.into(),
                temperature: (!burns).then_some(grade.into()),
            }),
            ..Default::default()
        };
        doc.mechanics.push(MechanicEntry {
            id: MechanicId(11),
            enabled: true,
            mechanic: LocalActivity::recipe(recipe),
        });
        if name == "steam-auto" {
            doc.mechanics.push(MechanicEntry {
                id: MechanicId(14),
                enabled: true,
                mechanic: LocalActivity::recipe(RecipeMechanic {
                    recipe: id("iron-stick"),
                    machine: id(name),
                    ..Default::default()
                }),
            });
            doc.targets.push(FlowTarget {
                id: TargetId(15),
                flow: DualVar::Item(id("iron-stick")),
                amount: 1.5,
            });
            doc.mechanics.push(MechanicEntry {
                id: MechanicId(16),
                enabled: true,
                mechanic: LocalActivity::fluid_heat(metatorio_core::FluidHeatMechanic {
                    fluid: "steam".into(),
                    temperature: Some(165.into()),
                }),
            });
        }
        let energy = if heat {
            DualVar::heat_at(600.)
        } else {
            DualVar::Fluid {
                name: liquid.into(),
                temperature: Temperature::from(grade).point(),
            }
        };
        for (j, flow) in [DualVar::Item(id("iron-plate")), energy]
            .into_iter()
            .enumerate()
        {
            doc.external_inputs.push(ExternalInput {
                id: ExternalInputId(12 + j as u64),
                flow,
                penalty: 0.,
            });
        }
        project.factories.push(doc);
    }
    // Ordinary electric machine on a real cold surface. The external heat
    // supplied to the LP still needs a player-built heating network.
    let mut cold = project.factories[0].clone();
    cold.id = FactoryId(2 + names.len() as u64);
    cold.settings.planet = Some("aquilo".into());
    let recipe = cold.mechanics[0].mechanic.components_mut();
    *recipe.machine.unwrap() = id("assembling-machine-2");
    *recipe.fuel.unwrap() = None;
    cold.external_inputs[1].flow = DualVar::Electricity;
    cold.external_inputs.push(ExternalInput {
        id: ExternalInputId(14),
        flow: DualVar::Heat,
        penalty: 0.,
    });
    project.factories.push(cold);
    let store = PrototypeStore::load(&raw).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&raw);
    let project_id = project.id;
    let mut runtime = Runtime::from_document(AppDocument {
        projects: vec![project],
        ..Default::default()
    })
    .unwrap();
    runtime
        .install_context("probe".into(), store.clone())
        .unwrap();
    let options = LayoutOptions::default();
    let factories = runtime
        .state()
        .read_project(project_id)
        .unwrap()
        .factories();
    assert_eq!(factories.len(), names.len() + 1);
    for (name, (id, _)) in names
        .into_iter()
        .chain(["assembling-machine-2"])
        .zip(factories)
    {
        let snapshot = runtime.solve_snapshot_inputs(project_id, id).unwrap();
        let (result, game) = snapshot.solve_with_environment().unwrap();
        assert!(
            matches!(result.status, SolveStatus::Solved { .. }),
            "{:?}",
            result.status
        );
        let g = ProductionDemand::from_snapshot(&snapshot, &result, &ports, &game)
            .unwrap()
            .build(&options)
            .unwrap();
        let bp = &g.blueprint;
        let audit = |p: &FluidPortRegistry| {
            verify_generated(bp, &options, &g.plan, &g.layout_report, &store, p)
        };
        if name == "assembling-machine-2" {
            assert!(game.entities_require_heating);
            assert_eq!(g.plan.unverified_production.len(), 1);
            for v in [g.verification.clone(), audit(&ports)] {
                assert!(v.routing_passed() && !v.passed, "{v:?}");
                assert_eq!(v.unverified.len(), 1);
                assert!(v.unverified[0].contains("供暖"));
            }
            continue;
        }
        if name == "heat-probe" {
            for v in [g.verification.clone(), audit(&ports)] {
                assert!(v.routing_passed(), "{v:?}");
                assert!(!v.passed);
                assert!(
                    v.unverified
                        .iter()
                        .any(|s| s.contains(name) && s.contains("热管"))
                );
            }
            assert!(
                bp.description
                    .as_deref()
                    .unwrap_or_default()
                    .contains("热管")
            );
            continue;
        }
        assert!(g.verification.passed, "{:?}", g.verification);
        let (expected, grade) = if name == "oil-burner" {
            let mut changed = g.plan.clone();
            changed
                .fluid_temperatures
                .insert("probe-oil".into(), Temperature::from(15).point());
            let report = verify_generated(bp, &options, &changed, &g.layout_report, &store, &ports);
            assert!(
                !report.passed
                    && report
                        .unverified
                        .iter()
                        .any(|s| s.contains("入口") && s.contains("温度")),
                "{report:?}"
            );
            ("probe-oil", 16)
        } else {
            ("steam", 165)
        };
        assert_eq!(
            g.plan.fluid_temperatures[expected],
            Temperature::from(grade).point()
        );
        // Both 30 kJ/unit of fuel and 0.2 kJ/°C * 150 °C supply 120 kW at 4/s.
        let [(fluid, rate)] = g.plan.external_fluids.as_slice() else {
            panic!("unexpected ports")
        };
        assert_eq!(fluid, expected);
        if name == "steam-auto" {
            assert!((rate - 6.).abs() < 1e-9, "{rate}");
            assert!(g.plan.offsite.is_empty());
            assert_eq!(g.plan.branches.len(), 2);
            for b in &g.plan.branches {
                assert!((b.fluid_inputs[0].1 - 4. * b.exact_machines).abs() < 1e-9);
            }
            check_ambiguous_supply(snapshot.frame(), &result.status, &store, &ports, &game);
        } else {
            assert!((rate - 4.).abs() < 1e-9);
        }
        let e = bp.entities.iter().find(|e| e.name == name).unwrap();
        // Independent of the registry and routing helper: this fixture always
        // has an east-facing energy inlet on a 3x3 machine, prior to rotation.
        let (dx, dy) = match e.direction.unwrap_or(0) {
            0 => (2., 0.),
            4 => (0., 2.),
            8 => (-2., 0.),
            12 => (0., -2.),
            _ => unreachable!(),
        };
        let sign = if e.mirror == Some(true) { -1. } else { 1. };
        if matches!(name, "steam-exhaust" | "steam-inherited") {
            let [(output, rate)] = g.plan.branches[0].fluid_outputs.as_slice() else {
                panic!("missing spent fluid")
            };
            assert_eq!(output, "water");
            let (amount, temperature) = if name == "steam-inherited" {
                (2., 35)
            } else {
                (3., 15)
            };
            assert!((rate - amount).abs() < 1e-9);
            assert_eq!(
                g.plan.fluid_temperatures["water"],
                Temperature::from(temperature).point()
            );
            let mut changed = g.plan.clone();
            changed
                .fluid_temperatures
                .insert("water".into(), Temperature::from(temperature + 1).point());
            let report = verify_generated(bp, &options, &changed, &g.layout_report, &store, &ports);
            assert!(
                !report.passed
                    && report
                        .unverified
                        .iter()
                        .any(|s| s.contains("废液") && s.contains("温度")),
                "{report:?}"
            );
            assert!(bp.entities.iter().any(|p| matches!(
                p.name.as_str(),
                "pipe" | "pipe-to-ground"
            ) && p.position.x == e.position.x - sign * dx
                && p.position.y == e.position.y - sign * dy));
        }
        assert!(
            bp.entities
                .iter()
                .any(|p| matches!(p.name.as_str(), "pipe" | "pipe-to-ground")
                    && p.position.x == e.position.x + sign * dx
                    && p.position.y == e.position.y + sign * dy)
        );
        if name == "steam-probe" {
            // Leave every machine, pipe and boundary in place. Swap the two
            // real storage positions: a pipe ending at a recipe inlet cannot
            // discharge into a fuel box even when its fluid and rate match.
            let mut wrong = ports.clone();
            let boxes = &mut std::sync::Arc::make_mut(&mut wrong.physical)
                .ports
                .get_mut(name)
                .unwrap()
                .faces;
            let last = boxes.len() - 1;
            boxes.swap(0, last);
            let report = audit(&wrong);
            assert!(!report.passed && !report.routing_passed());
            assert!(
                report
                    .fluid_transport_errors
                    .iter()
                    .any(|s| s.contains("steam")),
                "{report:?}"
            );
        }
    }
}
