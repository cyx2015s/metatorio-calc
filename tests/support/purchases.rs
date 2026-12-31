//! The two purchase orders shipped with the Factorio examples. Both use
//! the same dump. A caller must choose one before it reads or edits a row.
#![allow(dead_code)]

use metatorio_games::Source;
use serde_json::{Value, json};

pub const DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../example/extensions/purchases"
);
pub const ORDERS: &str = include_str!("../../example/extensions/purchases/sample.metatorio");
pub const DUMP: &str = include_str!("../../example/extensions/purchases/dump.json");
pub const DATA: &[u8] = DUMP.as_bytes();
pub const LOCAL: &str = r#"{"scope":{"factory":2}}"#;
pub const ORBIT: &str = r#"{"scope":{"universe":5}}"#;
pub const LOOKUP: &str = r#"{"kind":"item","name":"se-arcosphere"}"#;

pub fn input(document: &str) -> Source<'_> {
    Source {
        document,
        data: Some(DATA),
    }
}

/// The selected addresses need repair. The offline project has its own
/// price collision and an opaque extension that must survive the copy.
pub fn with_offline_project() -> (Value, Value) {
    let mut file: Value = serde_json::from_str(ORDERS).unwrap();
    file["schema_version"] = json!({"game":"factorio","requires":["extension-records"]});
    file["projects"][0]["id"] = json!(u64::MAX);
    file["projects"][0]["factories"][0]["id"] = json!(u64::MAX - 1);
    file["projects"].as_array_mut().unwrap().push(json!({
        "id":50, "name":"另一组原型", "context_id":"offline",
        "inspection_settings":{"example.float@1":"9007199254740993"},
        "factories":[{"id":51, "name":"离线工厂", "external_inputs":[
            {"id":53,"flow":"Electricity","penalty":9},
            {"id":54,"flow":"Electricity","penalty":17}
        ]}]
    }));
    let selection = json!({"project":u64::MAX, "scope":{"factory":u64::MAX-1}});
    (file, selection)
}
