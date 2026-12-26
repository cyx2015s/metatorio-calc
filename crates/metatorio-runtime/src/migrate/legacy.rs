//! Validate the old egui envelope before projecting it onto an AppDocument.
//! Check the shapes that migration would otherwise normalize into defaults.
//! Fields copied verbatim also go through the current typed document reader.
use super::{dualvar_of, quality_name};
use metatorio_core::energy::{fluid_energy_bounds, integer_temperature_range};
use metatorio_data::{
    BoilerComponent, CraftingMachineComponent, FluidComponent, MiningDrillComponent,
    ReactorComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::EnergySource,
};
use serde_json::{Value, json};

fn fields(v: &Value, allowed: &[&str]) -> Result<(), String> {
    let obj = v.as_object().ok_or("应为对象")?;
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{key} 是未知字段，无法保证保留其约束"));
        }
    }
    Ok(())
}

fn list<'a>(v: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match v.get(key) {
        None => Ok(&[]),
        Some(Value::Array(values)) => Ok(values),
        Some(_) => Err(format!("{key} 应为数组")),
    }
}

pub(super) fn project(v: &Value) -> Result<(), String> {
    fields(v, &["proj", "name", "factories"])?;
    if v.get("name").is_some_and(|n| !n.is_string()) {
        return Err("name 应为项目名称".into());
    }
    let settings = &v["proj"];
    fields(
        settings,
        &[
            "time_scale",
            "tech_milestones",
            "recipe_productivity",
            "ignore_productivity",
            "mining_productivity",
            "all_accessible",
        ],
    )
    .map_err(|e| format!("proj.{e}"))?;
    for (index, pair) in list(settings, "tech_milestones")
        .map_err(|e| format!("proj.{e}"))?
        .iter()
        .enumerate()
    {
        if !matches!(
            pair.as_array().map(Vec::as_slice),
            Some([Value::String(_), Value::Bool(_)])
        ) {
            return Err(format!(
                "proj.tech_milestones.{index} 应为 [名称, 是否解锁]"
            ));
        }
    }
    if settings
        .get("recipe_productivity")
        .is_some_and(|x| !x.is_object())
    {
        return Err("proj.recipe_productivity 应为配方到产能的映射".into());
    }
    Ok(())
}

pub(super) fn factory(v: &Value) -> Result<(), String> {
    fields(
        v,
        &[
            "factory",
            "name",
            "target",
            "target_group",
            "external",
            "mechanics",
            "strict_source",
            "strict_sink",
            // Ordering indices, and computed caches written by early releases.
            "instances",
            "solution",
            "total_flow",
            "total_flow_sorted_keys",
        ],
    )?;
    if let Some(env) = v.get("factory") {
        fields(env, &["planet", "surface", "major_quality", "debug"])
            .map_err(|e| format!("factory.{e}"))?;
        if env
            .get("major_quality")
            .is_some_and(|q| q.as_u64().is_none_or(|i| i > u64::from(u8::MAX)))
        {
            return Err("factory.major_quality 应为品质下标".into());
        }
    }
    for (i, pair) in list(v, "instances")?.iter().enumerate() {
        let indices = pair.as_array().map(Vec::as_slice);
        if !matches!(indices, Some([a, b]) if a.is_u64() && b.is_u64()) {
            return Err(format!("instances.{i} 应为 [机制下标, 实例下标]"));
        }
    }
    Ok(())
}

pub(super) fn flows(
    v: &Value,
    key: &str,
    amount: &str,
    q: &[String],
) -> Result<Vec<Value>, String> {
    // Before TargetSpecVec, a map was serializable for unit variants such
    // as Electricity. Losing these terms would change the equation.
    if key == "coefficients"
        && let Some(map) = v.get(key).and_then(Value::as_object)
    {
        return Ok(map
            .iter()
            .enumerate()
            .map(|(i, (name, value))| json!({"id":i,"flow":name,(amount):value}))
            .collect());
    }
    list(v, key)?
        .iter()
        .enumerate()
        .map(|(i, pair)| {
            let Some([flow, n]) = pair.as_array().map(Vec::as_slice) else {
                return Err(format!("{key}.{i} 应为 [流, 数值]"));
            };
            if !n.is_number() {
                return Err(format!("{key}.{i}.1 应为数值"));
            }
            if let Some(tags) = flow.as_object() {
                let Some((tag, data)) = tags.iter().next().filter(|_| tags.len() == 1) else {
                    return Err(format!("{key}.{i}.0 只能有一个流类型"));
                };
                let allowed: &[&str] = match tag.as_str() {
                    "Fluid" => &["name", "temperature"],
                    "FluidHeat" | "FluidFuel" => {
                        if !matches!(data["filter"], Value::Null | Value::String(_)) {
                            return Err(format!("{key}.{i}.0.{tag}.filter 应为流体名或 null"));
                        }
                        &["filter"]
                    }
                    "ItemFuel" => {
                        if !data["category"].is_string() {
                            return Err(format!("{key}.{i}.0.ItemFuel.category 应为燃料类别名"));
                        }
                        &["category"]
                    }
                    "Pollution" | "Custom" => &["name"],
                    "Item" | "Entity" if data.is_object() => &["id", "quality"],
                    _ => &[],
                };
                if !allowed.is_empty() {
                    fields(data, allowed).map_err(|e| format!("{key}.{i}.0.{tag}.{e}"))?;
                }
            }
            let flow = dualvar_of(flow, q).map_err(|e| format!("{key}.{i}.0.{e}"))?;
            Ok(json!({"id":i,"flow":flow,(amount):n}))
        })
        .collect()
}

pub(super) fn expressions(v: &Value, q: &[String]) -> Result<Vec<Value>, String> {
    list(v, "target_group")?
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let error = |msg| format!("target_group.{i}.{msg}");
            fields(e, &["constant", "coefficients"]).map_err(error)?;
            let terms = flows(e, "coefficients", "coefficient", q).map_err(error)?;
            let constant = e.get("constant").cloned().unwrap_or(json!(1.0));
            Ok(json!({ "id": i, "constant": constant, "terms": terms }))
        })
        .collect()
}

pub(super) fn mechanism(m: &Value) -> Result<(), String> {
    let mut allowed = vec!["type", "instances"];
    let kind = m.get("type").and_then(Value::as_str);
    if matches!(kind, Some("factorio:recipe" | "factorio:mining")) {
        allowed.extend([
            "alternative_count",
            "enumerate_modules",
            "enumerate_beacons",
        ]);
        list(m, "enumerate_modules")?;
        list(m, "enumerate_beacons")?;
    }
    if kind == Some("factorio:recipe") {
        allowed.push("machine_preferences");
        list(m, "machine_preferences")?;
    }
    fields(m, &allowed)
}

// The legacy instances and their typed projection keep the same field names.
// Compare keys before returning the new row instead of maintaining a second
// inventory of supported mechanisms.
pub(super) fn instance(v: &Value, converted: &Value) -> Result<(), String> {
    let obj = v.as_object().ok_or("应为机制对象")?;
    for key in obj.keys() {
        if key == "type" || converted.get(key).is_none() {
            return Err(format!("{key} 是未知机制字段"));
        }
    }
    Ok(())
}

/// In egui the second field was an item quality index or a *locked* fluid
/// temperature. A chemical burner in current projects consumes an interval.
pub(super) fn fuel(
    inst: &Value,
    field: &str,
    q: &[String],
    store: Option<&PrototypeStore>,
) -> Result<Value, String> {
    let raw = &inst["fuel"];
    if raw.is_null() {
        return Ok(Value::Null);
    }
    let Some([Value::String(name), value]) = raw.as_array().map(Vec::as_slice) else {
        return Err("fuel 应为 [燃料名, 品质或温度]".into());
    };
    let n = value
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or("fuel.1 应为整数品质下标或温度")?;
    let id = &inst[field];
    let machine = id
        .get(0)
        .or_else(|| id.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let store = store.ok_or_else(|| format!(
        "fuel：缺少游戏数据，无法区分 {field} {machine} 的 {name} 是流体还是物品，请先载入旧工程对应的游戏数据。"
    ))?;
    let source = store.entity(machine).and_then(|r| {
        r.component::<CraftingMachineComponent>()
            .map(|m| &m.energy_source)
            .or_else(|| {
                r.component::<MiningDrillComponent>()
                    .map(|m| &m.energy_source)
            })
            .or_else(|| r.component::<BoilerComponent>().map(|m| &m.energy_source))
            .or_else(|| r.component::<ReactorComponent>().map(|m| &m.energy_source))
    });
    let liquid = store
        .get(PrototypeGroup::Fluid, name)
        .and_then(|r| r.component::<FluidComponent>());
    if let Some(EnergySource::Fluid(s)) = source {
        if s.burns_fluid() {
            let bounds = liquid
                .and_then(|f| fluid_energy_bounds(s, name, f))
                .and_then(integer_temperature_range);
            if bounds != Some([n; 2]) {
                return Err(format!(
                    "fuel：{machine} 的 {name} 锁定温度为 {n} ℃，当前燃烧入口无法保留这一限制，请先核对游戏数据和燃料。"
                ));
            }
        }
        return Ok(json!({"kind":"fluid","fluid":name,"temperature":n}));
    }
    if !matches!(source, Some(EnergySource::Burner(_))) && liquid.is_some() {
        return Err(format!(
            "fuel：找不到 {field} {machine} 对应的燃料入口，无法核对流体 {name} 的锁定温度，请载入旧工程对应的游戏数据。"
        ));
    }
    let quality = quality_name(q, i64::from(n)).map_err(|e| format!("fuel.1 {e}"))?;
    Ok(json!({"kind":"item","item":{"id":name,"quality":quality}}))
}
