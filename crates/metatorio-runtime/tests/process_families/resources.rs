//! A control cabinet issues two inspection permits per second. Independently
//! registered sorters need one permit per plate. Neither plugin owns a
//! Factorio item, and only the contract, not the device revisions, is shared.
use super::*;
use metatorio_factorio_output::SolvedActivity;
use metatorio_runtime::analysis::{Budget, Indicator, LinearIndicator, LinearTerm, Measure};
use metatorio_runtime::flow::FlowKey;
use processes::{Declaration, ResourceId};

fn permit() -> ResourceId {
    ResourceId::new("分拣/质检", 2, "验收@1").unwrap()
}

fn alternatives() -> [ResourceId; 2] {
    [
        ResourceId::new("厂区", 2, "验收@1").unwrap(),
        ResourceId::new("分拣/质检", 1, "验收@1").unwrap(),
    ]
}

fn sorter() -> Sorter {
    Sorter {
        permit: Some(permit()),
        ..Default::default()
    }
}

fn equipment() -> (Games, Value) {
    let mut data = raw();
    data["container"]["cabinet"] = data["container"]["sorter"].clone();
    let mut app = App::new().add(factorio::install);
    app.provide::<Provider>(processes::provider("sorter", 4, "分拣", "分拣机", sorter()));
    app.provide::<Provider>(processes::compiled_provider(
        "cabinet",
        7,
        "控制",
        "控制柜",
        |_| {
            Ok(["current", "other", "old"]
                .into_iter()
                .zip([permit()].into_iter().chain(alternatives()))
                .map(|(id, key)| Declaration {
                    id: id.into(),
                    title: "验收".into(),
                    facets: vec![],
                    process: Process {
                        machine: "cabinet".into(),
                        required_tile: None,
                        watts: 0.,
                        ports: vec![(DualVar::Resource(key), 2.)],
                    },
                })
                .collect())
        },
    ));
    (app.try_finish(Games::assemble).unwrap(), data)
}

fn quote(flow: DualVar, site: Option<Location>, penalty: f64) -> AppMessage {
    if let Some(location) = site {
        AppMessage::Universe {
            project: P,
            universe: U,
            action: UniverseAction::Table(TableAction::ExternalInput(ExternalInputAction::add(
                LocatedDualVar::new(location, flow),
                penalty,
            ))),
        }
    } else {
        AppMessage::Factory {
            project: P,
            factory: F,
            action: FactoryAction::Table(TableAction::ExternalInput(ExternalInputAction::add(
                flow, penalty,
            ))),
        }
    }
}

#[test]
fn a_saved_order_can_buy_a_declared_contract_but_cannot_rebind_it_by_name() {
    // The consumer alone declares the balance. No cabinet and no production
    // row can mask a stale purchase by causing a missing-machine error.
    let key = DualVar::Resource(permit());
    let mut doc = document();
    doc["projects"][0]["factories"][0]["targets"][0]["flow"] = json!(key);
    doc["projects"][0]["universes"][0]["targets"][0]["flow"]["flow"] = json!(key);
    let mut rt = setup(doc, installed(sorter(), 4), raw());
    for (scope, site) in [
        (F.into(), None),
        (U.into(), Some(Location::planet("nauvis"))),
    ] {
        rt.dispatch(quote(key.clone(), site.clone(), 0.25)).unwrap();
        let solved = rt.solve_scope(P, scope).unwrap();
        let [trade] = solved.report().supplies.as_slice() else {
            panic!("{solved:?}")
        };
        assert_eq!(trade.resource.flow, key);
        assert_eq!(trade.resource.location, site);
        close(trade.amount, 6.);
        close(trade.cost, 1.5);
    }
    let saved = rt.document_for_save(P).unwrap();
    let replacement = Sorter {
        permit: Some(alternatives()[1].clone()),
        ..Default::default()
    };
    let other = reopen(json!(saved), installed(replacement, 5), raw());
    for scope in [F.into(), U.into()] {
        let error = other.solve_scope(P, scope).unwrap_err();
        assert!(matches!(error, RuntimeError::Diagnostic(d) if d.flows.contains(&key)));
    }
    assert_eq!(other.document_for_save(P).unwrap(), saved);
}

fn check(rt: &Runtime, solved: &ScopedSolution, bought: f64, expected: f64) {
    fn ports<D, K: FlowKey>(
        rows: &[SolvedActivity<'_, D, K>],
        site: Option<&Location>,
        bought: f64,
    ) {
        let wanted = DualVar::Resource(permit());
        let (mut cabinets, mut issued, mut used) = (0., 0., 0.);
        for row in rows {
            for (key, rate) in row.ports.iter().filter(|(k, _)| k.flow() == &wanted) {
                assert_eq!(key.location(), site);
                if rate > 0. {
                    cabinets += row.row.amount;
                    issued += rate;
                } else {
                    used -= rate;
                }
            }
        }
        close(cabinets, (6. - bought) / 2.);
        close(issued, 6. - bought);
        close(used, 6.);
    }
    let site = (solved.scope_key().1 == U.into()).then(|| Location::planet("nauvis"));
    match solved {
        ScopedSolution::Factory(result) => {
            let SolveStatus::Solved { cost, .. } = &result.status else {
                panic!("{result:?}")
            };
            close(*cost, expected);
            let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
            ports(&snapshot.delivery(result).unwrap().activities, None, bought);
        }
        ScopedSolution::Universe(result) => {
            let UniverseSolveStatus::Solved { cost, .. } = &result.status else {
                panic!("{result:?}")
            };
            close(*cost, expected);
            let snapshot = rt.universe_snapshot_inputs(P, U).unwrap();
            ports(
                &snapshot.delivery(result).unwrap().activities,
                site.as_ref(),
                bought,
            );
        }
    }
    let purchases = &solved.report().supplies;
    close(
        purchases
            .iter()
            .find(|p| p.resource.flow == item("ore"))
            .unwrap()
            .amount,
        6.,
    );
    let mut imported = purchases
        .iter()
        .filter(|p| matches!(p.resource.flow, DualVar::Resource(_)));
    if bought > 0. {
        let receipt = imported.next().unwrap();
        assert_eq!(receipt.resource.flow, DualVar::Resource(permit()));
        assert_eq!(receipt.resource.location, site);
        close(receipt.amount, bought);
        close(receipt.cost, bought * 0.25);
    }
    assert!(imported.next().is_none());
}

fn local_quota(rt: &mut Runtime, scope: AnalysisScope, location: Option<Location>) {
    let mut budgets = rt.state().read_scope(P, scope).unwrap().budgets().to_vec();
    budgets.push(Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            id: "inspection:local".into(),
            version: 1,
            label: "现场验收".into(),
            unit: "/s".into(),
            assumptions: vec![],
            terms: vec![LinearTerm {
                location,
                factor: 1.,
                measure: Measure::NetOutput(DualVar::Resource(permit())),
            }],
        })),
        min: Some(4.),
        max: None,
        penalty: None,
    });
    rt.dispatch(AppMessage::edit(
        P,
        scope,
        ScopeAction::SetBudgets(BudgetEdit {
            expected: None,
            budgets,
        }),
    ))
    .unwrap();
}

#[test]
fn independent_devices_share_only_the_selected_local_contract() {
    let (games, data) = equipment();
    for mode in [PlanMode::Physical, PlanMode::Optimized] {
        let mut rt = setup(document(), games.clone(), data.clone());
        mode.install(&mut rt);
        let store = rt.context_store_by_id("book").unwrap();
        assert_eq!(Processes::active(store).resources().len(), 3);
        let here = Some(Location::planet("nauvis"));
        for site in [None, here.clone()] {
            let before = rt.input_version();
            let unknown = ResourceId::new("分拣/质检", 3, "验收@1").unwrap();
            assert!(
                rt.dispatch(quote(DualVar::Resource(unknown), site.clone(), 0.))
                    .is_err()
            );
            assert_eq!(rt.input_version(), before);
            // None of these free offers can replace a cabinet.
            let custom = DualVar::Custom {
                name: permit().id().into(),
            };
            for key in alternatives()
                .map(DualVar::Resource)
                .into_iter()
                .chain([custom])
            {
                rt.dispatch(quote(key, site.clone(), 0.)).unwrap();
            }
        }
        rt.dispatch(quote(
            DualVar::Resource(permit()),
            Some(Location::Space),
            0.,
        ))
        .unwrap();
        for scope in [F.into(), U.into()] {
            let plan = rt.auto_plan_scope(P, scope).unwrap();
            close(plan.report().plan.as_ref().unwrap().objective, 13.);
            check(&rt, &plan, 0., 13.);
        }
        let saved = json!(rt.document_for_save(P).unwrap());
        let mut incomplete = saved.clone();
        incomplete["schema_version"]["requires"]
            .as_array_mut()
            .unwrap()
            .retain(|name| name != "resource-keys");
        assert!(ProjectImport::parse(&incomplete.to_string()).is_err());
        let mut rt = reopen(saved, games.clone(), data.clone());
        for (scope, site) in [(F.into(), None), (U.into(), here)] {
            check(&rt, &rt.solve_scope(P, scope).unwrap(), 0., 13.);
            rt.dispatch(quote(DualVar::Resource(permit()), site.clone(), 0.25))
                .unwrap();
            check(&rt, &rt.solve_scope(P, scope).unwrap(), 6., 11.5);
            // A cheap import meets the order but cannot count as local output.
            local_quota(&mut rt, scope, site);
            let split = rt.solve_scope(P, scope).unwrap();
            close(split.report().budgets.last().unwrap().value, 4.);
            check(&rt, &split, 2., 12.5);
            rt.undo().unwrap();
            rt.undo().unwrap();
            check(&rt, &rt.solve_scope(P, scope).unwrap(), 0., 13.);
        }
    }
}
