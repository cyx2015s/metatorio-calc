//! Independent native reference over the same host contract.
use metatorio_forms::linked::{Compiler, Compilers};
use serde_json::json;

pub(super) fn compilers(version: &str) -> Result<Compilers, String> {
    let route = Compiler::native(
        "route",
        "进料线路",
        version,
        vec![],
        |input, _, resolve| {
            let v = resolve(json!([
                {"id":"belt","label":"参考传送带","value":input["belts"][0]["value"],"options":input["belts"]},
                {"id":"lanes","label":"并行带数","value":1,"min":1,"max":u32::MAX,"unit":"条"}
            ]))?;
            let lanes = v["lanes"].as_u64().ok_or("带数需要整数")?;
            let belt = v["belt"]
                .as_str()
                .ok_or("需要带型")?
                .parse::<i32>()
                .map_err(|e| e.to_string())?;
            Ok(json!({"belt":belt, "lanes":lanes}))
        },
    )?;
    let allowance = Compiler::native(
        "allowance",
        "预留额度",
        version,
        vec!["route/belt".into(), "route/lanes".into()],
        |_, lookup, resolve| {
            let v = resolve(
                json!([{"id":"reserve","label":"预留比例","value":0,"min":0,"max":100,"unit":"%"}]),
            )?;
            let reserve = v["reserve"].as_f64().ok_or("需要预留比例")?;
            let belt = lookup("choice", "route/belt")?;
            let belt = belt.as_str().ok_or("需要带型")?;
            let lanes = lookup("choice", "route/lanes")?
                .as_u64()
                .ok_or("带数需要整数")?;
            let speed = lookup("belt-per-second", belt)?
                .as_f64()
                .ok_or("需要带速")?;
            Ok(json!({
                "maximum_per_second": speed * lanes as f64 * ((100. - reserve) / 100.)
            }))
        },
    )?;
    Compilers::new([allowance, route])
}
