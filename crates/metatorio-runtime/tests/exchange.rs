//! Hand-solvable stress-constrained operation sharing a real factory's
//! material, electricity, price and budget rows. No script engine required.
use metatorio_core::Resource;
use metatorio_core::{DualVar, IdWithQuality};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_model::budget::{Budget, Indicator, LinearIndicator, LinearTerm, Measure};
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FactoryId, FlowTarget, MechanicId, ProductionEntry, ProjectId,
    TargetExpression, TargetExpressionId, TargetId, TargetTerm, TargetTermId,
};
use metatorio_factorio_project::{AppDocument, FactoryDocument, ProjectDocument, ProjectSettings};
use metatorio_production::{ActivityTable, Program, Row};
use metatorio_runtime::{
    analysis::exchange::{
        self,
        Direction::{FromFactory, ToFactory},
        Port, Report,
    },
    *,
};
use metatorio_solver::LpSolver;
use serde_json::json;

const P: ProjectId = ProjectId(1);
const F: FactoryId = FactoryId(2);

fn item(id: &str) -> DualVar {
    DualVar::item(id.into())
}

fn open(input: FactoryDocument) -> Runtime {
    let store = PrototypeStore::load(&json!({
        "quality":{"normal":{"level":0,"order":"a","next":"rare"},"rare":{"level":1,"order":"b"}},
        "item":{"ore":{},"ingot":{},"part":{}},
        "recipe":{"finish":{
            "energy_required":1,
            "ingredients":[{"type":"item","name":"ingot","amount":1}],
            "results":[{"type":"item","name":"part","amount":1}]
        }},
        "assembling-machine":{"press":{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "energy_source":{"type":"void"},"collision_box":[[-0.5,-0.5],[0.5,0.5]]
        }}
    }))
    .unwrap();
    let mut rt = Runtime::from_document(AppDocument {
        projects: vec![ProjectDocument {
            scopes: vec![input],
            id: P,
            context_id: Some("fixture".into()),
            settings: ProjectSettings {
                all_accessible: true,
                solver: LpSolver::default(),
                ..Default::default()
            },
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    rt.install_context("fixture".into(), store).unwrap();
    rt
}

fn factory() -> FactoryDocument {
    FactoryDocument {
        id: F,
        strict_source: true,
        strict_sink: true,
        targets: vec![FlowTarget {
            id: TargetId(3),
            flow: item("part").into(),
            amount: 4.,
        }],
        external_inputs: vec![
            ExternalInput {
                id: ExternalInputId(4),
                flow: item("ore").into(),
                penalty: 2.,
            },
            ExternalInput {
                id: ExternalInputId(5),
                flow: DualVar::electricity().into(),
                penalty: 1e-6,
            },
        ],
        mechanics: vec![ProductionEntry {
            id: MechanicId(6),
            enabled: true,
            mechanic: metatorio_core::LocalActivity::recipe(metatorio_core::RecipeMechanic {
                recipe: "finish".into(),
                machine: "press".into(),
                ..Default::default()
            })
            .into(),
        }]
        .into(),
        ..Default::default()
    }
}

fn capture(input: &FactoryDocument) -> FactorySnapshot {
    open(input.clone()).factory_snapshot(P, F).unwrap()
}

fn program() -> Program<String, String> {
    let mut b = ActivityTable::new();
    for name in ["feed", "grid", "out"] {
        b.row(name.to_owned(), Row::Equal(0.)).unwrap();
    }
    b.row("stress".into(), Row::AtMost(5.)).unwrap();
    b.row("minimum".into(), Row::AtLeast(1.)).unwrap();
    // Every unit makes one ingot. Including purchased ore and power the
    // fast route costs 4 per unit, the other costs 8.25.
    for (id, cost, ore, power, stress, minimum) in [
        ("fast", 1., 1., 1_000_000., 2., 0.),
        ("slow", 4., 2., 250_000., 0.5, 1.),
    ] {
        b.activity(
            id.to_owned(),
            cost,
            [
                ("feed".into(), -ore),
                ("grid".into(), -power),
                ("out".into(), 1.),
                ("stress".into(), stress),
                ("minimum".into(), minimum),
            ],
        )
        .unwrap();
    }
    b.finish().unwrap()
}

fn ports() -> Vec<Port> {
    vec![
        Port {
            row: "feed".into(),
            location: None,
            dimensions: Default::default(),
            flow: item("ore"),
            direction: FromFactory,
        },
        Port {
            row: "grid".into(),
            location: None,
            dimensions: Default::default(),
            flow: DualVar::electricity(),
            direction: FromFactory,
        },
        Port {
            row: "out".into(),
            location: None,
            dimensions: Default::default(),
            flow: item("ingot"),
            direction: ToFactory,
        },
    ]
}

fn run(snapshot: &FactorySnapshot) -> Report {
    exchange::solve(snapshot, &program(), &ports()).unwrap()
}
fn close(got: f64, want: f64) {
    assert!(
        (got - want).abs() < 1e-6 * want.abs().max(1.),
        "{got} != {want}"
    );
}
fn cap(metric: Indicator, max: f64) -> Budget {
    Budget {
        metric,
        min: None,
        max: Some(max),
        penalty: None,
    }
}

#[test]
fn computes_a_single_optimum_without_changing_the_original_factory() {
    let rt = open(factory());
    assert!(matches!(
        rt.solve(P, F).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
    let before = rt.state().checkpoint();
    let s = rt.factory_snapshot(P, F).unwrap();
    let report = run(&s);
    assert_eq!(report.revision, s.revision);
    // x+y=4, 2x+0.5y<=5, y>=1, so (x,y)=(2,2). Native press costs 4.
    close(report.cost, 28.5);
    assert_eq!(report.mechanics.len(), 1);
    assert_eq!(report.mechanics[0].id, MechanicId(6));
    close(report.mechanics[0].amount, 4.);
    close(report.mechanics[0].unit_cost, 1.);
    assert_eq!(report.activities.len(), 2);
    for (id, unit_cost) in [("fast", 1.), ("slow", 4.)] {
        let activity = report.activities.iter().find(|a| a.id == id).unwrap();
        close(activity.amount, 2.);
        close(activity.unit_cost, unit_cost);
    }
    let expected = [
        ("feed", item("ore"), FromFactory, 6.),
        ("grid", DualVar::electricity(), FromFactory, 2_500_000.),
        ("out", item("ingot"), ToFactory, 4.),
    ];
    assert_eq!(report.ports.len(), expected.len());
    for (row, flow, direction, amount) in expected {
        let transfer = report.ports.iter().find(|t| t.port.row == row).unwrap();
        assert_eq!(transfer.port.flow, flow);
        assert_eq!(transfer.port.direction, direction);
        close(transfer.amount, amount);
    }
    close(report.supplies.iter().map(|s| s.cost).sum(), 14.5);
    assert_eq!(report.rows.len(), 5);
    let row = |name: &str| report.rows.iter().find(|r| r.id == name).unwrap();
    close(row("stress").total, 5.);
    close(row("minimum").residual, 1.);
    close(report.max_violation, 0.);
    assert_eq!(before, rt.state().checkpoint());
    assert!(matches!(
        rt.solve(P, F).unwrap().status,
        SolveStatus::NotSolved { .. }
    ));
}

#[test]
fn separate_purchase_competes_with_both_operations_and_pays_native_prices() {
    let mut table = factory();
    table.external_inputs.push(ExternalInput {
        id: ExternalInputId(7),
        flow: item("ingot").into(),
        penalty: 7.5,
    });
    let report = run(&capture(&table));
    // Cheapest fast route consumes the remaining stress after one slow
    // operation. Purchasing the last 0.75 is cheaper than a second slow one.
    close(report.activities[0].amount, 2.25);
    close(report.activities[1].amount, 1.);
    close(report.ports[2].amount, 3.25);
    let purchased = report
        .supplies
        .iter()
        .find(|s| s.resource.flow == item("ingot"))
        .unwrap();
    close(purchased.amount, 0.75);
    close(purchased.cost, 5.625);
    close(report.cost, 26.875);
}

#[test]
fn boundary_contributes_to_power_net_flows_and_real_supply_but_is_not_a_machine() {
    let mut table = factory();
    let terms = [
        (Measure::NetInput(item("ore")), 1.),
        (Measure::NetOutput(item("ingot")), 2.),
        (Measure::NetInput(DualVar::electricity()), 4.),
    ]
    .into_iter()
    .map(|(measure, factor)| LinearTerm {
        dimensions: Default::default(),
        location: None,
        measure,
        factor,
    })
    .collect();
    let weighted = Indicator::Linear(Box::new(LinearIndicator {
        version: 1,
        id: "demo:port".into(),
        label: "边界流".into(),
        unit: "份".into(),
        assumptions: vec![],
        terms,
    }));
    for metric in [cap(Indicator::Power, 1.75), cap(weighted, 22.)] {
        table.budgets = vec![
            metric,
            cap(Indicator::Machines, 4.),
            cap(Indicator::ExternalCost, 16.),
            cap(
                Indicator::Supply(Resource {
                    dimensions: Default::default(),
                    location: None,
                    flow: item("ore"),
                }),
                7.,
            ),
        ];
        let report = run(&capture(&table));
        // Electrical demand in MW = 1 + 0.75x, ore = 8 - x.
        // The linear observable is (8-x)+8+4(1+0.75x) = 20+2x.
        close(report.activities[0].amount, 1.);
        close(report.activities[1].amount, 3.);
        close(report.cost, 32.75);
        close(report.limits[0].value, table.budgets[0].max.unwrap());
        close(report.limits[1].value, 4.);
        close(report.limits[2].value, 15.75);
        close(report.limits[3].value, 7.);
    }
}

#[test]
fn cost_cap_includes_activity_costs_and_soft_budget_excess() {
    let mut table = factory();
    let mut soft = cap(Indicator::Power, 1.75);
    soft.penalty = Some(4.);
    table.budgets = vec![cap(Indicator::Cost, 31.5), soft];
    let report = run(&capture(&table));
    close(report.cost, 31.5);
    close(report.limits[0].value, 31.5);
    close(report.limits[1].charge, 3.);
    table.budgets[0].max = Some(31.);
    assert!(exchange::solve(&capture(&table), &program(), &ports()).is_err());
}

#[test]
fn direct_and_expression_targets_use_exact_item_qualities() {
    let mut table = factory();
    table.mechanics[0].enabled = false;
    table.targets[0].flow = item("ingot").into();
    let report = run(&capture(&table));
    assert!(report.mechanics.is_empty());
    close(report.cost, 24.5);
    let rare = DualVar::item(IdWithQuality::new("ingot", "rare"));
    table.targets[0].flow = rare.clone().into();
    assert!(exchange::solve(&capture(&table), &program(), &ports()).is_err());
    table.targets.clear();
    table.target_expressions = vec![TargetExpression {
        id: TargetExpressionId(7),
        constant: 8.,
        terms: vec![TargetTerm {
            id: TargetTermId(8),
            flow: rare.clone().into(),
            coefficient: 2.,
        }],
    }];
    let mut p = ports();
    p[2].flow = rare;
    let report = exchange::solve(&capture(&table), &program(), &p).unwrap();
    close(report.ports[2].amount, 4.);
    close(report.cost, 24.5);
}

#[test]
fn generated_watts_can_supply_the_factory_and_do_not_count_as_demand() {
    let mut b = ActivityTable::new();
    b.row("feed".to_owned(), Row::Equal(0.)).unwrap();
    b.row("grid".to_owned(), Row::Equal(0.)).unwrap();
    b.activity(
        "generate".to_owned(),
        3.,
        [("feed".into(), -2.), ("grid".into(), 200_000.)],
    )
    .unwrap();
    let mut table = factory();
    table.mechanics.clear();
    table
        .external_inputs
        .retain(|e| e.flow.flow != DualVar::electricity());
    table.targets[0].flow = DualVar::electricity().into();
    table.targets[0].amount = 300_000.;
    table.budgets = vec![cap(Indicator::Power, 0.)];
    let mut p = ports();
    p.pop();
    p[1].direction = ToFactory;
    let report = exchange::solve(&capture(&table), &b.finish().unwrap(), &p).unwrap();
    close(report.ports[1].amount, 300_000.);
    close(report.limits[0].value, 0.);
    close(report.cost, 10.5); // 1.5 * 3 + 3 * 2
}

#[test]
fn private_equalities_and_strict_sink_can_block_an_otherwise_free_disposal() {
    let mut b = ActivityTable::new();
    b.row("part".to_owned(), Row::Equal(0.)).unwrap();
    b.row("waste".to_owned(), Row::Equal(0.)).unwrap();
    b.activity(
        "produce".to_owned(),
        1.,
        [("part".into(), 1.), ("waste".into(), 1.)],
    )
    .unwrap();
    let model = b.finish().unwrap();
    let mut table = factory();
    table.mechanics.clear();
    let mut p = vec![Port {
        row: "part".into(),
        location: None,
        dimensions: Default::default(),
        flow: item("part"),
        direction: ToFactory,
    }];
    assert!(exchange::solve(&capture(&table), &model, &p).is_err());
    p.push(Port {
        row: "waste".into(),
        location: None,
        dimensions: Default::default(),
        flow: item("ingot"),
        direction: ToFactory,
    });
    assert!(exchange::solve(&capture(&table), &model, &p).is_err());
    table.strict_sink = false;
    close(
        exchange::solve(&capture(&table), &model, &p).unwrap().cost,
        4.,
    );
}

#[test]
fn a_port_is_not_an_unlimited_source_even_for_a_tiny_input() {
    let mut table = factory();
    table.external_inputs.clear();
    table.mechanics.clear();
    let mut p = ports();
    p.remove(1);
    p[1].flow = item("part");
    for ore in [1., 1e-12] {
        let mut b = ActivityTable::new();
        b.row("feed".to_owned(), Row::Equal(0.)).unwrap();
        b.row("out".to_owned(), Row::Equal(0.)).unwrap();
        b.activity(
            "make".to_owned(),
            1.,
            [("feed".into(), -ore), ("out".into(), 1.)],
        )
        .unwrap();
        let model = b.finish().unwrap();
        let result = exchange::solve(&capture(&table), &model, &p);
        assert!(result.is_err(), "free ore at {ore}: {result:?}");
    }
}

#[test]
fn exchange_ports_require_named_fields_and_explicit_item_quality() {
    let ore = json!({"Item":{"id":"iron-ore","quality":"rare"}});
    let input = json!({"row":"ore","flow":ore,"direction":"from-factory"});
    let output = json!({"row":"grid","flow":"Electricity","direction":"to-factory"});
    for (wire, flow, direction) in [
        (
            &input,
            DualVar::item(IdWithQuality::new("iron-ore", "rare")),
            FromFactory,
        ),
        (&output, DualVar::electricity(), ToFactory),
    ] {
        let port: Port = serde_json::from_str(&wire.to_string()).unwrap();
        assert_eq!(port.flow, flow);
        assert_eq!(port.direction, direction);
        assert_eq!(&serde_json::to_value(&port).unwrap(), wire);
        assert_eq!(serde_json::from_value::<Port>(wire.clone()).unwrap(), port);
    }
    let reject = |wire: serde_json::Value| {
        assert!(
            serde_json::from_str::<Port>(&wire.to_string()).is_err(),
            "{wire}"
        );
        assert!(
            serde_json::from_value::<Port>(wire.clone()).is_err(),
            "{wire}"
        );
    };
    reject(json!(["ore",{"Item":["iron-ore","normal"]},"from-factory"]));
    reject(json!(["ore", ore, "from-factory"]));
    reject(json!({"row":"ore","flow":ore,"direction":{"from-factory":null}}));
    reject(json!({"row":"grid","flow":"Electricity","direction":"to-factory","ignored":true}));
    for flow in [
        json!({"Item":["iron-ore","normal"]}),
        json!({"Item":{"id":"iron-ore"}}),
        json!({"Item":{"id":"iron-ore","quality":" "}}),
        json!({"Item":{"id":"","quality":"normal"}}),
        json!({"Item":{"id":"iron-ore","quality":"normal","extra":false}}),
        json!({"Item":ore["Item"],"other":null}),
        json!({"Electricity":null}),
        json!("electricity"),
        json!("Heat"),
        json!({"Fluid":{"name":"water","temperature":[15,15]}}),
    ] {
        reject(json!({"row":"ore","flow":flow,"direction":"from-factory"}));
    }
    // Raw text must reject duplicates before conversion to a JSON value.
    for wire in [
        r#"{"row":"ore","flow":{"Item":{"id":"iron-ore","quality":"normal","quality":"rare"}},"direction":"from-factory"}"#,
        r#"{"row":"ore","flow":{"Item":{"id":"iron-ore","quality":"normal"},"Item":{"id":"iron-ore","quality":"rare"}},"direction":"from-factory"}"#,
        r#"{"row":"grid","flow":"Electricity","direction":"from-factory","direction":"to-factory"}"#,
    ] {
        assert!(serde_json::from_str::<Port>(wire).is_err(), "{wire}");
    }
    // Existing project data still uses the ordinary DualVar decoder.
    assert_eq!(
        serde_json::from_str::<DualVar>(r#"{"Item":["iron-ore","normal"]}"#).unwrap(),
        item("iron-ore")
    );
    assert_eq!(
        serde_json::from_str::<DualVar>(r#"{"Electricity":null}"#).unwrap(),
        DualVar::electricity()
    );
}

#[test]
fn stale_machine_caps_cannot_disappear_in_joint_optimization() {
    let mut table = factory();
    table.budgets = vec![Budget {
        metric: Indicator::Machine(IdWithQuality::new("press", "uncomon")),
        min: None,
        max: Some(0.),
        penalty: None,
    }];
    let err = exchange::solve(&capture(&table), &program(), &ports()).unwrap_err();
    assert!(err.to_string().contains("uncomon"), "{err}");
}

#[test]
fn bindings_are_typed_and_require_one_unambiguous_direction() {
    let mut table = factory();
    let model = program();
    let fail = |ports: &[Port]| assert!(exchange::solve(&capture(&table), &model, ports).is_err());
    fail(&[]);
    let mut p = ports();
    assert_eq!(p[0].expected_unit().unwrap(), "item/s");
    assert_eq!(p[1].expected_unit().unwrap(), "W");
    let mut value = serde_json::to_value(&p[0]).unwrap();
    assert_eq!(value["direction"], "from-factory");
    value["flow"]["Item"]["ignored"] = json!(true);
    assert!(serde_json::from_value::<Port>(value).is_err());
    p[0].flow = DualVar::heat();
    fail(&p);
    p[0].flow = item("absent");
    fail(&p);
    p[0].flow = DualVar::item(IdWithQuality::new("ore", "mythical"));
    fail(&p);
    p[0].flow = item("ore");
    p[0].row = "stress".into();
    fail(&p);
    p[0].row = "grid".into();
    fail(&p);
    p[0].row = "feed".into();
    p[0].flow = DualVar::electricity();
    fail(&p);
    p[0].flow = item("ore");
    p[0].direction = ToFactory;
    fail(&p);
    table.strict_source = false;
    assert!(exchange::solve(&capture(&table), &model, &ports()).is_err());
}
