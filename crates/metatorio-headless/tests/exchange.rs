#![cfg(any(
    feature = "highs",
    feature = "microlp",
    feature = "soplex",
    feature = "clarabel"
))]

#[path = "support/offline.rs"]
mod offline;
use std::path::Path;

use metatorio_factorio_host::extensions::LUA_ADAPTERS;
use serde_json::{Value, json};

const DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../example/extensions/line-exchange"
);
const LOADER: &str = "line-exchange";
const LINE: &str = include_str!("../../../example/extensions/line-exchange/line.json");
const PORTS: &str = include_str!("../../../example/extensions/line-exchange/ports.json");

fn run(args: &[&str], input: Option<&str>) -> Result<Value, Value> {
    let scripts = args
        .contains(&LOADER)
        .then(|| (LUA_ADAPTERS, Path::new(DIR).join("adapter.json")));
    offline::run(DIR, args, input, scripts.as_slice())
}

fn joint(model: &str, ports: &str, options: &[&str], input: Option<&str>) -> Result<Value, Value> {
    let mut args = vec![
        "exchange",
        "factory.metatorio",
        "--dump",
        "dump.json",
        "--model",
        model,
        "--ports",
        ports,
    ];
    args.extend_from_slice(options);
    run(&args, input)
}

fn close(value: &Value, want: f64) {
    assert!(
        (value.as_f64().unwrap() - want).abs() < 1e-6 * want.abs().max(1.),
        "{value} != {want}"
    );
}

fn check_mix(output: &Value) {
    let r = &output["report"];
    assert_eq!(r["project"], 1);
    assert_eq!(r["factory"], 2);
    assert_eq!(r["strict_sink"], true);
    assert_eq!(output["model"]["cost_unit"], "factory-cost");
    assert_eq!(output["row_units"], json!(["item/s", "W", "item/s", "SU"]));
    assert_eq!(output["activity_units"], json!(["machine"]));
    // 7x + 5y, x + y = 10, 2y <= 12.
    close(&r["cost"], 58.);
    assert_eq!(r["mechanics"][0]["id"], 3);
    close(&r["mechanics"][0]["amount"], 4.);
    close(&r["mechanics"][0]["unit_cost"], 4.);
    assert_eq!(r["activities"][0]["id"], "roll");
    close(&r["activities"][0]["amount"], 6.);
    let ports: Vec<Value> = serde_json::from_str(PORTS).unwrap();
    assert_eq!(r["ports"].as_array().unwrap().len(), 3);
    for (i, amount) in [6., 48., 6.].into_iter().enumerate() {
        assert_eq!(r["ports"][i]["port"], ports[i]);
        close(&r["ports"][i]["amount"], amount);
        close(&r["rows"][i]["total"], 0.);
    }
    assert_eq!(r["rows"][3]["id"], "stress");
    close(&r["rows"][3]["total"], 12.);
    close(&r["max_violation"], 0.);
    let supplies = r["supplies"].as_array().unwrap();
    assert_eq!(supplies.len(), 2);
    for (i, amount, price) in [(0, 10., 2.), (1, 64., 0.25)] {
        let buy = supplies
            .iter()
            .find(|s| s["resource"]["flow"] == ports[i]["flow"])
            .unwrap();
        close(&buy["amount"], amount);
        close(&buy["cost"], amount * price);
    }
}

#[test]
fn frozen_catalog_replays_the_same_optimum_without_the_lua_adapter() {
    let direct = joint(
        "line.json",
        "ports.json",
        &["--loader", LOADER, "--project", "1", "--factory", "2"],
        None,
    )
    .unwrap();
    check_mix(&direct);
    assert_eq!(direct["loader"], LOADER);
    let revision = direct["revision"].as_str().unwrap();
    let mut frozen = run(
        &["activities", "line.json", "--loader", LOADER, "--freeze"],
        None,
    )
    .unwrap();
    let replay = joint(
        "-",
        "ports.json",
        &["--expect-revision", revision],
        Some(&frozen.to_string()),
    )
    .unwrap();
    assert_eq!(replay["loader"], "catalog");
    assert_eq!(replay["revision"], revision);
    assert_eq!(replay["context_id"], direct["context_id"]);
    check_mix(&replay);

    frozen["rows"][1]["unit"] = "MW".into();
    let err = joint("-", "ports.json", &[], Some(&frozen.to_string())).unwrap_err();
    assert_eq!(err["code"], "exchange-error");
    assert!(err["message"].as_str().unwrap().contains("MW"), "{err}");
}

#[test]
fn changing_the_winning_route_invalidates_the_reviewed_model() {
    let preview = run(
        &["activities", "line.json", "--loader", LOADER, "--preview"],
        None,
    )
    .unwrap();
    let revision = preview["revision"].as_str().unwrap();
    let mut line: Value = serde_json::from_str(LINE).unwrap();
    line["unit_cost"] = 4.into();
    let input = line.to_string();
    let err = joint(
        "-",
        "ports.json",
        &["--loader", LOADER, "--expect-revision", revision],
        Some(&input),
    )
    .unwrap_err();
    assert!(
        err["message"].as_str().unwrap().contains("[stale-preview]"),
        "{err}"
    );
    let result = joint("-", "ports.json", &["--loader", LOADER], Some(&input)).unwrap();
    close(&result["report"]["cost"], 70.);
    close(&result["report"]["mechanics"][0]["amount"], 10.);
    close(&result["report"]["ports"][2]["amount"], 0.);

    // Reducing capacity by one SU costs one point. Do not round machine loads.
    let adjusted = run(
        &[
            "activities",
            "line.json",
            "--loader",
            LOADER,
            "--set",
            "/capacity=11",
        ],
        None,
    )
    .unwrap();
    let result = joint(
        "-",
        "ports.json",
        &["--loader", LOADER],
        Some(&adjusted.to_string()),
    )
    .unwrap();
    close(&result["report"]["cost"], 59.);
    close(&result["report"]["mechanics"][0]["amount"], 4.5);
    close(&result["report"]["activities"][0]["amount"], 5.5);
}

#[test]
fn no_free_supply_for_an_unpurchased_quality_or_a_reversed_port() {
    let mut ports: Value = serde_json::from_str(PORTS).unwrap();
    ports[0]["flow"]["Item"]["quality"] = "uncommon".into();
    let args = ["--loader", LOADER];
    let result = joint("line.json", "-", &args, Some(&ports.to_string())).unwrap();
    close(&result["report"]["cost"], 70.);
    close(&result["report"]["ports"][0]["amount"], 0.);

    ports[0]["direction"] = "to-factory".into();
    let err = joint("line.json", "-", &args, Some(&ports.to_string())).unwrap_err();
    assert!(err["message"].as_str().unwrap().contains("ore"), "{err}");
    assert_eq!(
        joint("-", "-", &args, None).unwrap_err()["code"],
        "input-error"
    );
}

#[test]
fn cycle_average_requires_explicit_consent() {
    let mut line: Value = serde_json::from_str(LINE).unwrap();
    line["mode"] = "average".into();
    let input = line.to_string();
    let err = joint("-", "ports.json", &["--loader", LOADER], Some(&input)).unwrap_err();
    assert!(
        err["message"]
            .as_str()
            .unwrap()
            .contains("[approximation-not-authorized]"),
        "{err}"
    );
    let result = joint(
        "-",
        "ports.json",
        &["--loader", LOADER, "--allow-approximate"],
        Some(&input),
    )
    .unwrap();
    assert_eq!(result["model"]["fidelity"], "approximate");
    assert!(
        result["model"]["assumptions"][0]
            .as_str()
            .unwrap()
            .contains("16 W")
    );
    check_mix(&result);
}
