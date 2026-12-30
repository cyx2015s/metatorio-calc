#![cfg(feature = "marginals")]

use ecs_app::App;
use metatorio_activity_io::{
    Failure,
    game::{self, prices, prices::Marginals},
    installation,
    loaders::{self, Adapter, Loader},
};
use metatorio_games::{Games, Provider, Service, Source, finish};
use metatorio_insights::Named;
use metatorio_solver::LpSolver;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

#[test]
fn independent_prices_use_the_selected_reader_without_installing_dual() {
    // Only the idle alternative's bid comes from the native document.
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let loader = Loader::new("Mill", "Read backup bid", move |bid| {
        count.fetch_add(1, SeqCst);
        let catalog = r#"{
            "version":1,
            "model":{"id":"mill","cost_unit":"c/h","fidelity":"approximate","assumptions":["steady"]},
            "rows":[{"id":"drive","unit":"kW","bound":{"equal":2}}],
            "activities":[
                {"id":"drive","unit":"motor","cost":3,"terms":[{"row":"drive","rate":2}]},
                {"id":"backup","unit":"kW","cost":BID,"terms":[{"row":"drive","rate":1}]}
            ]
        }"#;
        serde_json::from_str(&catalog.replace("BID", bid))
            .map_err(|e| Failure::invalid(e.to_string()))
    })
    .with_revision(&["mill/v1"]);
    let mut app = App::new();
    game::install_core(&mut app, None);
    game::install_preview(&mut app);
    app.provide::<Provider>(game::reader(Adapter::new("mill", loader)).unwrap());
    app.provide::<Service>(Marginals::service());
    app.provide::<Provider>(
        Provider::new::<Marginals>(
            "bids",
            "Bids",
            "Quote alternative sources of power",
            Arc::new(|doc, input| {
                let (basis, data) = prices::compile(doc, &input)?;
                let mut rows = data.row_units.into_iter();
                let mut columns = data.activity_units.into_iter();
                metatorio_insights::analyze(
                    data.program,
                    input.solver,
                    basis,
                    |key| Ok(Named::new(key, "Demand", rows.next().unwrap())),
                    |key| Ok(Named::new(key, "Supply", columns.next().unwrap())),
                )
                .map_err(|e| e.to_string())
            }),
        )
        .preferred(),
    );
    let games = finish(app, Games::assemble).unwrap();
    let readers = installation::bind(loaders::install, &games).unwrap();
    let stamp = readers.adapter_revision("mill").unwrap().unwrap();
    let open = |document| {
        games
            .open(
                "catalog",
                Source {
                    document,
                    data: None,
                },
                r#"{"loader":"mill"}"#,
            )
            .unwrap()
    };
    let doc = open("5");
    assert!(doc.run(Some("parameters"), None, "{}").is_err());
    assert!(doc.run(Some("marginals"), Some("dual"), "{}").is_err());
    assert_eq!(calls.load(SeqCst), 0);
    let preview = doc.run(Some("preview"), None, "{}").unwrap().result;
    let guard = json!({"revision":preview["revision"], "allow_approximate":true}).to_string();
    assert!(
        doc.run(Some("marginals"), None, "{}")
            .unwrap_err()
            .contains("approximation-not-authorized")
    );
    assert!(
        open("6")
            .run(Some("marginals"), None, &guard)
            .unwrap_err()
            .contains("stale-preview")
    );
    assert_eq!(calls.load(SeqCst), 3);
    if LpSolver::default().is_available() {
        let reply = doc.run(Some("marginals"), None, &guard).unwrap();
        assert_eq!(calls.load(SeqCst), 4);
        assert_eq!(reply.provider.as_deref(), Some("bids"));
        let report = reply.result;
        assert_eq!(report["model"]["reader"]["adapter_revision"], stamp);
        assert_eq!(report["model"]["revision"], preview["revision"]);
        assert_eq!(report["constraints"][0]["unit"], "kW");
        assert_eq!(report["decisions"][0]["unit"], "motor");
        let idle = &report["decisions"][1];
        assert_eq!(idle["key"], "backup");
        assert_eq!(idle["unit"], "kW");
        assert!(idle["amount"].as_f64().unwrap().abs() < 1e-6);
        assert!((idle["reduced_cost"].as_f64().unwrap() - 3.5).abs() < 1e-6);
    }
}
