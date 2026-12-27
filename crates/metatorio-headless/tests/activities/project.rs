use super::{INPUT, failure, read_failure, read_success, run, run_with_adapters, success};
use serde_json::Value;
use std::{fs, time::SystemTime};

const ADAPTER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../example/extensions/twin-mill/adapter.json"
);
const ORDER: &str = include_str!("../../../../example/extensions/twin-mill/order.json");
const BROKEN: &[&str] = &["invalid-relative-manifest.json"];

#[test]
fn version_one_text_order_replays_independently_of_the_installed_plugins() {
    // Fixed output of another executable, not produced by the reader under test.
    let package = include_str!("../../../../example/extensions/weaving.mactivity");
    let document = Some(package);
    let raw = run(&["-", "--unpack", "source"], document);
    assert!(raw.status.success(), "{raw:?}");
    assert_eq!(raw.stdout, b"ribbon 8");
    let preview = success(&["-", "--from-project", "frozen", "--preview"], document);
    let installed = success(&["--list-loaders"], None)
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == "weaving");
    // A broken manifest makes the optional registry unavailable even if
    // this particular application build also links the example plugin.
    for manifests in [&[][..], BROKEN] {
        let recovery = read_success(run_with_adapters(
            &["-", "--unpack", "recovery"],
            document,
            manifests,
        ));
        assert_eq!(recovery["loader"], "weaving");
        assert_eq!(recovery["revision"], "2f12e61a86e7c3e4529b191ebdc7ae05");
        assert_eq!(preview["revision"], recovery["revision"]);
        let native = run_with_adapters(
            &["-", "--from-project", "native", "--preview"],
            document,
            manifests,
        );
        if installed && manifests.is_empty() {
            assert_eq!(recovery["state"], "matching");
            assert_eq!(read_success(native), preview);
        } else {
            assert_eq!(recovery["state"], "missing");
            assert_eq!(read_failure(native)["code"], "adapter-mismatch");
        }
    }
    assert_eq!(preview["rows"].as_array().unwrap().len(), 3);
    assert_eq!(preview["activities"].as_array().unwrap().len(), 2);
    #[cfg(any(feature = "highs", feature = "microlp", feature = "soplex"))]
    {
        let solved = success(&["-", "--from-project", "frozen"], document);
        assert_eq!(solved["revision"], preview["revision"]);
        assert!((solved["cost"].as_f64().unwrap() - 13.).abs() < 1e-8);
        for (id, expected) in [("local", 3.), ("remote", 5.)] {
            let load = solved["activities"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == id)
                .unwrap();
            assert!((load["amount"].as_f64().unwrap() - expected).abs() < 1e-8);
        }
    }
}

fn package(input: &str, revision: &str) -> String {
    let out = run_with_adapters(
        &[
            "-",
            "--loader",
            "twin-mill",
            "--pack",
            "--expect-revision",
            revision,
        ],
        Some(input),
        &[ADAPTER],
    );
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn portable_replay_survives_a_missing_or_broken_installation() {
    // Include a BOM, CRLF, a wide integer and a final tab without a newline.
    let source = format!(
        "\u{feff}\r\n{}\t",
        ORDER.trim().replace("null", "9007199254740993")
    );
    let preview = read_success(run_with_adapters(
        &["-", "--loader", "twin-mill", "--preview"],
        Some(&source),
        &[ADAPTER],
    ));
    let revision = preview["revision"].as_str().unwrap();
    let packed = package(&source, revision);
    let call = |args: &[&str], paths: &[&str]| run_with_adapters(args, Some(&packed), paths);
    let recovery = read_success(call(&["-", "--unpack", "recovery"], &[ADAPTER]));
    assert_eq!(recovery["loader"], "twin-mill");
    assert_eq!(recovery["state"], "matching");
    assert!(recovery["adapter_revision"].is_string());
    assert_eq!(recovery["revision"], revision);
    assert_eq!(recovery["source"], source);
    let raw = call(&["-", "--unpack", "source"], BROKEN);
    assert!(raw.status.success(), "{raw:?}");
    assert_eq!(raw.stdout, source.as_bytes());
    let catalog = read_success(call(&["-", "--unpack", "catalog"], BROKEN));
    assert_eq!(
        catalog,
        serde_json::from_str::<Value>(recovery["catalog"].as_str().unwrap()).unwrap()
    );
    assert_eq!(catalog["activities"], preview["activities"]);
    for paths in [&[][..], BROKEN] {
        let info = read_success(call(&["-", "--unpack", "recovery"], paths));
        assert_eq!(info["state"], "missing");
        assert_eq!(info["source"], source);
        assert_eq!(
            read_failure(call(&["-", "--from-project", "native", "--preview"], paths))["code"],
            "adapter-mismatch"
        );
    }
    let frozen = ["-", "--from-project", "frozen", "--preview"];
    assert_eq!(read_success(call(&frozen, BROKEN)), preview);
    let native = [
        "-",
        "--from-project",
        "native",
        "--preview",
        "--expect-revision",
        revision,
    ];
    assert_eq!(read_success(call(&native, &[ADAPTER])), preview);
    assert_eq!(
        read_failure(call(
            &[
                "-",
                "--from-project",
                "native",
                "--expect-revision",
                "other"
            ],
            &[ADAPTER]
        ))["code"],
        "stale-preview"
    );
    #[cfg(any(feature = "highs", feature = "microlp", feature = "soplex"))]
    {
        let solved = read_success(call(&["-", "--from-project", "frozen"], BROKEN));
        let exported = read_success(call(
            &["-", "--from-project", "native", "--export"],
            &[ADAPTER],
        ));
        assert!(
            (exported["points"].as_f64().unwrap() - solved["cost"].as_f64().unwrap()).abs() < 1e-7
        );
        assert_eq!(exported["notes"]["owner"].as_i64(), Some(9007199254740993));
    }
    #[cfg(feature = "highs")]
    {
        let generated = read_success(call(
            &["-", "--from-project", "frozen", "--column-generation"],
            BROKEN,
        ));
        assert_eq!(generated["method"], "column-generation");
        assert_eq!(generated["revision"], revision);
    }
}

#[test]
fn replacing_only_the_script_blocks_native_replay_but_keeps_the_original_data() {
    let preview = read_success(run_with_adapters(
        &["-", "--loader", "twin-mill", "--preview"],
        Some(ORDER),
        &[ADAPTER],
    ));
    let packed = package(ORDER, preview["revision"].as_str().unwrap());
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("metatorio-replay-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let file = dir.join("order.mactivity");
    let manifest = dir.join("adapter.json");
    let script = dir.join("mill.lua");
    let example = dir.join("order.json");
    fs::write(&file, &packed).unwrap();
    fs::copy(ADAPTER, &manifest).unwrap();
    fs::write(&example, ORDER).unwrap();
    // This adapter can be registered, but an attempt to run it would fail.
    fs::write(&script, "error('must not execute during recovery')").unwrap();
    let call = |args: &[&str]| {
        let mut command = vec![file.to_str().unwrap()];
        command.extend_from_slice(args);
        run_with_adapters(&command, None, &[manifest.to_str().unwrap()])
    };
    let recovery = read_success(call(&["--unpack", "recovery"]));
    assert_eq!(recovery["state"], "changed");
    assert_eq!(recovery["source"], ORDER);
    let err = read_failure(call(&["--from-project", "native", "--preview"]));
    assert_eq!(err["code"], "adapter-mismatch");
    assert_eq!(err["state"], "changed");
    assert_eq!(
        read_success(call(&["--from-project", "frozen", "--preview"])),
        preview
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), packed);
    for path in [file, manifest, script, example] {
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir(dir).unwrap();
}

#[test]
fn native_catalog_forms_consult_the_registry_but_portable_operations_stay_offline() {
    // Both requests must consult the same registry as discovery, even for
    // "catalog". The portable decoder would instead claim it has no editor.
    for args in [
        &["-", "--fields"][..],
        &["-", "--loader", "catalog", "--set", "rate=3"],
    ] {
        assert_eq!(
            read_failure(run_with_adapters(args, Some(INPUT), BROKEN))["code"],
            "extension-error"
        );
    }

    let frozen = read_success(run_with_adapters(&["-", "--freeze"], Some(INPUT), BROKEN));
    assert_eq!(frozen, success(&["-", "--freeze"], Some(INPUT)));
    let packed = run_with_adapters(&["-", "--pack"], Some(INPUT), BROKEN);
    assert!(packed.status.success(), "{packed:?}");
    let source = std::str::from_utf8(&packed.stdout).unwrap();
    let info = success(&["-", "--unpack", "recovery"], Some(source));
    assert_eq!(info["state"], "matching");
    assert_eq!(info["source"], INPUT);
    let replay = read_success(run_with_adapters(
        &["-", "--from-project", "frozen", "--preview"],
        Some(source),
        BROKEN,
    ));
    assert_eq!(replay["revision"], info["revision"]);
}

#[test]
fn project_replay_requires_fresh_consent_and_cannot_be_redirected() {
    let source = INPUT.replace("\"exact\"", "\"approximate\"");
    let document = success(&["-", "--pack"], Some(&source)).to_string();
    for kind in ["native", "frozen"] {
        assert_eq!(
            failure(&["-", "--from-project", kind], Some(&document))["code"],
            "approximation-not-authorized"
        );
    }
    assert_eq!(
        failure(&["-", "--from-project", "frozen", "--export"], None)["code"],
        "export-unavailable"
    );
    assert_eq!(
        failure(
            &["-", "--pack", "--expect-revision", "other"],
            Some(&source)
        )["code"],
        "stale-preview"
    );
    for options in [
        &["--from-project", "native", "--loader", "catalog"][..],
        &["--from-project", "native", "--set", "/rate=5"],
        &["--from-project", "frozen", "--fields"],
        &["--from-project", "native", "--pack"],
        &["--unpack", "source", "--loader", "catalog"],
        &["--unpack", "catalog", "--from-project", "frozen"],
        &["--pack", "--preview"],
        &["--pack", "--freeze"],
    ] {
        let mut args = vec!["-"];
        args.extend_from_slice(options);
        let out = run(&args, None);
        assert_eq!(out.status.code(), Some(2), "{options:?}: {out:?}");
        assert!(out.stdout.is_empty());
    }
}
