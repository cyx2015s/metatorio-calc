//! Consumer half of the portable brass vector. The host never links foundry.

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::process::{Command, Stdio};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../metatorio-foundry/fixtures");
const HOST: &str = env!("CARGO_BIN_EXE_metatorio-headless");

fn run(input: impl Into<Stdio>, args: &[&str]) -> Result<Value, Value> {
    let output = Command::new(HOST)
        .args(["activities", "-"])
        .args(args)
        .stdin(input)
        .output()
        .unwrap();
    if output.status.success() {
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    } else {
        assert!(output.stdout.is_empty(), "{output:?}");
        let error = std::str::from_utf8(&output.stderr).unwrap();
        Err(serde_json::from_str(error.lines().last().unwrap()).unwrap())
    }
}

fn check_solution(report: &Value) {
    assert_eq!(report["status"], "solved");
    assert_eq!(report["model"]["fidelity"], "approximate");
    assert!((report["cost"].as_f64().unwrap() - 625.).abs() < 1e-6);
    let check = |section: &str, field: &str, expected: &[(&[&str], f64)]| {
        let entries = report[section].as_array().unwrap();
        let mut values: BTreeMap<_, _> = entries
            .iter()
            .map(|e| (e["id"].as_str().unwrap(), e[field].as_f64().unwrap()))
            .collect();
        assert_eq!(values.len(), entries.len());
        for &(key, want) in expected {
            let id = serde_json::to_string(key).unwrap();
            let value = values.remove(id.as_str());
            // All rows must be present, including zero balances. Solved
            // activities are sparse and may omit the idle third mixer.
            let actual = if section == "rows" {
                value.unwrap()
            } else {
                value.unwrap_or(0.)
            };
            assert!((actual - want).abs() < 1e-6, "{key:?}: {actual} != {want}");
        }
        assert!(values.is_empty(), "unexpected keys {values:?}");
    };
    check(
        "rows",
        "total",
        &[
            (&["material", "metatorio:brass_ingot", "cast"], 100.),
            (&["material", "metatorio:copper_ingot", "pure"], 0.),
            (&["material", "metatorio:zinc_ingot", "pure"], 0.),
            (&["material", "minecraft:coal", "dry"], 0.),
            (&["stress", "mill"], 1000.),
            (&["stress", "aux"], 0.),
        ],
    );
    check(
        "activities",
        "amount",
        &[
            (&["mix", "mixer@1"], 500.),
            (&["mix", "mixer@2"], 125.),
            (&["mix", "mixer@3"], 0.),
            (&["import", "metatorio:copper_ingot", "pure"], 50.),
            (&["import", "metatorio:zinc_ingot", "pure"], 50.),
            (&["import", "minecraft:coal", "dry"], 9.375),
        ],
    );
}

#[test]
fn portable_brass_requires_consent_and_preserves_native_balances() {
    let input = || File::open(Path::new(FIXTURES).join("brass.activities.json")).unwrap();
    let preview = run(input(), &["--preview"]).unwrap();
    let rejection = run(input(), &[]).unwrap_err();
    assert_eq!(rejection["code"], "approximation-not-authorized");
    assert_eq!(rejection["model"], preview["model"]);
    assert_eq!(preview["activities"].as_array().unwrap().len(), 6);
    if cfg!(any(
        feature = "highs",
        feature = "microlp",
        feature = "clarabel",
        feature = "soplex"
    )) {
        let full = run(input(), &["--allow-approximate"]).unwrap();
        assert_eq!(full["model"], preview["model"]);
        check_solution(&full);
    }
    #[cfg(feature = "highs")]
    check_solution(&run(input(), &["--allow-approximate", "--column-generation"]).unwrap());
}

#[test]
#[ignore = "build metatorio-foundry in the same profile first"]
fn native_foundry_stdout_to_headless_stdin() {
    let producer = Path::new(HOST)
        .with_file_name(format!("metatorio-foundry{}", std::env::consts::EXE_SUFFIX));
    let mut child = Command::new(producer)
        .arg(Path::new(FIXTURES).join("brass.json"))
        .arg("catalog")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let report = run(child.stdout.take().unwrap(), &["--allow-approximate"]);
    assert!(child.wait().unwrap().success());
    check_solution(&report.unwrap());
}
