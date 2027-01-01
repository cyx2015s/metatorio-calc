//! Pagination uses the same live guards for MCP and desktop clients.
use super::*;
use metatorio_factorio_engine::analysis::{AnalysisQuery, AnalysisResult};
use metatorio_factorio_host::app;
use metatorio_factorio_project::{AppDocument, RuntimeState};
use metatorio_runtime::analysis::AnalysisRequest;

fn catalog() -> PrototypeStore {
    press(7, 8)
}

fn press(kinds: usize, slots: usize) -> PrototypeStore {
    let modules = (0..kinds)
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
            "module_slots":slots,"allowed_effects":["speed"],"allowed_module_categories":["speed"],
            "energy_usage":"0W","energy_source":{"type":"void"}}},
        "recipe":{"stamp":{"enabled":true,"category":"pressing","energy_required":1,
            "ingredients":[],"results":[{"type":"item","name":"sample","amount":1}]}}
    }))
    .unwrap()
}

fn fixture() -> (FactoryTools, AnalysisRequest) {
    fixture_with(7, 8)
}

fn fixture_with(kinds: usize, slots: usize) -> (FactoryTools, AnalysisRequest) {
    let state = crate::editor();
    let item = json!({"Item":{"id":"sample","quality":"normal"}});
    let mut doc = AppDocument::from_projects(
        serde_json::from_value(json!([{
            "id":1,"context_id":"quoted","settings":{"all_accessible":true},
            "scopes":[{"id":2,"settings":{"planet":"nauvis"},"strict_source":true,
                "targets":[{"id":3,"flow":{"flow":item},"amount":2.}],
                "external_inputs":[{"id":4,"flow":{"flow":item},"penalty":7.}]
            }]
        }]))
        .unwrap(),
    );
    doc.projects[0].planning.enumerate_modules = (0..kinds)
        .map(|i| metatorio_core::IdWithQuality::new(format!("speed{i}"), "normal"))
        .collect();
    {
        let mut runtime = state.test_runtime().lock().unwrap();
        runtime
            .install_context("quoted".into(), press(kinds, slots))
            .unwrap();
        runtime.set_active_context(Some("quoted".into()));
        runtime
            .replace_workspace(RuntimeState::new(doc).unwrap())
            .unwrap();
    }
    let request = serde_json::from_value(json!({
        "project":1,"scope":2,"candidates":false,"query":"recipe-quotes"
    }))
    .unwrap();
    (FactoryTools::new(Arc::new(state)), request)
}

#[tokio::test]
async fn desktop_and_mcp_quote_the_same_physical_rows_and_release_the_basis() {
    shared_windows(false).await;
    shared_windows(true).await;
}

async fn shared_windows(candidates: bool) {
    let (mcp, mut request) = fixture();
    if candidates {
        request.candidates = true;
        request.query = AnalysisQuery::RecipeLoss;
    }
    let host = &mcp.host;
    let initial = app::analyze_factory(host, "desktop".into(), request.clone())
        .await
        .unwrap();
    assert!(initial.frontier_ticket.is_none());
    let initial = initial.report;
    let AnalysisResult::RecipeLoss(first) = initial.result else {
        panic!()
    };
    let w = first.quote_window.unwrap();
    assert_eq!(first.quotes, !candidates);
    // C(15, 7). All seven module identities have exactly the same effect.
    assert_eq!(w.total, 6435);
    assert_eq!(w.offset, 0);
    assert_eq!(w.limit, first.recipes.len());
    assert!(w.limit < w.total);
    if candidates {
        // This small family takes the direct LP path even though its
        // report needs two windows. The number of windows is independent.
        assert!(initial.variables >= w.total);
        // There is no collision box in this legacy dump. A machine costs
        // the established 16 tiles, even though its load is just 2/9.
        assert!((first.cost - 16. * 2. / 9.).abs() < 1e-8, "{}", first.cost);
        let all = app::recipe_quote_window(host, "desktop".into(), 0, None, None)
            .await
            .unwrap();
        let AnalysisResult::RecipeLoss(all) = all.result else {
            panic!()
        };
        assert_eq!(all.recipes.len(), w.total);
        let used: Vec<_> = all.recipes.iter().filter(|r| r.amount > 0.).collect();
        assert_eq!(used.len(), 1);
        assert_eq!(used[0].modules.modules.len(), 8);
        assert!((used[0].amount - 2.0 / 9.0).abs() < 1e-8);
    }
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
    let mut alternate = request.clone();
    alternate.candidates = !candidates;
    alternate.query = if candidates {
        AnalysisQuery::RecipeQuotes
    } else {
        AnalysisQuery::RecipeLoss
    };
    let switched = Parameters(
        serde_json::from_value(json!({
            "run_id":"sample", "request":alternate, "resume_quotes":true
        }))
        .unwrap(),
    );
    assert!(
        mcp.analyze_factory(switched)
            .await
            .unwrap_err()
            .message
            .contains("定价方式")
    );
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
    app::cancel_analysis(host.as_ref(), "desktop").unwrap();
    assert!(
        app::recipe_quote_window(host, "desktop".into(), 0, Some(1), None)
            .await
            .unwrap_err()
            .contains("释放")
    );
    test_client::call(&mcp.server, "cancel_analysis", json!({"run_id":"sample"}))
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
async fn packed_candidates_keep_the_physical_order_but_charge_the_load_only_once() {
    // C(132,2) physical fills take more than 32 MiB of installed modules.
    // Only one of the 131 equivalent full loads can carry this solution.
    let (mcp, mut request) = fixture_with(2, 130);
    request.candidates = true;
    request.query = AnalysisQuery::RecipeLoss;
    let initial = app::analyze_factory(&mcp.host, "wide".into(), request)
        .await
        .unwrap()
        .report;
    let AnalysisResult::RecipeLoss(first) = initial.result else {
        panic!()
    };
    let w = first.quote_window.unwrap();
    assert_eq!(w.total, 8646);
    assert!(initial.variables < w.total);
    assert!(
        (first.cost - 16. * 2. / 131.).abs() < 1e-8,
        "{}",
        first.cost
    );
    let mut mass = 0.;
    let mut used = Vec::new();
    for offset in (0..w.total).step_by(w.limit) {
        let r = app::recipe_quote_window(&mcp.host, "wide".into(), offset, Some(w.limit), None)
            .await
            .unwrap();
        let AnalysisResult::RecipeLoss(page) = r.result else {
            panic!()
        };
        assert!(!page.quotes);
        assert_eq!(page.recipes.len(), w.limit.min(w.total - offset));
        for (n, row) in page.recipes.into_iter().enumerate() {
            assert_eq!(row.id.0 as usize, 1 + offset + n);
            mass += row.amount;
            if row.amount > 0. {
                used.push(row.modules.modules.len());
            }
        }
    }
    assert_eq!(used, [130]);
    assert!((mass - 2. / 131.).abs() < 1e-8);
}

#[tokio::test]
async fn continuation_refuses_eviction_another_scope_and_a_context_reload() {
    let (mcp, request) = fixture();
    let args = |id: usize, offset: usize, factory: usize| {
        let mut msg = json!({"run_id":id.to_string(),"request":request,"limit":1,"offset":offset});
        msg["request"]["scope"] = json!(factory);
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
        .test_runtime()
        .lock()
        .unwrap()
        .install_context("quoted".into(), catalog())
        .unwrap();
    assert!(
        mcp.analyze_factory(args(4, 2, 2))
            .await
            .unwrap_err()
            .message
            .contains("已变化")
    );
}
