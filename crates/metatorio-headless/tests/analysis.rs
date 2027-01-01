#![cfg(any(
    feature = "highs",
    feature = "microlp",
    feature = "soplex",
    feature = "clarabel"
))]

#[path = "support/offline.rs"]
mod offline;
use metatorio_factorio_host::extensions::{LUA_ADAPTERS, LUA_INSPECTORS};
use serde_json::{Value, json};
use std::path::Path;

const DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../example/extensions/purchases"
);
const FACTORY: &str = include_str!("../../../example/extensions/purchases/factory.json");

fn inspect(file: &str, input: Option<&str>, script: &str) -> Result<Value, Value> {
    offline::run(
        DIR,
        &[
            "analyze",
            "sample.metatorio",
            "--dump",
            "dump.json",
            "--request",
            file,
        ],
        input,
        &[
            (LUA_ADAPTERS, Path::new(DIR).join("not-installed.json")),
            (LUA_INSPECTORS, Path::new(DIR).join("..").join(script)),
        ],
    )
}

#[test]
fn scoped_read_only_scripts_can_run_without_a_host_or_production_adapters() {
    let path = Path::new(DIR).join("sample.metatorio");
    let original = std::fs::read(&path).unwrap();
    let one = inspect("factory.json", None, "se-exposure.json").unwrap();
    let same = inspect("-", Some(&format!("\u{feff}{FACTORY}")), "se-exposure.json").unwrap();
    assert_eq!(one, same);
    for (receipt, expected) in [
        (one, [14., 2., 14., 1., 100.]),
        (
            inspect("universe.json", None, "se-exposure.json").unwrap(),
            [117., 8., 17., 2., 75.],
        ),
    ] {
        assert_eq!(receipt["replaces_budgets"], false);
        // The shipped v2 example is intentionally retained as an old,
        // read-only input. Both routes must preserve the migration notice.
        let notices = receipt["import_notices"].as_array().unwrap();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0]["code"], "format-upgrade");
        let frontier = &receipt["report"]["result"]["frontier"];
        assert_eq!(frontier["pending"], 0);
        let point = &frontier["points"][0];
        let scripts = &point["inspections"];
        assert_eq!(scripts[0]["id"], "se:script-delivery-breakdown");
        assert_eq!(scripts[1]["id"], "se:supply-exposure");
        let mut values = vec![point["cost"].as_f64().unwrap()];
        values.extend(
            scripts[1]["facts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["value"].as_f64().unwrap()),
        );
        assert_eq!(values.len(), expected.len());
        for (v, refval) in values.into_iter().zip(expected) {
            assert!((v - refval).abs() < 1e-6, "{v} vs {refval}");
        }
    }
    let broken = inspect("factory.json", None, "missing.json").unwrap();
    let point = &broken["report"]["result"]["frontier"]["points"][0];
    assert!((point["cost"].as_f64().unwrap() - 14.).abs() < 1e-6);
    let observations = point["inspections"].as_array().unwrap();
    assert!(observations.iter().any(|i| i["id"] == "lua:configuration"
        && i["notes"][0].as_str().unwrap().contains("missing.json")));
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn replacing_budgets_is_explicit_and_misspelled_or_unrepresentable_terms_are_not_forgiven() {
    let mut r: Value = serde_json::from_str(FACTORY).unwrap();
    r["query"]["frontier"]["budgets"] = json!([{"metric":"cost","max":14.0}]);
    let report = inspect("-", Some(&r.to_string()), "se-exposure.json").unwrap();
    assert_eq!(report["replaces_budgets"], true);
    assert_eq!(
        report["request"]["query"]["frontier"]["budgets"][0]["max"],
        14.
    );
    let hard = r.to_string();
    r["query"]["frontier"]["budgets"][0] = json!(["cost", 13, null, null]);
    for bad in [
        hard.replace("14.0", "13.0"),
        r.to_string(),
        hard.replace("14.0", "1e-400"),
        hard.replace(r#""max""#, r#""maximum""#),
        hard.replace(r#""max""#, r#""max":15,"max""#),
        hard.replace(r#""budget":"#, r#""ignore-limit":true,"budget":"#),
        hard.replace(r#""scope":2"#, r#""scope":99"#),
        hard.replace(r#""project":1"#, r#""project":2"#),
    ] {
        assert_ne!(bad, hard);
        let error = inspect("-", Some(&bad), "se-exposure.json").unwrap_err();
        assert_eq!(error["code"], "analysis-error");
        if bad.contains("1e-400") {
            assert!(
                error["message"].as_str().unwrap().contains("下溢"),
                "{error}"
            );
        }
    }
}

#[cfg(feature = "highs")]
#[test]
fn offline_quote_page_preserves_candidate_ids_without_a_host_cache() {
    let mut request: Value = serde_json::from_str(FACTORY).unwrap();
    let run = |request: &Value, flags: &[&str]| {
        let mut args = vec![
            "analyze",
            "../line-exchange/factory.metatorio",
            "--dump",
            "../line-exchange/dump.json",
            "--request",
            "-",
        ];
        args.extend_from_slice(flags);
        offline::run(DIR, &args, Some(&request.to_string()), &[])
    };
    let flags = [
        "--quote-limit",
        "1",
        "--quote-offset",
        "0",
        "--quote-recipe",
        "mel",
    ];
    assert!(
        run(&request, &flags).unwrap_err()["message"]
            .as_str()
            .unwrap()
            .contains("recipe-quotes")
    );
    request["query"] = json!("recipe-quotes");
    let full = run(&request, &[]).unwrap();
    let all = full["report"]["result"]["recipe-loss"]["recipes"]
        .as_array()
        .unwrap();
    assert!(!all.is_empty());
    let window = run(&request, &flags).unwrap();
    let prices = &window["report"]["result"]["recipe-loss"];
    assert_eq!(
        prices["quote_window"],
        json!({"offset":0,"limit":1,"total":all.len()})
    );
    assert_eq!(prices["recipes"], json!([all[0]]));
    let none = run(
        &request,
        &["--quote-limit", "1", "--quote-recipe", "absent"],
    )
    .unwrap();
    assert_eq!(
        none["report"]["result"]["recipe-loss"]["quote_window"]["total"],
        0
    );
    request["candidates"] = json!(true);
    assert!(run(&request, &flags).is_err());
    request["query"] = json!("recipe-loss");
    let full = run(&request, &[]).unwrap();
    let window = run(&request, &flags).unwrap();
    let all = &full["report"]["result"]["recipe-loss"];
    let prices = &window["report"]["result"]["recipe-loss"];
    assert_eq!(all["quotes"], false);
    assert!(all.get("quote_window").is_none());
    assert_eq!(prices["quotes"], false);
    assert_eq!(prices["cost"], all["cost"]);
    assert_eq!(window["report"]["variables"], full["report"]["variables"]);
    let matching = all["recipes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["recipe"]["id"].as_str().unwrap().contains("mel"))
        .collect::<Vec<_>>();
    assert!(!matching.is_empty());
    assert_eq!(
        prices["quote_window"],
        json!({"offset":0,"limit":1,"total":matching.len()})
    );
    assert_eq!(prices["recipes"], json!([matching[0]]));
}
