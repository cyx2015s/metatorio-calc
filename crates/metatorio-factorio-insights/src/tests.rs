use super::*;
use ecs_app::{App, order::Node};
use metatorio_core::{IdWithQuality, LocalActivity, Location, SolarMechanic};
use metatorio_factorio_engine::analysis::{
    AnalysisReport, AnalysisResult, FrontierReport, InspectionFact, PlanInspection, PlanPoint,
};
use metatorio_factorio_model::plan::{PlanColumn, PlanUsage};
use metatorio_factorio_model::{FactoryId, MechanicId};
use metatorio_runtime::analysis::inspection::{Findings, Inspector, Inspectors, PointViewV1};

const SCOPE: FactoryId = FactoryId(2);

fn report() -> AnalysisReport {
    let solar = |id, amount, quality: &str| PlanUsage {
        reception: None,
        id: MechanicId(id),
        column: PlanColumn {
            location: Some(Location::space()),
            activity: LocalActivity::solar(SolarMechanic {
                solar_panel: IdWithQuality::new("solar-panel", quality),
                ..Default::default()
            }),
        },
        amount,
    };
    let point = PlanPoint {
        x: 1.,
        y: 2.,
        cost: 3.,
        exchange: None,
        mechanics: vec![
            solar(3, 0.25, "rare"),
            solar(4, 1.25, "normal"),
            solar(5, 0., "epic"),
            PlanUsage {
                reception: None,
                id: MechanicId(6),
                amount: 100.,
                column: PlanColumn {
                    location: Some(Location::space()),
                    activity: LocalActivity::fluid_fuel(Default::default()),
                },
            },
            // Moving a machine as cargo adds no installed equipment.
            PlanUsage {
                reception: None,
                id: MechanicId(7),
                amount: 100.,
                column: PlanColumn::placed(
                    LocalActivity::process(metatorio_core::ProcessMechanic {
                        process: metatorio_core::process::orbital_export(),
                        peer: Some(Location::space()),
                        item: Some(IdWithQuality::new("solar-panel", "rare")),
                        ..Default::default()
                    }),
                    Some(Location::planet("nauvis")),
                ),
            },
        ],
        supplies: vec![],
        limits: vec![],
        binding: vec![],
        inspections: vec![],
    };
    AnalysisReport {
        revision: 17,
        planning_notices: Vec::new(),
        solver: Default::default(),
        strict_source: true,
        strict_sink: false,
        variables: 7,
        constraints: 4,
        result: AnalysisResult::Frontier(FrontierReport {
            points: vec![point],
            solves: 2,
            pending: 0,
            tolerance: 1e-6,
            budget: 8,
        }),
    }
}

fn observations(report: &AnalysisReport) -> &[PlanInspection] {
    let AnalysisResult::Frontier(frontier) = &report.result else {
        unreachable!()
    };
    &frontier.points[0].inspections
}

#[test]
fn rounding_keeps_tiny_loads_and_reports_sensitivity_at_zero_and_integers() {
    let mut input = report();
    let AnalysisResult::Frontier(frontier) = &mut input.result else {
        unreachable!()
    };
    let rows = &mut frontier.points[0].mechanics;
    rows[0].amount = 1e-14;
    rows[1].amount = 1_f64.next_up();
    rows[2].amount = 3.;
    App::new()
        .add(equipment)
        .try_finish(Inspectors::assemble)
        .unwrap()
        .inspect(SCOPE, false, &mut input)
        .unwrap();
    let equipment = &observations(&input)[0];
    assert!(equipment.facts[0].value > 4.);
    assert_eq!(equipment.facts[1].value, 6.);
    assert!(equipment.notes[1].contains("2 条"));
}

#[test]
fn equipment_rounding_is_optional_and_keeps_transport_separate() {
    let mut input = report();
    let original = serde_json::to_value(&input).unwrap();
    let inspectors = App::new()
        .add(equipment)
        .try_finish(Inspectors::assemble)
        .unwrap();
    inspectors.inspect(SCOPE, false, &mut input).unwrap();
    let obs = observations(&input);
    assert_eq!(obs.len(), 1);
    assert_eq!(obs[0].id, "factory:equipment");
    assert_eq!(
        obs[0].facts.iter().map(|m| m.value).collect::<Vec<_>>(),
        [1.5, 3., 1.5]
    );
    App::new()
        .try_finish(Inspectors::assemble)
        .unwrap()
        .inspect(SCOPE, false, &mut input)
        .unwrap();
    assert_eq!(serde_json::to_value(input).unwrap(), original);
}

struct Broken;
impl Inspector for Broken {
    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        assert_eq!((point.scope, point.revision, point.cost), (SCOPE, 17, 3.));
        Ok(Some(Findings {
            title: "unusable".into(),
            facts: vec![InspectionFact {
                label: "load".into(),
                value: f64::INFINITY,
                unit: "W".into(),
            }],
            notes: vec![],
        }))
    }
}

#[test]
fn invalid_numbers_are_visible_failures_and_cancellation_discards_work() {
    let inspectors = App::new()
        .add(equipment)
        .add(|a: &mut App| {
            a.provide::<dyn Inspector>(
                Node::<Box<dyn Inspector>>::new("bad", Box::new(Broken))
                    .before("factory:equipment"),
            );
        })
        .try_finish(Inspectors::assemble)
        .unwrap();
    let mut input = report();
    let token = metatorio_tasks::CancellationToken::default();
    token.cancel();
    assert!(
        token
            .scope(|| inspectors.inspect(SCOPE, false, &mut input))
            .is_err()
    );
    assert!(observations(&input).is_empty());
    inspectors.inspect(SCOPE, false, &mut input).unwrap();
    let result = observations(&input);
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].title, "bad 分析失败");
    assert!(result[0].facts.is_empty());
    assert!(result[0].notes[0].contains("数值"));
    assert_eq!(result[1].id, "factory:equipment");
}

#[test]
fn installed_equipment_provider_owns_its_setting_and_splits_only_the_observation() {
    use metatorio_factorio_project::{AppDocument, RuntimeState};
    let inspectors = App::new()
        .add(equipment)
        .try_finish(Inspectors::assemble)
        .unwrap();
    let [control] = inspectors.settings().controls() else {
        panic!("missing control")
    };
    assert_eq!(control.field, "equipment.details@1");
    assert_eq!(control.default_json, "false");
    let source: AppDocument = serde_json::from_value(serde_json::json!({
        "schema_version":{"game":"factorio","requires":["extension-records"]},"projects":[{"id":1, "inspection_settings":{(control.field.clone()):"true"}}]
    })).unwrap();
    let mut r = RuntimeState::new(source).unwrap();
    r.attach_inspectors(inspectors.settings()).unwrap();
    let selected = r
        .read_snapshot()
        .resolved_settings(metatorio_factorio_model::ProjectId(1), None)
        .unwrap()
        .extensions;
    let mut input = report();
    inspectors.inspect(SCOPE, true, &mut input).unwrap();
    let totals = &observations(&input)[0].facts;
    assert_eq!(totals.len(), 3);
    let summary = serde_json::to_value(totals).unwrap();
    inspectors
        .inspect_with_settings(SCOPE, true, &mut input, &selected)
        .unwrap();
    let details = &observations(&input)[0].facts;
    assert_eq!(serde_json::to_value(&details[..3]).unwrap(), summary);
    assert_eq!(details.len(), 5);
    assert!(details[3].label.contains("normal"));
    assert_eq!(details[3].value, 1.25);
    assert!(details[4].label.contains("rare"));
    assert_eq!(details[4].value, 0.25);
}
