use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, time::SystemTime};

fn profile(dir: &Path, args: &[&str]) -> Result<Value, String> {
    let out = Command::new(env!("CARGO_BIN_EXE_metatorio-headless"))
        .current_dir(dir)
        .arg("profile")
        .args(args)
        .env("METATORIO_MCP_PORT", "invalid-in-offline-mode")
        .env("METATORIO_LUA_ADAPTERS", "unrelated-to-factorio-profiles")
        .env_remove("METATORIO_LUA_PROFILES")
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
fn an_external_capture_can_be_edited_and_reopened_without_running_a_plugin_to_solve() {
    let dir = std::env::temp_dir().join(format!(
        "metatorio-capture-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let compiler = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../example/extensions/recipe-permit/profile.json");
    let compiler = compiler.to_str().unwrap();
    fs::write(
        dir.join("stock"),
        r#"{"recipe":{"gear":{"enabled":true},"other":{}}}"#,
    )
    .unwrap();
    let id = profile(&dir, &["stock"]).unwrap()["context_id"].clone();
    let input = json!({"version":1,"save":"s","force":"east","revision":"42","base_context":id,
        "providers":[{"id":"metatorio-permit","version":"0.1.0","payload":{"recipe":"gear","enabled":true}}]});
    fs::write(dir.join("capture"), input.to_string()).unwrap();
    assert!(
        profile(&dir, &["stock", "--capture", "capture"])
            .unwrap_err()
            .contains("metatorio-permit")
    );
    let command = |source: &str, extra: &[&str]| {
        let mut args = vec!["stock", "--capture", source, "--compiler", compiler];
        args.extend_from_slice(extra);
        profile(&dir, &args)
    };
    let field = "metatorio-permit/permission=no";
    let preview = command("capture", &["--set", field]).unwrap();
    assert_eq!(preview["fields"][0]["field"]["value"], "no");
    assert_eq!(preview["fields"][0]["captured"], "yes");
    let saved = command("capture", &["--set", field, "--rules-only"]).unwrap();
    assert_eq!(
        saved,
        serde_json::from_str::<Value>(preview["rules"].as_str().unwrap()).unwrap()
    );
    fs::write(dir.join("saved"), saved.to_string()).unwrap();
    assert_eq!(command("saved", &[]).unwrap(), preview);
    let direct = command("capture", &["--set", field, "--output", "A"]).unwrap();
    let frozen = profile(&dir, &["stock", "--rules", "saved", "--output", "B"]).unwrap();
    assert_eq!(direct, frozen);
    assert_eq!(direct, profile(&dir, &["A"]).unwrap());
    assert_eq!(
        fs::read(dir.join("A")).unwrap(),
        fs::read(dir.join("B")).unwrap()
    );
    let effective: Value = serde_json::from_slice(&fs::read(dir.join("B")).unwrap()).unwrap();
    assert!(effective["recipe"].get("gear").is_none());
    assert!(effective["recipe"]["other"].is_object());
    let duplicate = String::from_utf8(fs::read(dir.join("A")).unwrap())
        .unwrap()
        .replacen(
            r#""disabled_recipes":"#,
            r#""disabled_recipes":[],"disabled_recipes":"#,
            1,
        );
    fs::write(dir.join("duplicate"), duplicate).unwrap();
    assert!(profile(&dir, &["duplicate"]).is_err());
    let mut tampered = saved.clone();
    tampered["authoring"]["values"]["metatorio-permit/permission"] = "yes".into();
    fs::write(dir.join("tampered"), tampered.to_string()).unwrap();
    assert!(
        profile(&dir, &["stock", "--rules", "tampered", "--output", "bad"])
            .unwrap_err()
            .contains("重新编译")
    );
    assert!(
        command(
            "capture",
            &["--set", field, "--set", field, "--output", "bad"]
        )
        .is_err()
    );
    assert!(!dir.join("bad").exists());
    // The only recipe can be disabled. A real, archived prototype and an
    // empty document must still be distinguishable on a cold restart.
    fs::write(dir.join("stock"), r#"{"recipe":{"gear":{"enabled":true}}}"#).unwrap();
    let mut single = input.clone();
    single["base_context"] = profile(&dir, &["stock"]).unwrap()["context_id"].clone();
    fs::write(dir.join("single"), single.to_string()).unwrap();
    let empty = command("single", &["--set", field, "--output", "empty"]).unwrap();
    assert_eq!(profile(&dir, &["empty"]).unwrap(), empty);
    fs::write(dir.join("stock"), "{}").unwrap();
    assert!(profile(&dir, &["stock"]).is_err());
    for name in [
        "stock",
        "capture",
        "saved",
        "A",
        "B",
        "single",
        "empty",
        "duplicate",
        "tampered",
    ] {
        fs::remove_file(dir.join(name)).unwrap();
    }
    fs::remove_dir(dir).unwrap();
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
