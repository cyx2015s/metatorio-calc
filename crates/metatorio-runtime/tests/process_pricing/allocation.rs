//! A third-party separator, with no machine or freight component. Both
//! programs use the same names, signs and total throughput. Neither one
//! can fill this order on its own.
use super::*;
use metatorio_factorio_catalog::processes::{
    Declaration, DimensionValue, Dimensions, Process, Resource, ResourceId, compiled_provider,
};
use metatorio_factorio_model::budget::{LinearIndicator, LinearTerm, Measure};

fn inlet() -> Resource {
    Resource::new(Location::planet("nauvis"), DualVar::item("blank".into()))
}

fn outlet(side: &str) -> Resource {
    let id = |name| ResourceId::new("separator", 1, name).unwrap();
    Resource {
        location: Some(Location::custom(id("bin"))),
        flow: DualVar::item("plated".into()),
        dimensions: Dimensions::new([DimensionValue {
            axis: id("lane"),
            member: side.into(),
        }])
        .unwrap(),
    }
}

fn separator() -> Provider {
    compiled_provider("separator", 1, "Separator", "A passive splitter", |_| {
        Ok([(4., 1.), (8., 3.)]
            .into_iter()
            .map(|(n, fee)| Declaration {
                id: json!({"north":n}),
                title: format!("{n} N"),
                facets: vec![],
                process: Process {
                    required_site: inlet().location,
                    base_cost: fee,
                    ports: vec![
                        (Resource::from(inlet().flow), -10.),
                        (outlet("north"), n),
                        (outlet("south"), 10. - n),
                    ],
                    ..Default::default()
                },
            })
            .collect::<Vec<_>>())
    })
}

struct Check {
    omit: bool,
}

impl Algorithm for Check {
    fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
        let mut selected = vec![];
        for group in 0..round.family_count() {
            round.probe(
                group,
                |proposal| {
                    if proposal
                        .point()
                        .is_some_and(|p| p.key.provider == "separator")
                    {
                        assert!(proposal.machine().is_none());
                        !self.omit
                    } else {
                        true
                    }
                },
                |offer| {
                    if let Some(point) = offer.point().filter(|p| p.key.provider == "separator") {
                        let args: serde_json::Value = serde_json::from_str(&point.key.id).unwrap();
                        let north = args["north"].as_f64().unwrap();
                        let fee = if north == 4. { 1. } else { 3. };
                        let rc = round.cost_factor() * fee + 10. * round.price_at(&inlet()).input
                            - north * round.price_at(&outlet("north")).output
                            - (10. - north) * round.price_at(&outlet("south")).output;
                        close(offer.reduced_cost(), rc);
                    }
                    selected.push(offer)
                },
            )?;
        }
        Ok(if selected.is_empty() {
            Decision::NoImprovement
        } else {
            Decision::Admit(selected)
        })
    }
}

#[test]
fn a_passive_block_prices_every_outlet_even_if_the_host_has_no_bid() {
    let mut p = order::project(
        "plating",
        [
            ([TargetId(4), TargetId(5)], outlet("north").flow, 6.),
            ([TargetId(6), TargetId(7)], outlet("south").flow, 4.),
        ],
        [([ExternalInputId(8), ExternalInputId(9)], inlet().flow, 0.)],
    );
    p.settings.solver = LpSolver::Highs;
    p.settings.orbital_transport_costs.item_flow_penalty_per_sec = 0.;
    let north = outlet("north");
    let f = &mut p.scopes[0];
    f.targets[0].flow = north.clone();
    f.targets[1].flow = outlet("south");
    f.strict_sink = true;
    f.budgets = vec![
        Budget {
            metric: Indicator::Machines,
            min: None,
            max: Some(0.),
            penalty: None,
        },
        Budget {
            metric: Indicator::Linear(Box::new(LinearIndicator {
                version: 1,
                id: "separator:volume".into(),
                label: "North intake".into(),
                unit: "/s".into(),
                assumptions: vec![],
                terms: vec![LinearTerm {
                    location: north.location,
                    dimensions: north.dimensions,
                    measure: Measure::NetOutput(north.flow),
                    factor: 1.,
                }],
            })),
            min: None,
            max: Some(5.),
            penalty: Some(0.5),
        },
    ];
    let doc = AppDocument::from_projects(vec![p]);
    let test = |omit| {
        (
            "probe",
            Provider::new::<Pricing>(
                "probe",
                "Probe",
                "Compare bids at both endpoints",
                Arc::new(Check { omit }),
            ),
        )
    };
    let mut broken = with_pricing(
        doc.clone(),
        separator(),
        PlanMode::Optimized,
        Some(test(true)),
    );
    let before = broken.state().read_snapshot();
    assert!(matches!(
        broken.auto_plan(P, F),
        Err(RuntimeError::InvalidValue(_))
    ));
    assert!(before.is_current(broken.state()));
    for (mode, policy) in [
        (PlanMode::Physical, None),
        (PlanMode::Optimized, None),
        (PlanMode::Optimized, Some(test(false))),
    ] {
        let mut rt = with_pricing(doc.clone(), separator(), mode, policy);
        let solution = rt.auto_plan(P, F).unwrap();
        let SolveStatus::Solved {
            cost, mechanics, ..
        } = &solution.status
        else {
            panic!("{solution:?}")
        };
        close(*cost, 2.5);
        close(solution.report.budgets[1].value, 6.);
        close(solution.report.budgets[1].charge, 0.5);
        assert_eq!(mechanics.len(), 2);
        for m in mechanics {
            close(m.amount, 0.5);
        }
        let snapshot = rt.factory_snapshot(P, F).unwrap();
        let delivery = snapshot.delivery(&solution).unwrap();
        close(
            delivery.settlement.get(&inlet()).unwrap().exchange.purchase,
            10.,
        );
        for (bin, amount) in [("north", 6.), ("south", 4.)] {
            close(
                delivery
                    .settlement
                    .get(&outlet(bin))
                    .unwrap()
                    .solved
                    .unwrap(),
                amount,
            );
        }
    }
}
