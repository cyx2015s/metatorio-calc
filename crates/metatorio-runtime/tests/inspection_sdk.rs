//! An independent host needs only the runtime inspection API and ecs-app.
//! These reports do not require a solver, game installation or catalog.
use ecs_app::{App, order::Node};
use metatorio_factorio_engine::analysis::{
    AnalysisReport, AnalysisResult, FrontierReport, PlanPoint,
};
use metatorio_factorio_model::FactoryId;
use metatorio_runtime::analysis::inspection::{
    Findings, Inspector, Inspectors, NamedInspector, PointViewV1,
};
use metatorio_tasks::CancellationToken;

const SCOPE: FactoryId = FactoryId(11);

fn report() -> AnalysisReport {
    let point = |cost| PlanPoint {
        x: cost,
        y: 3. - cost,
        cost,
        exchange: None,
        mechanics: vec![],
        supplies: vec![],
        limits: vec![],
        binding: vec![],
        inspections: vec![],
    };
    AnalysisReport {
        revision: 17,
        planning_notices: vec![],
        solver: Default::default(),
        strict_source: true,
        strict_sink: false,
        variables: 2,
        constraints: 1,
        result: AnalysisResult::Frontier(FrontierReport {
            points: vec![point(1.), point(2.)],
            solves: 2,
            pending: 0,
            tolerance: 1e-6,
            budget: 8,
        }),
    }
}

struct Probe {
    cancel_at: Option<f64>,
}

impl Inspector for Probe {
    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        assert_eq!(
            (point.scope, point.revision, point.candidates),
            (SCOPE, 17, true)
        );
        assert!(point.catalog.is_none());
        if self.cancel_at == Some(point.cost) {
            // Cancellation can arrive during the final provider of the final point.
            metatorio_tasks::current_token().unwrap().cancel();
        }
        Ok(Some(Findings {
            title: format!("cost {}", point.cost),
            facts: vec![],
            notes: vec![],
        }))
    }
}

fn install(id: &str, cancel_at: Option<f64>) -> Result<Inspectors, String> {
    let mut app = App::new();
    app.provide::<NamedInspector>(NamedInspector {
        id: id.into(),
        inspector: Box::new(Probe { cancel_at }),
    });
    app.provide::<dyn Inspector>(Node::new("demo", Box::new(Probe { cancel_at: None })));
    app.try_finish(Inspectors::assemble)
}

#[test]
fn ordered_and_dynamic_inspectors_share_one_namespace_without_bundled_plugins() {
    assert!(install("demo", None).err().unwrap().contains("demo"));
    let mut input = report();
    install("dynamic", None)
        .unwrap()
        .inspect(SCOPE, true, &mut input)
        .unwrap();
    let AnalysisResult::Frontier(frontier) = input.result else {
        unreachable!()
    };
    for p in frontier.points {
        let ids: Vec<_> = p.inspections.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["demo", "dynamic"]);
        assert_eq!(p.inspections[1].title, format!("cost {}", p.cost));
    }
}

#[test]
fn cancelled_inspection_preserves_all_previously_published_observations() {
    let mut input = report();
    install("old", None)
        .unwrap()
        .inspect(SCOPE, true, &mut input)
        .unwrap();
    let original = serde_json::to_value(&input).unwrap();
    for cost in [1., 2.] {
        let inspectors = install("new", Some(cost)).unwrap();
        let token = CancellationToken::default();
        let result = token.scope(|| inspectors.inspect(SCOPE, true, &mut input));
        assert!(result.is_err() && token.is_cancelled());
        assert_eq!(serde_json::to_value(&input).unwrap(), original);
    }
}
