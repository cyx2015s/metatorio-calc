//! 把旧版 metatorio-egui 工程文件转换为新版 AppDocument JSON。
//!
//! 旧工程按机制类型聚合 instances。导入时将每个实例恢复为独立的
//! 有序行，并让当前存档解码器校验其组件，避免在 World 中保留旧结构。
//!
//! 核心差异：
//! - 旧 `IdWithQuality` = `(name, quality_level:u8)`（JSON 数组 `["name",level]`），
//!   新版 `{id, quality}` 且 quality 是**字符串名** → 需按当前上下文品质顺序
//!   把 level 映射为名称。
//! - 工厂主品质与规划模板转换为项目默认值及逐工厂覆盖。
//! - 旧 `DualVar` 的 `FluidHeat/FluidFuel.filter` 是 `Option<String>`、`ItemFuel.category`
//!   是单个字符串 → 新版对应 `filter: String`（空串 = 任意）、`category: Vec<String>`。
//!
//! 直接操作 `serde_json::Value`（不引入强类型变换）。转换按"当前游戏上下文"
//! 的品质顺序进行：level → 品质名。项目绑定到当前激活上下文 id。

use serde_json::{Value, json};

use metatorio_data::store::{PrototypeGroup, PrototypeStore};

mod legacy;

/// 是否是旧版工程文件（有 `proj` + `factories`，无新版 `schema_version`）。
pub fn is_old_project_format(value: &Value) -> bool {
    value.get("proj").is_some()
        && value.get("factories").is_some()
        && value.get("schema_version").is_none()
        && value.get("projects").is_none()
}

/// Schema 1 snapshots predate project-level planning and the typed Fuel.
/// Retire only known empty/default fields. Leave any actual override in
/// place so the regular file reader reports its path instead of losing it.
pub(crate) fn remove_v1_defaults(doc: &mut Value) {
    let empty = |v: &Value| v.as_array().is_some_and(Vec::is_empty);
    let Some(projects) = doc.get_mut("projects").and_then(Value::as_array_mut) else {
        return;
    };
    for project in projects {
        if let Some(settings) = project.get_mut("settings").and_then(Value::as_object_mut) {
            settings.retain(|key, v| {
                !matches!(
                    key.as_str(),
                    "marked_accessible" | "marked_inaccessible" | "tech_milestones"
                ) || !empty(v)
            });
        }
        let Some(factories) = project.get_mut("factories").and_then(Value::as_array_mut) else {
            continue;
        };
        for factory in factories {
            let Some(entries) = factory.get_mut("mechanics").and_then(Value::as_array_mut) else {
                continue;
            };
            for entry in entries.iter_mut().filter_map(Value::as_object_mut) {
                if let Some(fields) = entry.get("planning").and_then(Value::as_object)
                    && fields.iter().all(|(key, v)| match key.as_str() {
                        "alternative_count" => v.as_u64() == Some(1),
                        "machine_preferences" | "enumerate_modules" | "enumerate_beacons" => {
                            empty(v)
                        }
                        _ => false,
                    })
                {
                    entry.remove("planning");
                }
                if let Some(m) = entry.get_mut("mechanic").and_then(Value::as_object_mut) {
                    let boiler = m.get("type").and_then(Value::as_str) == Some("boiler");
                    let burner = boiler
                        || matches!(
                            m.get("type").and_then(Value::as_str),
                            Some("recipe" | "mining")
                        );
                    m.retain(|key, v| {
                        !v.is_null()
                            || !(boiler && key == "mode" || burner && key == "fuel_temperature")
                    });
                }
            }
        }
    }
}

/// 旧版工程文件 → 新版 `AppDocument` JSON。
///
/// `context_id`：要绑定到该项目的上下文缓存 id（当前激活上下文）。
/// `quality_order`：原存档的品质链顺序（下标 → 名称）。未提供时使用游戏数据。
/// 缺少两者只能确定下标 0，不能推断模组的高品质名称。
/// `store`：当前上下文仓库，用于把旧版**扁平的技术里程碑**（混杂物品/科技/
/// 配方/品质/星球名）分类为正确的可达性节点类型（Item/Tech/Recipe/…）。
pub fn migrate_old_project(
    value: &Value,
    context_id: Option<&str>,
    quality_order: &[String],
    store: Option<&PrototypeStore>,
) -> Result<Value, String> {
    let (document, notices) =
        migrate_old_project_with_notices(value, context_id, quality_order, store)?;
    if let Some(notice) = notices.first() {
        return Err(format!(
            "{} 可使用 migrate_old_project_with_notices 读取并检查所有冲突。",
            notice.message
        ));
    }
    serde_json::to_value(document).map_err(|e| e.to_string())
}

/// Convert the egui format once. Keep the first explicit value of each
/// preference as a project default. A factory may override it. Independent
/// recipe/mining templates inside one factory still cannot be represented.
pub fn migrate_old_project_with_notices(
    value: &Value,
    context_id: Option<&str>,
    quality_order: &[String],
    store: Option<&PrototypeStore>,
) -> Result<(crate::AppDocument, Vec<crate::Diagnostic>), String> {
    legacy::project(value).map_err(|error| format!("旧版工程 {error}"))?;
    let proj = value.get("proj").ok_or("旧版工程缺少 proj")?;
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("导入的项目")
        .to_string();
    let factories = value
        .get("factories")
        .and_then(Value::as_array)
        .ok_or("旧版工程缺少 factories")?;

    let quality_order = if quality_order.is_empty() {
        store.map(legacy_quality_order).unwrap_or_default()
    } else {
        quality_order
    };
    let settings = settings_of(proj, store);
    let mut defaults = crate::LocalSettings::default();
    let mut conflicts = Vec::new();
    let mut new_factories = Vec::with_capacity(factories.len());
    for (index, old) in factories.iter().enumerate() {
        let mut factory = factory_of(old, index, quality_order, store)
            .map_err(|error| format!("旧版工程 factories.{index}.{error}"))?;
        let local = planning_of(old, index, quality_order, &mut defaults, &mut conflicts)?;
        if !local.is_empty() {
            factory["overrides"] = json!(local);
        }
        new_factories.push(factory);
    }
    // These are sparse, validated defaults extracted from old templates.
    // Leave absent keys to PlanningPreferences' normal file defaults.
    let mut planning = serde_json::Map::new();
    for field in defaults.iter() {
        planning.insert(
            field.key().name().to_owned(),
            field
                .payload()
                .map_err(|e| format!("旧版规划设置 {}：{e}", field.key().name()))?,
        );
    }
    // Some flow variants already use the current representation and pass
    // through dualvar_of unchanged. Check their fields with the destination
    // decoder, after the legacy reader has handled retired fields and defaults.
    let project: crate::ProjectDocument = metatorio_json::reject_unknown(json!({
            "id": 1,
            "name": name,
            "settings": settings,
            "planning": planning,
            "context_id": context_id,
            "factories": new_factories,
    }))
    .map_err(|e| format!("旧版工程转换失败：{e}"))?;
    let mut document = crate::AppDocument::from_projects(vec![project]);
    document.origin = crate::document::FileOrigin::LEGACY;
    document.migrate_legacy_major_quality();
    Ok((document, conflicts))
}

// ── 项目设置 ──────────────────────────────────────────────────────

fn settings_of(proj: &Value, store: Option<&PrototypeStore>) -> Value {
    let milestones = proj
        .get("tech_milestones")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|pair| {
                    let tech = pair
                        .get(0)
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let unlocked = pair.get(1).and_then(Value::as_bool).unwrap_or(true);
                    json!({ "node": classify_node(&tech, store), "unlocked": unlocked })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let recipe_productivity = proj
        .get("recipe_productivity")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(recipe, value)| json!({ "recipe": recipe, "productivity": value }))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({
        "time_scale": proj.get("time_scale").cloned().unwrap_or(json!("seconds")),
        "milestones": milestones,
        "recipe_productivity": recipe_productivity,
        "infinite_levels": [],
        "ignore_productivity": proj.get("ignore_productivity").cloned().unwrap_or(json!(false)),
        "mining_productivity": proj.get("mining_productivity").cloned().unwrap_or(json!(0.0)),
        "all_accessible": proj.get("all_accessible").cloned().unwrap_or(json!(false)),
        "quality_limit": Value::Null,
        "solver": metatorio_solver::LpSolver::default().as_str(),
    })
}

/// Merge explicit fields only. An absent list and an explicitly empty
/// list are distinct, in particular when factories differ.
fn planning_of(
    old: &Value,
    factory: usize,
    q: &[String],
    defaults: &mut crate::LocalSettings,
    conflicts: &mut Vec<crate::Diagnostic>,
) -> Result<crate::LocalSettings, String> {
    let mut chosen = crate::LocalSettings::default();
    let mut differing = std::collections::BTreeSet::new();
    let groups = old["mechanics"].as_array().into_iter().flatten();
    for (index, m) in groups.enumerate() {
        if !matches!(
            m["type"].as_str(),
            Some("factorio:recipe" | "factorio:mining")
        ) {
            continue;
        }
        for name in [
            "alternative_count",
            "machine_preferences",
            "enumerate_modules",
            "enumerate_beacons",
        ] {
            let Some(raw) = m.get(name) else { continue };
            let value = if name == "alternative_count" {
                raw.clone()
            } else {
                let convert = if name == "enumerate_beacons" {
                    auto_beacon_of
                } else {
                    id_of
                };
                let values = converted_list(m, name, |v| convert(v, q))
                    .map_err(|e| format!("旧版工程 factories.{factory}.mechanics.{index}.{e}"))?;
                Value::Array(values)
            };
            let preference: crate::SettingValue =
                serde_json::from_value(json!({"field":name, "value":value})).map_err(|error| {
                    format!("旧版工程 factories.{factory}.mechanics.{index}.{name}：{error}")
                })?;
            let key = preference.key();
            if let Some(first) = chosen.get(key) {
                if first != &preference {
                    differing.insert(name);
                }
                continue;
            }
            if !defaults.contains(key) {
                defaults.set(preference.clone());
            }
            chosen.set(preference);
        }
    }
    chosen
        .validate()
        .map_err(|e| format!("旧版工程 factories.{factory}：{e}"))?;
    if !differing.is_empty() {
        let fields = differing.into_iter().collect::<Vec<_>>().join("、");
        let name = old["name"].as_str().unwrap_or("");
        conflicts.push(crate::Diagnostic::new(
            "legacy-planning-conflict",
            format!(
                "第 {} 座工厂「{name}」的旧规划模板在 {fields} 上冲突。每项采用本厂首次声明的值。请检查后另存，原文件保留。",
                factory + 1
            ),
        ));
    }
    let mut local = crate::LocalSettings::default();
    for field in chosen.iter() {
        if defaults.get(field.key()) != Some(field) {
            local.set(field.clone());
        }
    }
    Ok(local)
}

// ── 工厂 ──────────────────────────────────────────────────────────

fn factory_of(
    f: &Value,
    idx: usize,
    q: &[String],
    store: Option<&PrototypeStore>,
) -> Result<Value, String> {
    legacy::factory(f)?;
    let factory = f.get("factory").cloned().unwrap_or(json!({}));
    let planet = factory.get("planet").cloned().unwrap_or(Value::Null);
    let surface = factory.get("surface").cloned().unwrap_or(Value::Null);
    let major_quality_level = factory
        .get("major_quality")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let major_quality =
        quality_name(q, major_quality_level).map_err(|e| format!("factory.major_quality {e}"))?;
    let debug = factory.get("debug").cloned().unwrap_or(json!(false));

    let targets = legacy::flows(f, "target", "amount", q)?;
    let target_expressions = legacy::expressions(f, q)?;
    let external_inputs = legacy::flows(f, "external", "penalty", q)?;

    let mut mechanics = Vec::new();
    if let Some(raw) = f.get("mechanics") {
        let arr = raw.as_array().ok_or("mechanics 应为数组")?;
        for (index, m) in arr.iter().enumerate() {
            mechanic_entries(m, q, store, &mut mechanics)
                .map_err(|error| format!("mechanics.{index}.{error}"))?;
        }
    }
    let mechanics = mechanics
        .into_iter()
        .enumerate()
        .map(|(mi, mech)| json!({ "id": mi + 1, "enabled": true, "mechanic": mech }))
        .collect::<Vec<_>>();

    Ok(json!({
        "id": idx + 1,
        "name": f.get("name").cloned().unwrap_or(json!(format!("工厂 {}", idx + 1))),
        "settings": {
            "planet": planet,
            "surface": surface,
            "major_quality": major_quality,
            "debug": debug,
        },
        "targets": targets,
        "target_expressions": target_expressions,
        "external_inputs": external_inputs,
        "mechanics": mechanics,
        "strict_source": f.get("strict_source").cloned().unwrap_or(json!(false)),
        "strict_sink": f.get("strict_sink").cloned().unwrap_or(json!(false)),
    }))
}

// ── 机制（SoA → AoS）─────────────────────────────────────────────

/// 把旧版一个机制对象（内部多条 instances）展开成多条新版机制 JSON。
fn mechanic_entries(
    mechanic: &Value,
    q: &[String],
    store: Option<&PrototypeStore>,
    out: &mut Vec<Value>,
) -> Result<(), String> {
    let instances = mechanic
        .get("instances")
        .and_then(Value::as_array)
        .ok_or("缺少 instances 数组，无法确定机制是否为空")?;
    legacy::mechanism(mechanic)?;
    if instances.is_empty() {
        // 空模板（未配置具体变体）：新版没有对应实体，跳过。
        return Ok(());
    }
    let typ = mechanic
        .get("type")
        .and_then(Value::as_str)
        .ok_or("缺少机制 type")?;
    let new_type = map_mechanic_type(typ).ok_or_else(|| format!("不支持的机制 {typ}"))?;
    if new_type == "fluid-fuel" {
        // The egui instance consumed exactly [temperature, temperature].
        // An unrestricted chemical fuel column would widen the feasible set.
        return Err(
            "instances.0.temperature：旧版液体燃料锁定温度，无法无损迁移到当前的全温区机制".into(),
        );
    }
    for (index, inst) in instances.iter().enumerate() {
        let error = |message| format!("instances.{index}.{message}");
        let fuel = match new_type {
            "recipe" | "mining" => legacy::fuel(inst, "machine", q, store),
            "boiler" | "reactor" => legacy::fuel(inst, new_type, q, store),
            _ => Ok(Value::Null),
        }
        .map_err(error)?;
        let row = mechanic_of(new_type, inst, q, fuel).map_err(error)?;
        legacy::instance(inst, &row).map_err(error)?;
        out.push(row);
    }
    Ok(())
}

fn map_mechanic_type(old: &str) -> Option<&'static str> {
    Some(match old {
        "factorio:recipe" => "recipe",
        "factorio:mining" => "mining",
        "factorio:item-fuel" => "item-fuel",
        "factorio:item-launch" => "item-launch",
        "factorio:generator" => "generator",
        "factorio:boiler" => "boiler",
        "factorio:reactor" => "reactor",
        "factorio:plant" => "plant",
        "factorio:spoil" => "spoil",
        "factorio:fluid-fuel" => "fluid-fuel",
        "factorio:fluid-heat" => "fluid-heat",
        _ => return None,
    })
}

fn mechanic_of(new_type: &str, inst: &Value, q: &[String], fuel: Value) -> Result<Value, String> {
    let id = |key: &str| draft_id(&inst[key], q).map_err(|e| format!("{key}.{e}"));
    Ok(match new_type {
        "recipe" => json!({
            "type": "recipe",
            "recipe": id("recipe")?,
            "machine": id("machine")?,
            "module_config": module_config_of(inst, q)?,
            "fuel": fuel,
        }),
        "mining" => json!({
            "type": "mining",
            "resource": inst.get("resource").cloned().unwrap_or(json!("")),
            "machine": id("machine")?,
            "module_config": module_config_of(inst, q)?,
            "fuel": fuel,
        }),
        "item-fuel" => json!({ "type": "item-fuel", "item": id("item")? }),
        "item-launch" => json!({
            "type": "item-launch",
            "item": id("item")?,
            "weight_mode": inst.get("weight_mode").cloned().unwrap_or(json!(false)),
        }),
        "plant" => json!({ "type": "plant", "seed": id("seed")? }),
        "spoil" => json!({ "type": "spoil", "item": id("item")? }),
        "generator" => json!({
            "type": "generator",
            "generator": id("generator")?,
            "fluid": inst.get("fluid").cloned().unwrap_or(json!("")),
            "temperature": inst.get("temperature").cloned().unwrap_or(json!(0)),
        }),
        "boiler" => json!({
            "type": "boiler",
            "boiler": id("boiler")?,
            "fluid": inst.get("fluid").cloned().unwrap_or(json!("")),
            "temperature": inst.get("temperature").cloned().unwrap_or(json!(0)),
            "fuel": fuel,
        }),
        "reactor" => json!({
            "type": "reactor",
            "reactor": id("reactor")?,
            "neighbours": inst.get("neighbours").cloned().unwrap_or(Value::Null),
            "fuel": fuel,
        }),
        "fluid-heat" => json!({
            "type": "fluid-heat",
            "fluid": inst.get("fluid").cloned().unwrap_or(json!("")),
            "temperature": inst.get("temperature").cloned().unwrap_or(json!(0)),
        }),
        _ => Value::Null,
    })
}

// ── 插件配置 / 插件塔 ───────────────────────────────────────────────

/// Preserve the exact legacy array position in import errors, including
/// empty templates and preferences which do not have a live machine row.
fn converted_list(
    owner: &Value,
    key: &str,
    mut convert: impl FnMut(&Value) -> Result<Value, String>,
) -> Result<Vec<Value>, String> {
    legacy::list(owner, key)?
        .iter()
        .enumerate()
        .map(|(i, value)| convert(value).map_err(|e| format!("{key}.{i}.{e}")))
        .collect()
}

fn module_config_of(owner: &Value, q: &[String]) -> Result<Value, String> {
    let config = &owner["module_config"];
    let error = |e| format!("module_config.{e}");
    if !config.is_null() {
        legacy::fields(config, &["modules", "beacons"]).map_err(error)?;
    }
    let modules = converted_list(config, "modules", |m| id_of(m, q)).map_err(error)?;
    let beacons = converted_list(config, "beacons", |b| beacon_of(b, q)).map_err(error)?;
    Ok(json!({ "modules": modules, "beacons": beacons }))
}

fn beacon_of(v: &Value, q: &[String]) -> Result<Value, String> {
    legacy::fields(v, &["modules", "beacon", "count", "share"])?;
    let modules = converted_list(v, "modules", |m| {
        if !matches!(m.as_array().map(Vec::as_slice), Some([_] | [_, _])) {
            return Err("应为 [插件, 数量]".into());
        }
        let id = id_of(&m[0], q).map_err(|e| format!("0.{e}"))?;
        let count = m.get(1).cloned().unwrap_or(json!(1));
        Ok(json!([id, count]))
    })?;
    let beacon = draft_id(&v["beacon"], q).map_err(|e| format!("beacon.{e}"))?;
    Ok(json!({
        "modules": modules,
        "beacon": beacon,
        "count": v.get("count").cloned().unwrap_or(json!(1)),
        "share": v.get("share").cloned().unwrap_or(json!(1.0)),
    }))
}

fn auto_beacon_of(v: &Value, q: &[String]) -> Result<Value, String> {
    legacy::fields(v, &["module_config"])?;
    Ok(json!({ "module_config": module_config_of(v, q)? }))
}

// ── 通用转换 ──────────────────────────────────────────────────────

/// 旧版"技术里程碑"的节点名可能是物品/科技/配方/实体/品质/星球名（旧版是
/// 扁平列表）。按当前上下文仓库分类为正确的可达性节点（Item/Tech/Recipe/
/// Entity/Quality/Planet）；无法判定时回退 Tech（旧语义）。
fn classify_node(name: &str, store: Option<&PrototypeStore>) -> Value {
    let in_group = |group: PrototypeGroup| store.is_some_and(|s| s.get(group, name).is_some());
    if in_group(PrototypeGroup::Technology) {
        json!({ "Tech": name })
    } else if in_group(PrototypeGroup::Item) {
        json!({ "Item": name })
    } else if in_group(PrototypeGroup::Recipe) {
        json!({ "Recipe": name })
    } else if in_group(PrototypeGroup::Entity) {
        json!({ "Entity": name })
    } else if in_group(PrototypeGroup::Quality) {
        json!({ "Quality": name })
    } else if in_group(PrototypeGroup::Planet) {
        json!({ "Planet": name })
    } else {
        json!({ "Tech": name })
    }
}

/// egui started at normal and appended only prototypes present in the
/// dump. The general catalog can also start elsewhere or expose a final
/// dangling `next` name, neither of which defined a historical grade.
fn legacy_quality_order(store: &PrototypeStore) -> &[String] {
    let order = store.quality_order();
    if order.first().is_none_or(|q| q != "normal") {
        return &[];
    }
    let len = order
        .iter()
        .take_while(|name| store.get(PrototypeGroup::Quality, name).is_some())
        .count();
    &order[..len]
}

/// egui stored an index along the next chain, not the prototype's level.
/// Losing this index changes both production targets and machine grades.
/// Refuse the import before attaching any project or file to the session.
fn quality_name(q: &[String], index: i64) -> Result<&str, String> {
    if index == 0 {
        return Ok("normal");
    }
    let index = u8::try_from(index).map_err(|_| format!("无效的旧版品质下标 {index}"))?;
    q.get(usize::from(index))
        .map(String::as_str)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            let reason = if q.is_empty() {
                "未载入品质链".to_owned()
            } else {
                format!("当前品质链为 {}", q.join(" → "))
            };
            format!("无法确定旧版品质下标 {index} 的名称，{reason}。请载入与旧工程匹配的游戏数据后重新打开。")
        })
}

/// A partially configured instance may omit an ID or leave it null.
/// Flow payloads and list entries, in contrast, always supply a reference.
fn draft_id(v: &Value, q: &[String]) -> Result<Value, String> {
    if v.is_null() {
        return Ok(json!(metatorio_core::IdWithQuality::default()));
    }
    id_of(v, q)
}

/// egui serialized IdWithQuality as a pair. Also keep named qualities
/// verbatim, but never turn a malformed reference into an empty draft.
fn id_of(v: &Value, q: &[String]) -> Result<Value, String> {
    match v {
        Value::Array(arr) => {
            let [Value::String(name), level] = arr.as_slice() else {
                return Err("应为 [名称, 品质下标]".into());
            };
            let index = level.as_i64().ok_or("1 应为整数品质下标")?;
            let quality = quality_name(q, index).map_err(|e| format!("1 {e}"))?;
            Ok(json!({ "id": name, "quality": quality }))
        }
        Value::Object(_) => {
            legacy::fields(v, &["id", "quality"])?;
            Ok(v.clone())
        }
        _ => Err("应为 [名称, 品质下标] 或含有 id 和 quality 的对象".into()),
    }
}

/// 旧 DualVar 的物品和实体带品质下标，流体温度及类别另行转换。
fn dualvar_of(v: &Value, q: &[String]) -> Result<Value, String> {
    let Some((tag, inner)) = v.as_object().and_then(|map| map.iter().next()) else {
        return Ok(v.clone());
    };
    Ok(match tag.as_str() {
        "Item" | "Entity" => {
            let id = id_of(inner, q).map_err(|e| format!("{tag}.{e}"))?;
            json!({ (tag): id })
        }
        "Fluid" => json!({
            "Fluid": {
                "name": inner.get("name").cloned().unwrap_or(json!("")),
                "temperature": inner.get("temperature").cloned()
                    .unwrap_or_else(|| json!([i32::MIN, i32::MAX])),
            }
        }),
        "FluidHeat" | "FluidFuel" => {
            let filter = inner.get("filter").and_then(Value::as_str).unwrap_or("");
            json!({ (tag): { "filter": filter } })
        }
        "ItemFuel" => {
            let category = inner.get("category").and_then(Value::as_str).unwrap_or("");
            json!({ "ItemFuel": { "category": vec![category], "has_burnt_result": false } })
        }
        "Pollution" | "Custom" => {
            json!({ (tag): { "name": inner.get("name").cloned().unwrap_or(json!("")) } })
        }
        _ => v.clone(),
    })
}

#[cfg(test)]
mod legacy_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_modules_use_context_quality_indices_in_machines_and_plans() {
        use metatorio_core::IdWithQuality;
        let config = json!({
            "modules": [["production", 2], ["speed", 0]],
            "beacons": [{
                "beacon": ["tower", 1], "count": 3, "share": 2.5,
                "modules": [[["speed", 4], 2]]
            }]
        });
        let old = json!({"proj":{}, "factories":[{"mechanics":[
            {"type":"factorio:recipe", "instances":[{"module_config":config}],
             "enumerate_beacons":[{"module_config":config}]},
            {"type":"factorio:mining", "instances":[{"module_config":config}]}
        ]}]});
        // The old save used indices along the next chain. The last prototype
        // has level 5 even though it sits at index 4 in a five-quality game.
        let store = PrototypeStore::load(&json!({"quality":{
            "normal":{"next":"polished","level":0},
            "polished":{"next":"refined","level":1},
            "refined":{"next":"epic","level":2},
            "epic":{"next":"perfect","level":3},
            "perfect":{"level":5},
        }}))
        .unwrap();
        let migrated =
            migrate_old_project(&old, Some("ctx"), store.quality_order(), Some(&store)).unwrap();
        let doc: crate::AppDocument = serde_json::from_value(migrated).unwrap();
        let p = &doc.projects[0];
        let machinery = &p.factories().next().unwrap().mechanics;
        let r = machinery[0].mechanic.components();
        let m = machinery[1].mechanic.components();
        assert_eq!(r.kind, crate::MechanicKind::Recipe);
        assert_eq!(m.kind, crate::MechanicKind::Mining);
        for config in [
            r.modules.unwrap(),
            m.modules.unwrap(),
            &p.planning.enumerate_beacons[0].module_config,
        ] {
            assert_eq!(
                config.modules,
                [
                    IdWithQuality::new("production", "refined"),
                    IdWithQuality::new("speed", "normal"),
                ]
            );
            let b = &config.beacons[0];
            assert_eq!(b.beacon, IdWithQuality::new("tower", "polished"));
            assert_eq!(b.modules, [(IdWithQuality::new("speed", "perfect"), 2)]);
            assert_eq!((b.count, b.share), (3, 2.5));
        }
    }

    #[test]
    fn is_old_project_format_checks_expected_keys() {
        assert!(is_old_project_format(&json!({
            "proj": {},
            "factories": []
        })));
        assert!(!is_old_project_format(&json!({
            "schema_version": 2,
            "proj": {},
            "factories": []
        })));
        assert!(!is_old_project_format(&json!({
            "projects": [],
            "proj": {},
            "factories": []
        })));
    }

    #[test]
    fn migrate_old_project_keeps_first_factory_planning_preference() {
        let old = json!({
            "name": "legacy",
            "proj": {},
            "factories": [
                {
                    "name": "f1",
                    "mechanics": [{
                        "type": "factorio:recipe",
                        "alternative_count": 2,
                        "machine_preferences": [["assembling-machine-2", 0]],
                        "enumerate_modules": [["speed-module", 0]],
                        "instances": []
                    }]
                },
                {
                    "name": "f2",
                    "mechanics": [{
                        "type": "factorio:recipe",
                        "alternative_count": 5,
                        "machine_preferences": [["assembling-machine-3", 0]],
                        "enumerate_modules": [["productivity-module", 0]],
                        "instances": []
                    }]
                }
            ]
        });

        let migrated = migrate_old_project(&old, Some("ctx"), &["normal".into()], None).unwrap();
        let planning = &migrated["projects"][0]["planning"];
        assert_eq!(planning["alternative_count"], 2);
        assert_eq!(
            planning["machine_preferences"][0]["id"],
            "assembling-machine-2"
        );
        let app: crate::AppDocument = serde_json::from_value(migrated).unwrap();
        assert!(!app.origin.is_legacy());
        let p = &app.projects[0];
        assert!(p.factories().next().unwrap().overrides.is_empty());
        let state = crate::RuntimeState::new(app.clone()).unwrap();
        let local = state
            .resolved_settings(p.id, Some(p.factories().nth(1).unwrap().id.into()))
            .unwrap();
        assert_eq!(local.planning.alternative_count, Some(5));
        assert_eq!(
            local.planning.machine_preferences[0].id,
            "assembling-machine-3"
        );
        assert_eq!(
            local.planning.enumerate_modules[0].id,
            "productivity-module"
        );
    }

    #[test]
    fn disjoint_legacy_fields_merge_and_only_incompatible_templates_need_review() {
        let old = json!({"proj":{}, "factories":[
            {"name":"first","factory":{"major_quality":1},"mechanics":[
                {"type":"factorio:recipe","instances":[],"alternative_count":2},
                {"type":"factorio:mining","instances":[],"enumerate_modules":[["a",0]]}
            ]},
            {"name":"second","factory":{"major_quality":0},"mechanics":[
                {"type":"factorio:recipe","instances":[],"enumerate_modules":[],"alternative_count":4},
                {"type":"factorio:mining","instances":[],"alternative_count":5}
            ]}
        ]});
        let q = &["normal".into(), "rare".into()];
        let (app, notices) = migrate_old_project_with_notices(&old, None, q, None).unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].code, "legacy-planning-conflict");
        assert!(notices[0].message.contains("second"));
        assert!(notices[0].message.contains("alternative_count"));
        assert!(!notices[0].message.contains("enumerate_modules"));
        assert!(migrate_old_project(&old, None, q, None).is_err());
        let p = &app.projects[0];
        assert_eq!(p.settings.major_quality, "rare");
        assert_eq!(p.planning.enumerate_modules[0].id, "a");
        assert_eq!(p.planning.alternative_count, Some(2));
        let state = crate::RuntimeState::new(app.clone()).unwrap();
        let local = state
            .resolved_settings(p.id, Some(p.factories().nth(1).unwrap().id.into()))
            .unwrap();
        assert_eq!(local.settings.major_quality, "normal");
        assert_eq!(local.planning.alternative_count, Some(4));
        assert!(local.planning.enumerate_modules.is_empty());
        // Notices belong to the legacy input. Saving the converted values
        // writes a current document that must not request migration again.
        assert!(app.origin.is_legacy());
        let encoded = serde_json::to_string(&app).unwrap();
        let reopened = crate::ProjectImport::parse(&encoded)
            .unwrap()
            .into_document()
            .unwrap();
        assert_eq!(reopened, crate::AppDocument::from_projects(app.projects));
    }
}
