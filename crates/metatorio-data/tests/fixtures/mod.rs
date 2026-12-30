use serde_json::Value;
use std::sync::LazyLock;

pub static FIXTURE: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("prototypes-fixture.json")).expect("原型样本解析失败")
});
