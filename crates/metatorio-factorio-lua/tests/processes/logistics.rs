//! Same commodity at different stations, and at the same station on
//! independent channels. The Lua producer and Rust consumer share no code.
use super::{App, DualVar, Games, Path, ResourceId, import, install, install_processes, load};
use metatorio_games::{Preference, Provider, Source};
use metatorio_runtime::factorio::{
    self, Project,
    processes::{
        Declaration, DimensionValue, Dimensions, Location, Process, ProcessSearch, Processes,
        Resource, WithSite, compiled_provider,
    },
};
use metatorio_runtime::{
    AppMessage, BudgetEdit, Diagnostic, FactoryId, ProjectId, Runtime, ScopeAction, ScopedSolution,
    SettingAction, SettingValue, SolveStatus, TargetAction, TargetId,
    analysis::{Budget, Indicator, LinearIndicator, LinearTerm, Measure},
    column_gen::solve_autoplan_column_gen,
    settings::fields::AllAccessible,
    solve::{FailureReason, PlanMethod, factory_candidates},
};

const DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../example/extensions/se-logistics"
);
const DATA: &str = include_str!("../../../../example/extensions/se-logistics/dump.json");
const PROJECT: &str = include_str!("../../../../example/extensions/se-logistics/sample.metatorio");
const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);

fn contract(name: &str) -> ResourceId {
    ResourceId::new("se-logistics", 1, name).unwrap()
}

fn cargo(site: &str, channel: Option<&str>) -> Resource {
    Resource {
        dimensions: Dimensions::new(channel.map(|member| DimensionValue {
            axis: contract("channel"),
            member: member.into(),
        }))
        .unwrap(),
        ..Resource::new(
            Location::custom(contract(site)),
            DualVar::item("se-cargo".into()),
        )
    }
}

#[test]
fn native_consumer_can_select_a_lua_channel_and_return_stock_on_another_axis() {
    let mut app = App::new().add(factorio::install);
    install_processes(&mut app, [Path::new(DIR).join("manifest.json")]).unwrap();
    let lane = cargo("depot", Some("north"));
    let north = lane.dimensions.iter().next().unwrap().clone();
    let cargo = lane.flow.clone();
    let turn = DimensionValue {
        axis: ResourceId::new("inspection", 2, "channel").unwrap(),
        member: "north".into(),
    };
    let returned = |axes| Resource {
        dimensions: Dimensions::new(axes).unwrap(),
        ..Resource::from(cargo.clone())
    };
    let check_in = returned([north.clone(), turn.clone()]);
    let check_out = returned([turn.clone(), north.clone()]);
    let ports = vec![
        (lane.clone(), -6.),
        (Resource::from(cargo.clone()), 6.),
        (check_in.clone(), -1.),
        (check_out, 1.),
    ];
    app.provide::<Provider>(compiled_provider(
        "inspection",
        1,
        "检验",
        "提取北线的货物",
        move |_| {
            Ok(vec![Declaration {
                id: "inspect".into(),
                title: "检验".into(),
                facets: vec![],
                process: WithSite {
                    required_site: Some(Location::custom(contract("depot"))),
                    physical: Process {
                        machine: Some("se-terminal".into()),
                        ports: ports.clone(),
                        ..Default::default()
                    },
                },
            }])
        },
    ));
    let games = app.try_finish(Games::assemble).unwrap();
    let store = load(&games, &serde_json::from_str(DATA).unwrap()).unwrap();
    let catalog = Processes::active(&store);
    assert!(catalog.knows_site(&contract("ground")));
    assert!(!catalog.knows_site(&ResourceId::new("se-logistics", 2, "ground").unwrap()));
    assert!(catalog.knows_dimension(&turn));
    let orbit = Resource::new(Location::custom(contract("orbit")), cargo.clone());
    let (_, launch) = Processes::modes(&store)
        .find(|(key, _)| key.id == "launch")
        .unwrap();
    assert_eq!(
        launch.required_site(),
        Some(&Location::custom(contract("ground")))
    );
    assert_eq!(launch.net()[&cargo], -10.);
    assert!(launch.addressed_ports().contains(&(orbit.clone(), 0., 10.)));
    let mut search = ProcessSearch::words(None, "orbit south 全速");
    let (_, dispatch) = Processes::modes(&store)
        .find(|&(key, mode)| search.matches(key, Some(mode)))
        .unwrap();
    assert_eq!(dispatch.required_site(), orbit.location.as_ref());
    assert!(dispatch.addressed_ports().contains(&(orbit, -10., 0.)));
    assert!(dispatch.addressed_ports().contains(&(lane.clone(), 0., 6.)));
    assert_eq!(dispatch.items_per_second(), 20.);
    let choice = Processes::options(&store)
        .find(|p| p.process.id == "inspect")
        .unwrap();
    assert_eq!(choice.required_site, lane.location);
    let inspect = choice.process.get(&store).unwrap();
    assert_eq!(inspect.net()[&cargo], 6.);
    assert!(inspect.addressed_ports().contains(&(lane, -6., 0.)));
    assert!(inspect.addressed_ports().contains(&(check_in, -1., 1.)));
    assert_eq!(inspect.items_per_second(), 14.);
}

fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-8, "{actual} != {expected}");
}

#[test]
fn inventory_only_warehouses_trade_without_a_terminal_or_a_crafting_unlock() {
    use serde_json::{Value, json};
    let games = install(&Path::new(DIR).join("manifest.json")).unwrap();
    let games =
        metatorio_games::select_providers(games, "factorio/processes=se-logistics").unwrap();
    let mut data: Value = serde_json::from_str(DATA).unwrap();
    data.as_object_mut().unwrap().remove("container");
    let mut file: Value = serde_json::from_str(PROJECT).unwrap();
    let project = &mut file["projects"][0];
    project["settings"]["all_accessible"] = json!(false);
    let north = cargo("depot", Some("north"));
    let south = cargo("depot", Some("south"));
    project["scopes"][0]["external_inputs"] = json!([
        {"id":5, "flow":south, "penalty":3},
        {"id":6, "flow":north, "penalty":2}
    ]);
    let rt = import(&games, &data.to_string(), &file.to_string());
    assert!(
        !rt.project_accessibility(P)
            .unwrap()
            .is_item_accessible("se-cargo")
    );
    let solved = rt.solve(P, F).unwrap();
    let SolveStatus::Solved {
        cost, mechanics, ..
    } = &solved.status
    else {
        panic!("{:?}", solved.status);
    };
    assert!(mechanics.is_empty());
    near(*cost, 24.);
    for (stock, expected) in [(north, 6.), (south, 4.)] {
        let receipt = solved
            .report
            .supplies
            .iter()
            .find(|s| s.resource == stock)
            .unwrap();
        near(receipt.amount, expected);
    }

    // Even an installation with no choices has a distinct catalog. Turning
    // off the extension cannot silently reuse these sites from an old store.
    let catalog = load(&games, &data).unwrap();
    assert_eq!(Processes::modes(&catalog).len(), 0);
    let off = metatorio_games::select_providers(games, "factorio/processes=-").unwrap();
    let mut isolated = Runtime::new();
    isolated.install_games(off.clone()).unwrap();
    assert!(isolated.install_context("stock".into(), catalog).is_err());
    let fresh = load(&off, &data).unwrap();
    assert!(!Processes::active(&fresh).knows_site(&contract("depot")));
    isolated.install_context("stock".into(), fresh).unwrap();
}

fn price_north_overflow(rt: &mut Runtime) {
    let before = rt.state().read_scope(P, F).unwrap().budgets().to_vec();
    let mut budgets = before.clone();
    let north = cargo("depot", Some("north"));
    budgets.push(Budget {
        metric: Indicator::Linear(Box::new(LinearIndicator {
            version: 1,
            id: "se-logistics:north".into(),
            label: "北线入库".into(),
            unit: "件/秒".into(),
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
    });
    rt.dispatch(AppMessage::edit(
        P,
        F,
        ScopeAction::SetBudgets(BudgetEdit {
            budgets,
            expected: Some(before),
        }),
    ))
    .unwrap();
}

fn check_delivery(rt: &Runtime, solved: &ScopedSolution) {
    let SolveStatus::Solved { cost, .. } = &solved.status else {
        panic!("{:?}", solved.status)
    };
    // 2 terminals + 10 purchases at 2 + 0.5 for the sixth northern unit.
    // Counting both lanes would cost 24.5, metering the machine site only 22.
    near(*cost, 22.5);
    let [machines, intake] = solved.report.budgets.as_slice() else {
        panic!("{:?}", solved.report.budgets)
    };
    near(machines.value, 2.);
    near(intake.value, 6.);
    near(intake.charge, 0.5);
    let ground = cargo("ground", None);
    let orbit = cargo("orbit", None);
    let north = cargo("depot", Some("north"));
    let south = cargo("depot", Some("south"));
    let [purchase] = solved.report.supplies.as_slice() else {
        panic!("{:?}", solved.report.supplies)
    };
    assert_eq!(purchase.resource, ground);
    near(purchase.amount, 10.);
    near(purchase.cost, 20.);

    let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
    let delivery = snapshot.delivery(solved).unwrap();
    near(
        delivery.settlement.get(&ground).unwrap().exchange.purchase,
        10.,
    );
    for (stock, demand) in [(&north, 6.), (&south, 4.)] {
        let port = delivery.settlement.get(stock).unwrap();
        near(port.goal.unwrap(), demand);
        near(port.solved.unwrap(), demand);
    }
    // A zero net stock in orbit still needs both individual movements.
    let check = |id: &str, host: &Resource, expected: &[(&Resource, f64)]| {
        let activity = delivery
            .activities
            .iter()
            .find(|a| {
                a.definition
                    .components()
                    .process
                    .is_some_and(|p| p.id == id)
            })
            .unwrap();
        assert_eq!(activity.row.location, host.location);
        near(activity.row.amount, 1.);
        for &(resource, rate) in expected {
            let (_, actual) = activity.ports.iter().find(|(k, _)| *k == resource).unwrap();
            near(actual, rate);
        }
    };
    check("launch", &ground, &[(&ground, -10.), (&orbit, 10.)]);
    check(
        "dispatch",
        &orbit,
        &[(&orbit, -10.), (&north, 6.), (&south, 4.)],
    );
}

#[test]
fn both_planners_deliver_the_order_under_the_two_terminal_limit_and_reopen_it() {
    let mut games = install(&Path::new(DIR).join("manifest.json")).unwrap();
    for planner in ["physical", "optimize"] {
        games
            .set_preference("factorio", "plan", Preference::Provider(planner.into()))
            .unwrap();
        let mut rt = import(&games, DATA, PROJECT);
        price_north_overflow(&mut rt);
        if planner == "optimize" {
            let snapshot = rt.solve_snapshot_inputs(P, F).unwrap();
            let (_, cost, stats) = solve_autoplan_column_gen(&snapshot, |_, _| {}).unwrap();
            near(cost, 22.5);
            assert!(stats.added_columns > 0, "{stats:?}");
        }
        let solved = rt.auto_plan(P, F).unwrap();
        let plan = solved.report.plan.as_ref().unwrap();
        near(plan.objective, 22.5);
        if planner == "physical" {
            assert_eq!(plan.method, PlanMethod::Enumerated);
        } else {
            assert!(matches!(plan.method, PlanMethod::ColumnGeneration { .. }));
        }
        check_delivery(&rt, &solved);
        let dispatch = rt
            .state()
            .read_scope(P, F)
            .unwrap()
            .rows()
            .find(|row| row.content.process.is_some_and(|key| key.id == "dispatch"))
            .unwrap()
            .id;
        let accepted = rt.state().revision();
        for location in [Some(Location::custom(contract("depot"))), None] {
            let edit = ScopeAction::SetMechanicLocation {
                mechanic: dispatch,
                location,
            };
            assert!(rt.dispatch(AppMessage::edit(P, F, edit)).is_err());
            assert_eq!(rt.state().revision(), accepted);
            check_delivery(&rt, &rt.solve(P, F).unwrap());
        }
        let document = serde_json::to_string(&rt.document_for_save(P).unwrap()).unwrap();
        let session = games
            .open(
                "factorio",
                Source {
                    document: &document,
                    data: Some(DATA.as_bytes()),
                },
                "{}",
            )
            .unwrap();
        let reopened = session.read::<Project>().unwrap().runtime();
        check_delivery(reopened, &reopened.solve(P, F).unwrap());
    }
}

#[test]
fn a_locked_terminal_and_a_wrong_split_cannot_be_bypassed_by_changing_sites() {
    let games = install(&Path::new(DIR).join("manifest.json")).unwrap();
    let mut rt = import(&games, DATA, PROJECT);
    let node = DualVar::entity("se-terminal".into())
        .access_subject()
        .unwrap();
    let setting = |action| AppMessage::Settings {
        project: P,
        target: None,
        action,
    };
    let gated = SettingValue::new::<AllAccessible>(false);
    rt.dispatch(setting(SettingAction::SetValue(gated)))
        .unwrap();
    rt.dispatch(setting(SettingAction::AddMilestone {
        node: node.clone(),
        unlocked: false,
    }))
    .unwrap();
    let candidates =
        |rt: &Runtime| factory_candidates(&rt.solve_snapshot_inputs(P, F).unwrap()).unwrap();
    assert!(!rt.project_accessibility(P).unwrap().is_accessible(&node));
    assert!(
        !candidates(&rt)
            .iter()
            .any(|row| row.components().process.is_some())
    );
    rt.dispatch(setting(SettingAction::SetMilestoneUnlocked {
        node: node.clone(),
        unlocked: true,
    }))
    .unwrap();
    assert!(rt.project_accessibility(P).unwrap().is_accessible(&node));
    let modes = candidates(&rt);
    let mut hosts = modes
        .iter()
        .filter_map(|row| {
            Some((
                row.components().process?.id.as_str(),
                row.location().cloned(),
            ))
        })
        .collect::<Vec<_>>();
    hosts.sort_unstable();
    let orbit = Some(Location::custom(contract("orbit")));
    assert_eq!(
        hosts,
        [
            ("dispatch", orbit.clone()),
            ("dispatch-half", orbit),
            ("launch", Some(Location::custom(contract("ground")))),
        ]
    );

    // Same total demand. Neither the fast nor the slow dispatch can meet
    // 5/5 even in combination. A failed plan must leave the accepted one.
    let accepted = rt.auto_plan(P, F).unwrap();
    near(accepted.report.plan.as_ref().unwrap().objective, 22.);
    for target in [TargetId(3), TargetId(4)] {
        rt.dispatch(AppMessage::edit(
            P,
            F,
            ScopeAction::Target(TargetAction::SetAmount { target, amount: 5. }),
        ))
        .unwrap();
    }
    let revision = rt.state().revision();
    assert!(matches!(
        rt.solve(P, F).unwrap().status,
        SolveStatus::NotSolved {
            reason: FailureReason::Infeasible,
            ..
        }
    ));
    let error = Diagnostic::from(rt.auto_plan(P, F).unwrap_err());
    assert_eq!(error.reason, Some(FailureReason::Infeasible), "{error:?}");
    assert_eq!(rt.state().revision(), revision);
}
