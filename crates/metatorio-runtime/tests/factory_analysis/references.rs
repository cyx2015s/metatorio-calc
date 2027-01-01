use super::*;
use metatorio_core::Resource;
use metatorio_factorio_engine::SolveStatus;
use metatorio_factorio_engine::analysis::{AnalysisQuery, AnalysisResult};

#[test]
fn new_analysis_requests_require_named_bounds_without_changing_old_projects() {
    let positional = json!(["cost", 13, null, null]);
    let legacy = json!({"schema_version":2, "projects":[{"id":1, "factories":[{
        "id":2, "budgets":[positional]
    }]}]});
    let doc = ProjectImport::parse(&legacy.to_string())
        .unwrap()
        .into_document()
        .unwrap();
    let old = &doc.projects[0].factories().next().unwrap().budgets[0];
    assert_eq!((old.min, old.max), (Some(13.), None));
    let req = json!({
        "project":1, "scope":2, "candidates":false,
        "query":frontier(Indicator::Machines,vec![old.clone()])
    });
    AnalysisRequest::parse(&req.to_string()).unwrap();
    let mut misplaced = req.clone();
    misplaced["query"]["frontier"]["budgets"][0] = positional;
    let mut unknown = req.clone();
    unknown["query"]["frontier"]["ignore_budget"] = json!(true);
    let mut extra = req.clone();
    extra["budgets"] = json!([]);
    for invalid in [misplaced, unknown, extra] {
        assert!(AnalysisRequest::parse(&invalid.to_string()).is_err());
        assert!(serde_json::from_value::<AnalysisRequest>(invalid).is_err());
    }
    let duplicate = req
        .to_string()
        .replace(r#""min":13.0"#, r#""min":13,"min":15"#);
    assert_ne!(duplicate, req.to_string());
    assert!(AnalysisRequest::parse(&duplicate).is_err());
}

fn rejected<T>(result: Result<T, RuntimeError>, name: &str) {
    let Err(error) = result else {
        panic!("accepted missing prototype {name}")
    };
    assert!(error.to_string().contains(name), "{error}");
}

#[cfg(feature = "highs")]
#[test]
fn check_axes_and_caps_before_any_enumeration_or_commit() {
    let metric = Indicator::Machine(id("assembler-typo"));
    let invalid = Budget {
        metric: metric.clone(),
        ..cap(0.)
    };
    // A document may have been loaded with different game data.
    let mut rt = fixture_with_budgets(vec![invalid.clone()]);
    let before = rt.state().read_snapshot();
    let name = "assembler-typo";
    for scope in [FACTORY, UNIVERSE] {
        let inputs = rt.factory_snapshot(PROJECT, scope).unwrap();
        for candidates in [false, true] {
            for q in [
                frontier(metric.clone(), vec![]),
                frontier(Indicator::Machines, vec![invalid.clone()]),
                AnalysisQuery::RecipeLoss,
            ] {
                rejected(inputs.analyze(candidates, &q, |_, _| {}), name);
            }
        }
        // A replacement list must still be usable to recover a broken project.
        inputs
            .analyze(false, &frontier(Indicator::Machines, vec![]), |_, _| {})
            .unwrap();
    }
    rejected(rt.solve(PROJECT, FACTORY), name);
    rejected(rt.solve(PROJECT, UNIVERSE), name);
    rejected(rt.auto_plan(PROJECT, FACTORY), name);
    rejected(rt.auto_plan(PROJECT, UNIVERSE), name);
    assert_untouched(&rt, &before);
}

fn emissions(name: &str) -> Indicator {
    Indicator::Linear(Box::new(LinearIndicator {
        version: 1,
        id: "test:emissions".into(),
        label: "排放量".into(),
        unit: "/s".into(),
        assumptions: vec![],
        terms: vec![LinearTerm {
            dimensions: Default::default(),
            measure: Measure::NetOutput(DualVar::pollution(name.into())),
            factor: 1.,
            location: None,
        }],
    }))
}

#[test]
fn a_known_unused_quality_is_zero_but_a_typo_never_is() {
    let mut raw: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../example/extensions/line-exchange/dump.json"
    ))
    .unwrap();
    // Reduced data, like some real dumps, omits the full air pollutant table.
    raw["assembling-machine"]["press"]["energy_source"]["emissions_per_minute"] =
        json!({"mist":60});
    let mut doc: AppDocument = serde_json::from_str(include_str!(
        "../../../../example/extensions/line-exchange/factory.metatorio"
    ))
    .unwrap();
    doc.projects[0].context_id = Some("production".into());
    let mut rt = Runtime::from_document(doc).unwrap();
    rt.install_context("production".into(), PrototypeStore::load(&raw).unwrap())
        .unwrap();
    let s = snapshot(&rt);
    for (metric, name) in [
        (
            Indicator::Machine(IdWithQuality::new("press", "uncomon")),
            "uncomon",
        ),
        (Indicator::Pollution("msit".into()), "msit"),
        (emissions("msit"), "msit"),
        (
            Indicator::Supply(Resource {
                dimensions: Default::default(),
                flow: item("iron-roe"),
                location: None,
            }),
            "iron-roe",
        ),
    ] {
        let invalid = Budget {
            metric: metric.clone(),
            ..cap(0.)
        };
        rejected(s.analyze(false, &frontier(metric, vec![]), |_, _| {}), name);
        rejected(
            s.analyze(
                false,
                &frontier(Indicator::Machines, vec![invalid.clone()]),
                |_, _| {},
            ),
            name,
        );
        rejected(
            rt.dispatch(AppMessage::edit(
                PROJECT,
                FACTORY,
                ScopeAction::SetBudgets(metatorio_factorio_project::BudgetEdit {
                    expected: None,
                    budgets: vec![invalid],
                }),
            )),
            name,
        );
    }
    let inactive = Budget {
        metric: Indicator::Machine(IdWithQuality::new("press", "uncommon")),
        ..cap(0.)
    };
    for metric in [
        Indicator::Pollution("mist".into()),
        emissions("mist"),
        Indicator::Machine(id("press")),
    ] {
        let report = s
            .analyze(
                false,
                &frontier(metric.clone(), vec![inactive.clone()]),
                |_, _| {},
            )
            .unwrap();
        let AnalysisResult::Frontier(f) = report.result else {
            panic!()
        };
        assert_eq!(f.points.len(), 1);
        close(f.points[0].x, 10.);
        close(f.points[0].cost, 70.);
        save(&mut rt, vec![Budget { metric, ..cap(9.) }]);
        assert!(!matches!(
            rt.solve(PROJECT, FACTORY).unwrap().status,
            SolveStatus::Solved { .. }
        ));
    }
}
