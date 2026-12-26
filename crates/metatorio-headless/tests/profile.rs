use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, time::SystemTime};

fn profile(dir: &Path, args: &[&str]) -> Result<Value, String> {
    let out = Command::new(env!("CARGO_BIN_EXE_metatorio-headless"))
        .current_dir(dir)
        .arg("profile")
        .args(args)
        .env("METATORIO_MCP_PORT", "invalid-in-offline-mode")
        .env("METATORIO_LUA_ADAPTERS", "unrelated-to-factorio-profiles")
        .output()
        .unwrap();
    if out.status.success() {
        return Ok(serde_json::from_slice(&out.stdout).unwrap());
    }
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let stderr = std::str::from_utf8(&out.stderr).unwrap();
    let error: Value = serde_json::from_str(stderr.lines().last().unwrap()).unwrap();
    assert_eq!(error["code"], "profile-error");
    Err(error["message"].as_str().unwrap().to_owned())
}

#[test]
fn profile_binds_the_exact_dump_and_publishes_only_to_a_new_file() {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("metatorio-profile-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let base = dir.join("base.json");
    let rules = dir.join("rules.json");
    let derived = dir.join("derived.json");
    let raw = r#"{
        "recipe":{"basic-oil-processing":{},"advanced-oil-processing":{"enabled":false}},
        "assembling-machine":{"oil-refinery":{"effect_receiver":{"base_effect":{"speed":0.1}}}}
    }"#;
    fs::write(&base, raw).unwrap();
    let original = profile(&dir, &["base.json"]).unwrap();
    let id = original["context_id"].as_str().unwrap();
    assert_eq!(id.len(), 16);
    assert!(original["profile"].is_null());

    // Reuse the documented choices with a small synthetic base.
    let mut choices: Value =
        serde_json::from_str(include_str!("../../../example/extensions/oil-profile.json")).unwrap();
    choices["base_context"] = id.into();
    fs::write(&rules, choices.to_string()).unwrap();
    let apply = |output: &str| {
        profile(
            &dir,
            &["base.json", "--rules", "rules.json", "--output", output],
        )
    };
    fs::write(&base, format!("{raw}\n")).unwrap();
    assert!(apply("derived.json").unwrap_err().contains(id));
    assert!(!derived.exists());
    fs::write(&base, raw).unwrap();

    let mut conflict = choices.clone();
    conflict["selections"][0]["machine_base_effects"] =
        json!([{"machine":"oil-refinery","speed":0.5}]);
    fs::write(&rules, conflict.to_string()).unwrap();
    assert!(apply("derived.json").unwrap_err().contains("speed"));
    assert!(!derived.exists());

    fs::write(&rules, choices.to_string()).unwrap();
    assert!(apply("base.json").unwrap_err().contains("base.json"));
    let result = apply("derived.json").unwrap();
    assert_eq!(profile(&dir, &["derived.json"]).unwrap(), result);
    assert_ne!(result["context_id"], id);
    assert_eq!(result["profile"]["base_context"], id);
    let dump: Value = serde_json::from_slice(&fs::read(&derived).unwrap()).unwrap();
    assert!(dump["recipe"].get("basic-oil-processing").is_none());
    assert_eq!(dump["recipe"]["advanced-oil-processing"]["enabled"], true);
    let effect = &dump["assembling-machine"]["oil-refinery"]["effect_receiver"]["base_effect"];
    assert_eq!(effect["speed"], 0.25);
    assert_eq!(effect["consumption"], 0.30);
    assert!(apply("derived.json").is_err());
    assert_eq!(fs::read_to_string(&base).unwrap(), raw);
    for file in [base, rules, derived] {
        fs::remove_file(file).unwrap();
    }
    fs::remove_dir(dir).unwrap();
}
