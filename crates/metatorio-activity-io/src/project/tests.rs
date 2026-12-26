use super::*;
use crate::{
    Outcome, evaluate,
    loaders::{self, Adapter, Loader},
};
use ecs_app::App;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering::SeqCst},
};

const ID: &str = "metals";
const SOURCE: &str =
    "\u{feff}{\r\n\"author\":\"阿尔法\",\"lot\":9007199254740993,\"meta\":[null,{}]}\n";
const MODEL: &str = r#"{
  "version": 1,
  "model":{"id":"mill","fidelity":"approximate","cost_unit":"cr","assumptions":["no discrete inventory"]},
  "rows":[{"id":"steel","unit":"kg/s","bound":{"equal":6}}],
  "activities":[
    {"id":"a","unit":"mills","cost":3,"terms":[{"row":"steel","rate":3},{"row":"steel","rate":-1}]},
    {"id":"b","unit":"mills","cost":9,"terms":[{"row":"steel","rate":1}]}
  ]
}"#;

fn registry(revision: &[&str], calls: Arc<AtomicUsize>) -> Loaders {
    let loader = Loader::new("Steel", "Steel mill", move |source| {
        calls.fetch_add(1, SeqCst);
        assert!(source.contains("9007199254740993"));
        crate::parse_catalog(MODEL)
    })
    .with_revision(revision);
    let mut app = App::new().add(loaders::install);
    app.provide::<Adapter>(Adapter::new(ID, loader));
    app.try_finish(Loaders::assemble).unwrap()
}

#[test]
fn inspect_is_inert_and_source_and_portable_model_survive_without_code() {
    let calls = Arc::new(AtomicUsize::new(0));
    let loaders = registry(&["ab", "c"], calls.clone());
    let changed = registry(&["a", "bc"], calls.clone());
    let unpinned = registry(&[], calls.clone());
    let file = pack(&loaders, ID, SOURCE, None).unwrap();
    assert_eq!(calls.load(SeqCst), 1);
    for (reg, expected) in [
        (Some(&loaders), ActivityCompatibility::Matching),
        (Some(&changed), ActivityCompatibility::Changed),
        (Some(&unpinned), ActivityCompatibility::Unpinned),
        (None, ActivityCompatibility::Missing),
    ] {
        let doc = read(&file, reg).unwrap();
        assert_eq!(doc.source.as_bytes(), SOURCE.as_bytes());
        assert_eq!(doc.state, expected);
        assert_eq!(doc.loader, ID);
        let report = evaluate(&doc.catalog, Mode::Preview, false).unwrap();
        assert_eq!(report.revision(), doc.revision);
        let Outcome::Preview { activities, .. } = report.outcome() else {
            panic!()
        };
        assert_eq!(activities.len(), 2);
        assert_eq!(activities[0].terms.len(), 1);
        assert_eq!(activities[0].terms[0].rate, 2.);
        assert_eq!(activities[1].id, "b");
        assert_eq!(
            evaluate(&doc.catalog, Mode::Full(None), false)
                .unwrap_err()
                .code,
            "approximation-not-authorized"
        );
    }
    assert_eq!(calls.load(SeqCst), 1);
    let file2 = pack(&unpinned, ID, SOURCE, None).unwrap();
    assert_eq!(
        read(&file2, Some(&loaders)).unwrap().state,
        ActivityCompatibility::Unpinned
    );
    assert_eq!(calls.load(SeqCst), 2);
}

#[test]
fn identities_cover_unselected_columns_raw_text_units_and_adapter_version_separately() {
    let calls = Arc::new(AtomicUsize::new(0));
    let registry = registry(&["v1"], calls.clone());
    let first = pack(&registry, ID, SOURCE, None).unwrap();
    let a = read(&first, None).unwrap();
    let second = pack(
        &registry,
        ID,
        &SOURCE.replace("阿尔法", "Beta"),
        Some(&a.revision),
    )
    .unwrap();
    let b = read(&second, None).unwrap();
    assert_eq!(a.revision, b.revision);
    assert_eq!(a.adapter_revision, b.adapter_revision);
    let parsed = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    assert_ne!(parsed(&first)["checksum"], parsed(&second)["checksum"]);
    let mut corrupted = Vec::new();
    for (name, value) in [
        ("source", json!(b.source)),
        ("loader", json!("another")),
        ("adapter_revision", Value::Null),
        ("revision", json!("wrong")),
        ("version", json!(2)),
        ("script", json!("injected")),
    ] {
        let mut copy = parsed(&first);
        copy[name] = value;
        corrupted.push(copy.to_string());
    }
    for (path, value) in [
        ("/catalog/activities/1/cost", json!(9.1)),
        ("/catalog/rows/0/unit", json!("mol/s")),
        ("/catalog/model/assumptions/0", json!("ignores power")),
        ("/catalog/model/fidelity", json!("exact")),
    ] {
        let mut copy = parsed(&first);
        *copy.pointer_mut(path).unwrap() = value;
        corrupted.push(copy.to_string());
    }
    corrupted.push(first.replacen('{', r#"{"loader":"metals","#, 1));
    corrupted.push(first.replace(r#""cost":9.0"#, r#""cost":7,"cost":9.0"#));
    corrupted.push(first.replace(r#""rate":2.0"#, r#""rate":1e-400"#));
    for bad in corrupted {
        assert_ne!(bad, first);
        assert!(read(&bad, Some(&registry)).is_err(), "{bad}");
    }
    assert_eq!(calls.load(SeqCst), 2);
    assert_eq!(
        pack(&registry, ID, SOURCE, Some("wrong")).unwrap_err().code,
        "stale-preview"
    );
}

#[test]
fn catalog_and_package_keep_the_same_signed_zero_revision() {
    let loaders = Loaders::portable();
    let source = MODEL
        .replace("\"equal\":6", "\"equal\":-0.0")
        .replace("\"cost\":9", "\"cost\":-0.0");
    let report = evaluate(&source, Mode::Preview, false).unwrap();
    let expected = Some(report.revision());
    let write = |kind, text: &str| prepare(&loaders, loaders::DEFAULT_ID, text, expected, kind);
    let catalog = write(ActivityFile::Catalog, &source).unwrap();
    let file = write(ActivityFile::Project, &source).unwrap();
    assert_eq!(catalog, read(&file, None).unwrap().catalog);
    let value: Value = serde_json::from_str(&catalog).unwrap();
    for v in [
        &value["rows"][0]["bound"]["equal"],
        &value["activities"][1]["cost"],
    ] {
        assert_eq!(v.as_f64().unwrap().to_bits(), (-0.0_f64).to_bits());
    }
    assert_eq!(
        evaluate(catalog, Mode::Preview, false).unwrap().revision(),
        report.revision()
    );
    for kind in [ActivityFile::Catalog, ActivityFile::Project] {
        assert_eq!(
            write(kind, &source.replace("-0.0", "0")).unwrap_err().code,
            "stale-preview"
        );
    }
}
