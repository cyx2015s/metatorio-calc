//! One valve moves steam between two circuits at the same site. Cooling
//! before it crosses belongs to the inlet circuit, including recovered heat.
use super::*;
use metatorio_core::Accessible;
use metatorio_runtime::analysis::{Budget, Indicator};
use processes::{
    Declaration, DimensionValue, Dimensions, Inventory, Manifest, ResourceId, WithSite,
};

const RELEASED: f64 = (500. - 165.) * 200.;

fn circuit(name: &str) -> DimensionValue {
    DimensionValue {
        axis: ResourceId::new("works", 1, "circuit").unwrap(),
        member: name.into(),
    }
}

fn port(name: &str, flow: DualVar) -> Resource {
    Resource {
        flow,
        dimensions: Dimensions::new([circuit(name)]).unwrap(),
        location: None,
    }
}

fn steam(t: i32) -> DualVar {
    DualVar::fluid("steam".into(), [t.into(); 2])
}

fn valve() -> Games {
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(processes::compiled_provider(
        "valve",
        1,
        "Valve",
        "Transfer without reheating",
        |_| {
            Ok(Manifest {
                inventory: Inventory {
                    dimensions: ["feed", "load", "reserve"].map(circuit).into(),
                    ..Default::default()
                },
                modes: vec![Declaration {
                    id: "pass".into(),
                    title: "Feed to load".into(),
                    facets: vec![],
                    process: WithSite {
                        required_site: Some(Location::planet("nauvis")),
                        physical: Process {
                            machine: Some("sorter".into()),
                            required_tile: None,
                            watts: 0.,
                            ports: vec![
                                (port("feed", steam(165)), -1.),
                                (port("load", steam(165)), 1.),
                            ],
                            ..Default::default()
                        },
                    },
                }],
            })
        },
    ));
    app.try_finish(Games::assemble).unwrap()
}

fn check(rt: &Runtime, solved: &ScopedSolution) {
    let SolveStatus::Solved { cost, .. } = solved.status else {
        panic!("{solved:?}");
    };
    close(cost, 8.);
    let here = |line: &str, flow| port(line, flow).at_default(Some(&Location::planet("nauvis")));
    let hot = here("feed", steam(500));
    let cold = here("feed", steam(165));
    let [buy] = solved.report.supplies.as_slice() else {
        panic!("{:?}", solved.report.supplies)
    };
    assert_eq!(buy.resource, hot);
    close(buy.amount, 1.);
    close(buy.cost, 7.);
    close(solved.report.budgets[0].value, 1.);
    let [cooling] = solved.report.transfers.as_slice() else {
        panic!("{:?}", solved.report.transfers)
    };
    assert_eq!(cooling.from, hot);
    assert_eq!(cooling.to, cold);
    close(cooling.amount, 1.);
    let (heat, watts) = cooling.heat.as_ref().unwrap();
    assert_eq!(heat, &here("feed", DualVar::fluid_heat("steam".into())));
    close(*watts, RELEASED);

    let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
    let delivered = snapshot.delivery(solved).unwrap();
    let [valve] = delivered.activities.as_slice() else {
        panic!("expected only the valve")
    };
    close(valve.row.amount, 1.);
    // A fixed device must keep its installation when the table moves.
    assert_eq!(
        rt.state().read_scope(P, F).unwrap().row(0).location,
        Some(&Location::planet("nauvis"))
    );
    for (resource, rate) in [(cold, -1.), (here("load", steam(165)), 1.)] {
        close(
            valve
                .ports
                .iter()
                .filter(|(key, _)| **key == resource)
                .map(|(_, v)| v)
                .sum(),
            rate,
        );
    }
}

#[test]
fn only_the_valve_can_cross_circuits_and_cooling_pays_the_feed_side() {
    let mut data = raw();
    data["fluid"] =
        json!({"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}});
    let annex = Location::planet("nauvis").named("Annex");
    let heat = || DualVar::fluid_heat("steam".into());
    let feed = port("feed", steam(500));
    let table = FactoryDocument {
        id: F,
        settings: FactorySettings {
            planet: Some("nauvis".into()),
            ..Default::default()
        },
        strict_source: true,
        strict_sink: true,
        targets: vec![
            FlowTarget {
                id: TargetId(1),
                flow: port("load", steam(165)),
                amount: 1.,
            },
            FlowTarget {
                id: TargetId(2),
                flow: port("feed", heat()),
                amount: RELEASED,
            },
        ],
        // Cheaper steam exists next door, and here on another circuit.
        external_inputs: vec![
            ExternalInput {
                id: ExternalInputId(1),
                flow: feed.at_default(Some(&annex)),
                penalty: 1.,
            },
            ExternalInput {
                id: ExternalInputId(2),
                flow: port("reserve", steam(500)),
                penalty: 2.,
            },
            ExternalInput {
                id: ExternalInputId(3),
                flow: feed.clone(),
                penalty: 7.,
            },
        ],
        budgets: vec![Budget {
            metric: Indicator::Supply(feed),
            min: None,
            max: Some(1.),
            penalty: None,
        }],
        ..Default::default()
    };
    let mut settings = ProjectSettings::default();
    settings.all_accessible = false;
    settings.milestones = [
        Accessible::planet("nauvis".into()),
        Accessible::entity("sorter".into()),
    ]
    .map(|node| Milestone {
        node,
        unlocked: true,
    })
    .into();
    let doc = AppDocument::from_projects(vec![ProjectDocument {
        id: P,
        context_id: Some("book".into()),
        settings,
        scopes: vec![table],
        ..Default::default()
    }]);
    let blocked = |rt: &Runtime| {
        let result = rt.solve(P, F).unwrap();
        assert!(
            matches!(
                result.status,
                SolveStatus::NotSolved {
                    reason: solve::FailureReason::Infeasible,
                    ..
                }
            ),
            "{result:?}"
        );
    };
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = mount(doc.clone(), valve(), data.clone());
        mode.install(&mut rt);
        // Moving an existing stock never unlocks its production.
        assert!(
            !rt.project_accessibility(P)
                .unwrap()
                .is_flow_accessible(&steam(165))
        );
        rt.dispatch(AppMessage::Settings {
            project: P,
            target: None,
            action: SettingAction::AddMilestone {
                node: Accessible::fluid("steam".into()),
                unlocked: true,
            },
        })
        .unwrap();
        assert!(
            rt.project_accessibility(P)
                .unwrap()
                .is_flow_accessible(&steam(165))
        );
        blocked(&rt);
        let solved = rt.auto_plan(P, F).unwrap();
        check(&rt, &solved);
        let mut rt = reopen(
            json!(rt.document_for_save(P).unwrap()),
            valve(),
            data.clone(),
        );
        check(&rt, &rt.solve(P, F).unwrap());
        for resource in [
            port("load", heat()),
            port("feed", heat()).at_default(Some(&annex)),
        ] {
            rt.dispatch(AppMessage::edit(
                P,
                F,
                ScopeAction::Target(TargetAction::SetFlow {
                    target: TargetId(2),
                    resource,
                }),
            ))
            .unwrap();
            blocked(&rt);
            rt.undo().unwrap();
        }
        check(&rt, &rt.solve(P, F).unwrap());
    }
}

/// The consumer is visited before the producer. Neither the destination
/// catalog nor any local order ever names 338 °C. Losing the grade would
/// leave only the turbine's unusable rated point at 500 °C.
#[test]
fn a_late_remote_delivery_can_run_a_local_turbine_at_its_exact_grade() {
    let mut data = raw();
    data["fluid"] =
        json!({"steam":{"default_temperature":15,"max_temperature":500,"heat_capacity":"200J"}});
    data["generator"] = json!({"turbine":{
        "fluid_box":{"filter":"steam"}, "fluid_usage_per_tick":1./60., "maximum_temperature":500,
        "effectivity":1,"max_power_output":"1MW",
        "energy_source":{"type":"electric","usage_priority":"secondary-output"},
        "collision_box":[[0,0],[1,1]]
    }});
    let home = Location::planet("nauvis");
    let remote = home.clone().named("Geothermal plant");
    let fuel = Resource::new(remote.clone(), DualVar::item("ore".into()));
    let hot = Resource::new(home.clone(), steam(338));
    let mut app = App::new().add(factorio::install);
    let inlet = fuel.clone();
    let outlet = hot.clone();
    app.provide::<Provider>(processes::compiled_provider(
        "district",
        1,
        "District heating",
        "A remote outlet",
        move |_| {
            Ok(vec![Declaration {
                id: "steam".into(),
                title: "Steam".into(),
                facets: vec![],
                process: WithSite {
                    required_site: Some(remote.clone()),
                    physical: Process {
                        machine: Some("sorter".into()),
                        required_tile: None,
                        watts: 0.,
                        ports: vec![(inlet.clone(), -1.), (outlet.clone(), 1.)],
                        ..Default::default()
                    },
                },
            }])
        },
    ));
    let games = app.try_finish(Games::assemble).unwrap();
    let table = FactoryDocument {
        id: F,
        settings: FactorySettings {
            planet: Some("nauvis".into()),
            ..Default::default()
        },
        strict_source: true,
        strict_sink: true,
        targets: vec![FlowTarget {
            id: TargetId(1),
            flow: Resource::new(home, DualVar::electricity()),
            amount: (338. - 15.) * 200.,
        }],
        external_inputs: vec![ExternalInput {
            id: ExternalInputId(1),
            flow: fuel.clone(),
            penalty: 2.,
        }],
        ..Default::default()
    };
    let doc = AppDocument::from_projects(vec![ProjectDocument {
        id: P,
        context_id: Some("book".into()),
        scopes: vec![table],
        settings: ProjectSettings {
            all_accessible: true,
            ..Default::default()
        },
        ..Default::default()
    }]);
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = mount(doc.clone(), games.clone(), data.clone());
        mode.install(&mut rt);
        let solved = rt.auto_plan(P, F).unwrap();
        let plan = solved.report.plan.as_ref().unwrap();
        assert_eq!(
            matches!(plan.method, PlanMethod::ColumnGeneration { .. }),
            mode == PlanMode::Optimized
        );
        close(plan.objective, 4.);
        let [purchase] = solved.report.supplies.as_slice() else {
            panic!("{solved:?}")
        };
        assert_eq!(purchase.resource, fuel);
        close(purchase.amount, 1.);
        let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
        let delivered = snapshot.delivery(&solved).unwrap();
        let mut legs: Vec<_> = delivered
            .activities
            .iter()
            .flat_map(|a| a.ports.iter())
            .filter_map(|(k, v)| (*k == hot).then_some(v))
            .collect();
        legs.sort_by(f64::total_cmp);
        assert_eq!(legs.len(), 2);
        close(legs[0], -1.);
        close(legs[1], 1.);
    }
}
