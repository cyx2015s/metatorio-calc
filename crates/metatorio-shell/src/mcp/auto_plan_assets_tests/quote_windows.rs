//! Pagination uses the same live guards for MCP and desktop clients.
use super::*;
use crate::app;
use metatorio_runtime::{
    AppDocument, RuntimeState,
    analysis::{AnalysisRequest, AnalysisResult},
};

fn catalog() -> PrototypeStore {
    let modules = (0..7)
        .map(|i| {
            (
                format!("speed{i}"),
                json!({
                    "category":"speed","stack_size":50,"tier":i+1,"effect":{"speed":1}
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    PrototypeStore::load(&json!({
        "item":{"sample":{"stack_size":50}},
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{}},
        "module":modules,
        "assembling-machine":{"press":{"crafting_speed":1,"crafting_categories":["pressing"],
            "module_slots":8,"allowed_effects":["speed"],"allowed_module_categories":["speed"],
            "energy_usage":"0W","energy_source":{"type":"void"}}},
        "recipe":{"stamp":{"enabled":true,"category":"pressing","energy_required":1,
            "ingredients":[],"results":[{"type":"item","name":"sample","amount":1}]}}
    }))
    .unwrap()
}

fn fixture() -> (MetatorioMcp, AnalysisRequest) {
    let state = AppState::default();
    let item = json!({"Item":{"id":"sample","quality":"normal"}});
    let mut doc: AppDocument = serde_json::from_value(json!({
        "projects":[{"id":1,"context_id":"quoted","settings":{"all_accessible":true},
            "factories":[{"id":2,"settings":{"planet":"nauvis"},"strict_source":true,
                "targets":[{"id":3,"flow":item,"amount":2.}],
                "external_inputs":[{"id":4,"flow":item,"penalty":7.}]
            }]
        }]
    }))
    .unwrap();
    doc.projects[0].planning.enumerate_modules = (0..7)
        .map(|i| metatorio_core::IdWithQuality::new(format!("speed{i}"), "normal"))
        .collect();
    {
        let mut runtime = state.runtime.lock().unwrap();
        runtime.install_context("quoted".into(), catalog());
        runtime.set_active_context(Some("quoted".into()));
        runtime.state = RuntimeState::with_document_and_inspectors(
            doc,
            runtime.state.inspection_registry().as_ref().clone(),
        )
        .unwrap();
    }
    let request = serde_json::from_value(json!({
        "project":1,"scope":{"factory":2},"candidates":false,"query":"recipe-quotes"
    }))
    .unwrap();
    (
        MetatorioMcp {
            host: Arc::new(TestHost { state }),
        },
        request,
    )
}

#[tokio::test]
async fn desktop_and_mcp_quote_the_same_physical_rows_and_release_the_basis() {
    let (mcp, request) = fixture();
    let host = &mcp.host;
    let initial = app::analyze_factory(host, "desktop".into(), request.clone())
        .await
        .unwrap();
    let AnalysisResult::RecipeLoss(first) = initial.result else {
        panic!()
    };
    let w = first.quote_window.unwrap();
    // C(15, 7). All seven module identities have exactly the same effect.
    assert_eq!(w.total, 6435);
    assert_eq!(w.offset, 0);
    assert_eq!(w.limit, first.recipes.len());
    assert!(w.limit < w.total);
    let args = |offset: usize, resume: bool| {
        Parameters(
            serde_json::from_value(json!({
                "run_id":"sample","request":request,"limit":2,"offset":offset,"recipe":"tam",
                "resume_quotes":resume
            }))
            .unwrap(),
        )
    };
    let top = payload(mcp.analyze_factory(args(0, false)).await.unwrap());
    assert_eq!(top["page"]["totals"]["recipes"], w.total);
    assert_eq!(
        top["report"]["result"]["recipe-loss"]["recipes"],
        serde_json::to_value(&first.recipes[..2]).unwrap()
    );
    let tail = payload(mcp.analyze_factory(args(w.total - 2, true)).await.unwrap());
    let page = app::recipe_quote_window(host, "desktop".into(), w.total - 2, Some(2), None)
        .await
        .unwrap();
    let AnalysisResult::RecipeLoss(last) = page.result else {
        panic!()
    };
    assert_eq!(last.recipes.len(), 2);
    assert_eq!(
        tail["report"]["result"]["recipe-loss"]["recipes"],
        serde_json::to_value(last.recipes).unwrap()
    );
    assert!(
        app::recipe_quote_window(host, "desktop".into(), 1, None, None)
            .await
            .is_err()
    );
    let missing = app::recipe_quote_window(host, "desktop".into(), 0, None, Some("absent".into()))
        .await
        .unwrap();
    let AnalysisResult::RecipeLoss(missing) = missing.result else {
        panic!()
    };
    assert_eq!(missing.quote_window.unwrap().total, 0);
    app::cancel_analysis(host.state(), "desktop").unwrap();
    assert!(
        app::recipe_quote_window(host, "desktop".into(), 0, Some(1), None)
            .await
            .unwrap_err()
            .contains("释放")
    );
    mcp.cancel_analysis(Parameters(AnalysisCancellation {
        run_id: "sample".into(),
    }))
    .await
    .unwrap();
    assert!(
        mcp.analyze_factory(args(0, true))
            .await
            .unwrap_err()
            .message
            .contains("释放")
    );
    assert!(mcp.analyze_factory(args(w.total - 2, false)).await.is_ok());
}

#[tokio::test]
async fn continuation_refuses_eviction_another_scope_and_a_context_reload() {
    let (mcp, request) = fixture();
    let args = |id: usize, offset: usize, factory: usize| {
        let mut msg = json!({"run_id":id.to_string(),"request":request,"limit":1,"offset":offset});
        msg["request"]["scope"]["factory"] = json!(factory);
        Parameters(serde_json::from_value(msg).unwrap())
    };
    for i in 0..5 {
        mcp.analyze_factory(args(i, 0, 2)).await.unwrap();
    }
    assert!(
        mcp.analyze_factory(args(0, 1, 2))
            .await
            .unwrap_err()
            .message
            .contains("释放")
    );
    assert!(
        mcp.analyze_factory(args(4, 1, 3))
            .await
            .unwrap_err()
            .message
            .contains("另一个")
    );
    mcp.analyze_factory(args(4, 1, 2)).await.unwrap();
    mcp.host
        .state()
        .runtime
        .lock()
        .unwrap()
        .install_context("quoted".into(), catalog());
    assert!(
        mcp.analyze_factory(args(4, 2, 2))
            .await
            .unwrap_err()
            .message
            .contains("已变化")
    );
}
