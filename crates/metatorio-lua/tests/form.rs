use metatorio_lua::form::Program;
use serde_json::json;
use std::fs;

#[test]
fn all_native_sources_obey_lua_integer_limits_without_retyping_strings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transform.json");
    fs::write(
        &path,
        json!({
            "api":1, "kind":"order", "id":"mill", "title":"Mill", "script":"order.lua"
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        dir.path().join("order.lua"),
        r#"
        local order, api = ...
        local fee = api.lookup("order", "fee")
        return api.array(), function(patch)
            return {original=order.id, fee=fee, patch=patch}
        end
    "#,
    )
    .unwrap();
    let program = Program::load(&path, "order").unwrap();
    let evaluate = |id, fee: serde_json::Value, patch| {
        program.evaluate(json!({"id":id}), &|_, _| Ok(fee.clone()), |_| Ok(patch))
    };
    let large = json!(u64::MAX);
    let text = json!(u64::MAX.to_string());
    assert_eq!(
        evaluate(text.clone(), json!(1.5), json!(i64::MAX)).unwrap(),
        json!({"original":text, "fee":1.5, "patch":i64::MAX})
    );
    for result in [
        evaluate(large.clone(), json!(1), json!(0)),
        evaluate(text.clone(), large.clone(), json!(0)),
        evaluate(text, json!(1), large),
    ] {
        assert!(result.unwrap_err().contains("i64"));
    }
}
