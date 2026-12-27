//! A legacy expression used the last coefficient at the first position.
//! Only import may repair such a document. Solvers reject ambiguous snapshots.
#[cfg(feature = "highs")]
use metatorio_core::{DualVar, LocatedDualVar, Location};
#[cfg(feature = "highs")]
use metatorio_data::store::PrototypeStore;
#[cfg(feature = "highs")]
use metatorio_runtime::document::{LocatedTargetExpression, LocatedTargetTerm};
use metatorio_runtime::*;
use serde_json::json;

const P: ProjectId = ProjectId(1);
#[cfg(feature = "highs")]
const F: FactoryId = FactoryId(2);
#[cfg(feature = "highs")]
const U: UniverseId = UniverseId(3);

fn old(copies: usize) -> AppDocument {
    let table = |id, located| {
        let flow = |value: &str| {
            if located {
                json!({"location":{"kind":"space"},"flow":value})
            } else {
                json!(value)
            }
        };
        let mut terms = vec![
            json!({"id": 8,"flow":flow("Electricity"),"coefficient":1.}),
            json!({"id": 9,"flow":flow("Heat"),"coefficient":0.}),
        ];
        for i in 1..copies {
            terms.push(json!({"id":9+i,"flow":flow("Electricity"),"coefficient":i+1}));
        }
        json!({"id":id,"name":if located {"remote"} else {"local"},"strict_source":true,
            "target_expressions":[{"id":5,"constant":6.,"terms":terms}],
            "external_inputs":[{"id":6,"flow":flow("Electricity"),"penalty":2.}]})
    };
    serde_json::from_value(
        json!({"projects":[{"id":P,"context_id":"main","name":"archive",
            "factories":[table(2,false)], "universes":[table(3,true)]
        }]}),
    )
    .unwrap()
}

#[test]
fn old_terms_keep_the_first_id_and_effective_coefficient_exactly_once() {
    let rt = Runtime::from_document(old(3)).unwrap();
    let notices = rt.state().import_notices(P);
    for scope in ["local", "remote"] {
        assert!(
            notices.iter().any(|d| d.code == "merged-expression-flow"
                && d.message.contains(scope)
                && d.message.contains("系数 3")),
            "{notices:?}"
        );
    }
    let saved = rt.state().read_snapshot().export_document();
    let project = &saved.projects[0];
    let f = &project.factories[0].target_expressions[0];
    let u = &project.universes[0].target_expressions[0];
    for rows in [
        f.terms
            .iter()
            .map(|t| (t.id.0, t.coefficient))
            .collect::<Vec<_>>(),
        u.terms.iter().map(|t| (t.id.0, t.coefficient)).collect(),
    ] {
        assert_eq!(rows, [(8, 3.), (9, 0.)]);
    }
    let mut clean = Runtime::from_document(saved.clone()).unwrap();
    assert!(clean.state().import_notices(P).is_empty());
    assert_eq!(clean.state().read_snapshot().export_document(), saved);
    clean.import_projects(old(3)).unwrap();
    let second = clean.state().project_rows().nth(1).unwrap().id();
    assert_ne!(second, P);
    assert!(!clean.state().import_notices(second).is_empty());
    clean.undo().unwrap();
    assert_eq!(clean.state().read_snapshot().export_document(), saved);
    clean.redo().unwrap();
    assert!(!clean.state().import_notices(second).is_empty());
}

#[test]
fn migration_reports_are_bounded_and_never_skip_later_rows() {
    let mut raw = old(150);
    // Last coefficient can be zero, including when the first one was nonzero.
    raw.projects[0].factories[0].target_expressions[0]
        .terms
        .last_mut()
        .unwrap()
        .coefficient = 0.;
    let rt = Runtime::from_document(raw).unwrap();
    let notices = rt.state().import_notices(P);
    assert!(notices.len() <= 33);
    assert!(notices.last().unwrap().message.contains("298"));
    let doc = rt.state().read_snapshot().export_document();
    let p = &doc.projects[0];
    let left = &p.factories[0].target_expressions[0];
    let right = &p.universes[0].target_expressions[0];
    assert_eq!(left.terms.len(), 2);
    assert_eq!(left.terms[0].coefficient, 0.);
    assert_eq!(right.terms.len(), 2);
    assert_eq!(right.terms[0].coefficient, 150.);
}

#[cfg(feature = "highs")]
#[test]
fn both_tables_replay_old_cost_and_reject_duplicate_detached_inputs() {
    let mut rt = Runtime::from_document(old(3)).unwrap();
    rt.install_context("main".into(), PrototypeStore::load(&json!({})).unwrap());
    let SolveStatus::Solved { cost, .. } = rt.solve_factory(P, F).unwrap().status else {
        panic!()
    };
    assert_eq!(cost, 4.);
    let UniverseSolveStatus::Solved { cost, .. } = rt.solve_universe(P, U).unwrap().status else {
        panic!()
    };
    assert_eq!(cost, 4.);
    let mut f = rt.solve_snapshot_inputs(P, F).unwrap();
    let mut u = rt.universe_snapshot_inputs(P, U).unwrap();
    f.factory_doc.target_expressions[0].terms.push(TargetTerm {
        id: TargetTermId(30),
        flow: DualVar::Electricity,
        coefficient: 1.,
    });
    let row: &mut LocatedTargetExpression = &mut u.universe_doc.target_expressions[0];
    row.terms.push(LocatedTargetTerm {
        id: TargetTermId(30),
        flow: LocatedDualVar::new(Location::Space, DualVar::Electricity),
        coefficient: 1.,
    });
    let access = f.resolve_accessibility();
    for error in [
        solve_snapshot(&f).unwrap_err().to_string(),
        solve::plan_auto_plan(&f, &access).unwrap_err().to_string(),
        u.solve_with(&access).unwrap_err(),
    ] {
        assert!(error.contains("重复"), "{error}");
    }
}
