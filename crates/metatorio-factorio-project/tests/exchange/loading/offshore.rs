//! Exercise the two checked project loaders, including the second pass over
//! fields that the internally tagged record decoder may have buffered.
use super::{RuntimeState, fs, sample, write_document_file};
use metatorio_factorio_model::RuntimeError;
use metatorio_factorio_project::ProjectImport;
use serde_json::{Value, json};

fn project(ordinary: Value, located: Value) -> Value {
    json!({"schema_version":2,"projects":[{"id":1,
        "factories":[{"id":2,"mechanics":[{"id":4,"mechanic":ordinary}]}],
        "universes":[{"id":3,"mechanics":[{"id":5,"mechanic":{
            "type":"local","location":{"kind":"planet","name":"nauvis"},"mechanic":located
        }}]}]
    }]})
}

fn legacy(tile: &str, quality: &str) -> Value {
    json!({"tile":tile,"machine":{"id":"pump","quality":quality},"type":"tile-extract"})
}

fn check_saved(row: &Value, tile: &str, quality: &str) {
    let machine = json!({"id":"pump","quality":quality});
    assert_eq!(row["type"], "process");
    assert_eq!(row["tile"], tile);
    assert_eq!(row["machine"], machine);
    assert_eq!(row["process"]["provider"], "offshore");
    assert_eq!(row["process"]["revision"], 1);
    let choice: Value = serde_json::from_str(row["process"]["id"].as_str().unwrap()).unwrap();
    assert_eq!(choice, machine);
}

#[test]
fn tile_extract_imports_offline_in_both_scopes_and_reopens_as_a_process() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old.metatorio");
    let new = dir.path().join("new.metatorio");
    let mut value = project(legacy("deepwater", "rare"), legacy("lava", "normal"));
    for version in [1, 2] {
        value["schema_version"] = json!(version);
        let original = value.to_string();
        fs::write(&old, &original).unwrap();
        for from_file in [true, false] {
            let mut rt = RuntimeState::default();
            if from_file {
                ProjectImport::read(&old)
                    .and_then(|file| rt.import_file(file, None, None))
                    .unwrap();
            } else {
                ProjectImport::from_value(value.clone())
                    .and_then(|file| rt.import_file(file, None, None))
                    .unwrap();
            }
            let saved = rt.read_snapshot().export_document();
            write_document_file(&saved, &new).unwrap();
            let wire: Value = serde_json::from_slice(&fs::read(&new).unwrap()).unwrap();
            assert_eq!(
                wire["schema_version"],
                json!({"game":"factorio","requires":["process-keys","parameterized-processes","ordered-scopes","unified-factories"]})
            );
            let p = &wire["projects"][0]["scopes"];
            check_saved(
                &p[0]["mechanics"][0]["mechanic"]["activity"],
                "deepwater",
                "rare",
            );
            let local = &p[1]["mechanics"][0]["mechanic"];
            assert_eq!(local["location"], json!({"kind":"planet","name":"nauvis"}));
            check_saved(&local["activity"], "lava", "normal");
            assert_eq!(
                ProjectImport::read(&new).unwrap().into_document().unwrap(),
                saved
            );
            assert_eq!(fs::read_to_string(&old).unwrap(), original);
        }
    }
}

#[test]
fn tile_extract_rejects_extra_fields_and_mixed_formats_before_appending() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.metatorio");
    let mut rt = RuntimeState::new(sample()).unwrap();
    let before = rt.checkpoint();
    let valid = legacy("water", "normal");
    let mut extra = valid.clone();
    extra["rate_limit"] = json!(1);
    let mut nested = valid.clone();
    nested["machine"]["tier"] = json!(2);
    let process = json!({"provider":"offshore","revision":1,"id":"unrelated"});
    // Omitting tile used to let a misplaced process key disappear into
    // the default legacy choice. Checking just the saved fields misses it.
    let old_mixed = json!({"type":"tile-extract","machine":valid["machine"],"process":process});
    let new_mixed =
        json!({"type":"process","machine":valid["machine"],"process":process,"tile":"water"});
    let undeclared = json!({"type":"process","machine":valid["machine"],"process":process});
    for (bad, field) in [
        (undeclared, "process-keys"),
        (extra, "rate_limit"),
        (nested, "machine.tier"),
        (old_mixed, "process"),
        (new_mixed, "process-keys"),
    ] {
        for value in [
            project(bad.clone(), valid.clone()),
            project(valid.clone(), bad),
        ] {
            fs::write(&path, value.to_string()).unwrap();
            for result in [
                ProjectImport::read(&path).and_then(|file| rt.import_file(file, None, None)),
                ProjectImport::from_value(value).and_then(|file| rt.import_file(file, None, None)),
            ] {
                let RuntimeError::DataLoad(reason) = result.unwrap_err() else {
                    panic!("expected a document error for {field}")
                };
                assert!(reason.contains(field), "{field}: {reason}");
                assert_eq!(rt.checkpoint(), before);
            }
        }
    }
}

#[test]
fn declared_file_binds_previous_pump_keys_before_edit_and_preserves_the_two_tiles() {
    let machine = json!({"id":"pump","quality":"normal"});
    let activity = |tile: &str| {
        json!({"type":"process","machine":machine,"process":{
            "provider":"offshore","revision":1,"id":serde_json::to_string(&json!({"machine":machine,"tile":tile})).unwrap()
        }})
    };
    let mut input = project(activity("bay"), activity("marsh"));
    input["schema_version"] = json!({"game":"factorio","requires":["process-keys"]});
    let mut rt = RuntimeState::default();
    ProjectImport::from_value(input)
        .and_then(|file| rt.import_file(file, None, None))
        .unwrap();
    let doc = rt.read_snapshot().export_document();
    let p = &doc.projects[0];
    let row = |i: usize| p.scopes[i].mechanics[0].mechanic.components();
    assert_eq!(row(0).tile.unwrap(), "bay");
    assert_eq!(row(1).tile.unwrap(), "marsh");
    assert_eq!(row(0).process, row(1).process);
    let saved = serde_json::to_value(&doc).unwrap();
    let mut replay = RuntimeState::default();
    ProjectImport::from_value(saved.clone())
        .and_then(|file| replay.import_file(file, None, None))
        .unwrap();
    assert_eq!(replay.read_snapshot().export_document(), doc);
    let mut bad = saved;
    bad["schema_version"]["requires"]
        .as_array_mut()
        .unwrap()
        .retain(|k| k != "parameterized-processes");
    let before = replay.checkpoint();
    assert!(
        ProjectImport::from_value(bad)
            .and_then(|file| replay.import_file(file, None, None))
            .is_err()
    );
    assert_eq!(before, replay.checkpoint());
}
