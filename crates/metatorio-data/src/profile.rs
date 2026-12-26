//! A companion mod (or a local experiment) can publish the *resolved*
//! state of a force. Do not try to replay control.lua events, infer an
//! unlock from a technology choice or add together hidden beacons.
//!
//! Keep the base file untouched. The result is a self-contained dump for
//! both PrototypeStore and direct readers such as the blueprint registry.
//! Only intrinsic prototype properties, such as rocket weights, still see
//! retired recipes. Every identity is a real prototype name.

use crate::store::PrototypeStore;
use metatorio_json::json_record;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const KEY: &str = "__metatorio_profile";

/// Existing Metatorio cache key. This is a revision check, not a signature.
pub fn context_id(raw: &[u8]) -> String {
    format!("{:016x}", xxhash_rust::xxh3::xxh3_64(raw))
}

/// Existing test/legacy aliases are not content IDs. Once a caller has a
/// real cache key, never attach a different file by renaming it in memory.
pub fn check_binding(expected: &str, raw: &[u8]) -> Result<(), String> {
    if expected.len() == 16 && expected.bytes().all(|c| c.is_ascii_hexdigit()) {
        let actual = context_id(raw);
        if expected != actual {
            return Err(format!(
                "上下文数据不匹配，需要 {expected}，文件实际为 {actual}"
            ));
        }
    }
    Ok(())
}

json_record! {
    #[derive(Debug, Clone, PartialEq)]
    pub struct Profile {
        pub version: u32,
        pub base_context: String,
        pub save: String,
        pub force: String,
        pub revision: String,
        pub selections: Vec<Selection>,
    }
}

json_record! {
    #[derive(Debug, Clone, PartialEq)]
    pub struct Selection {
        pub source: String,
        pub choice: String,
        #[serde(default)]
        pub recipe_replacements: Vec<Replacement>,
        #[serde(default)]
        pub machine_base_effects: Vec<MachineEffect>,
    }
}

json_record! {
    #[derive(Debug, Clone, PartialEq)]
    pub struct Replacement {
        pub from: String,
        pub to: String,
    }
}

json_record! {
    /// Final effect_receiver.base_effect values, in fractions. Never a
    /// hidden beacon, a relative multiplier or a demand to change geometry.
    #[derive(Debug, Clone, PartialEq)]
    pub struct MachineEffect {
        pub machine: String,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "specified")]
        pub speed: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "specified")]
        pub consumption: Option<f64>,
    }
}

fn specified<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    f64::deserialize(d).map(Some)
}

/// Portable revision of the base context and the companion's resolved
/// choices. Content-addressed cache data still uses the whole dump ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, serde::Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ProfileId([u8; 16]);

pub struct Projection<'a> {
    pub id: ProfileId,
    pub replacements: BTreeMap<String, String>,
    pub retired: &'a Map<String, Value>,
}

#[derive(Default)]
struct Index<'a> {
    replacements: BTreeMap<String, String>,
    effects: BTreeMap<(&'a str, &'static str), f64>,
}

fn named(kind: &str, value: &str) -> Result<(), String> {
    if value.is_empty() || value.trim() != value || value.contains(char::is_control) {
        return Err(format!("无效的{kind} {value:?}"));
    }
    Ok(())
}

impl Profile {
    /// Authors provide a finished selection, not an order-dependent patch
    /// list. Different contributors may own different fields of one machine.
    fn index(&self) -> Result<Index<'_>, String> {
        if self.version != 1 {
            return Err(format!("规则档版本 {} 不受支持，需要版本 1", self.version));
        }
        if self.base_context.len() != 16
            || !self.base_context.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err("规则档缺少有效的原始上下文 ID".into());
        }
        named("存档标识", &self.save)?;
        named("势力", &self.force)?;
        named("采集版本", &self.revision)?;
        if self.selections.is_empty() {
            return Err("规则档没有选择任何效果".into());
        }
        let mut index = Index::default();
        let mut sources = BTreeSet::new();
        for selection in &self.selections {
            named("规则来源", &selection.source)?;
            named("选择", &selection.choice)?;
            if !sources.insert(&selection.source) {
                return Err(format!("规则来源 {} 有多个选择", selection.source));
            }
            if selection.recipe_replacements.is_empty() && selection.machine_base_effects.is_empty()
            {
                return Err(format!("选择 {} 没有可执行的效果", selection.choice));
            }
            for Replacement { from, to } in &selection.recipe_replacements {
                named("原配方", from)?;
                named("目标配方", to)?;
                if index
                    .replacements
                    .insert(from.clone(), to.clone())
                    .is_some()
                {
                    return Err(format!("配方 {from} 有多个替换声明"));
                }
            }
            for effect in &selection.machine_base_effects {
                named("设备名", &effect.machine)?;
                if effect.speed.is_none() && effect.consumption.is_none() {
                    return Err(format!("设备 {} 未声明任何基础效果", effect.machine));
                }
                for (field, value) in [("speed", effect.speed), ("consumption", effect.consumption)]
                {
                    let Some(value) = value else { continue };
                    if !value.is_finite() {
                        return Err(format!("设备 {} 的 {field} 不是有限数", effect.machine));
                    }
                    if index
                        .effects
                        .insert((&effect.machine, field), value)
                        .is_some()
                    {
                        return Err(format!("设备 {} 的 {field} 有多个来源", effect.machine));
                    }
                }
            }
        }
        for (old, target) in &index.replacements {
            if index.replacements.contains_key(target) {
                return Err(format!(
                    "配方 {old} → {target} 涉及自引用、链或环，请提供最终替换目标"
                ));
            }
        }
        Ok(index)
    }

    fn canonicalize(&mut self) {
        self.selections.sort_by(|a, b| a.source.cmp(&b.source));
        for selection in &mut self.selections {
            selection
                .recipe_replacements
                .sort_by(|a, b| a.from.cmp(&b.from));
            selection.machine_base_effects.sort_by(|a, b| {
                (&a.machine, a.speed.is_none()).cmp(&(&b.machine, b.speed.is_none()))
            });
        }
    }
}

fn machine_type(dump: &Value, name: &str) -> Result<&'static str, String> {
    let mut found = ["assembling-machine", "furnace", "rocket-silo"]
        .into_iter()
        .filter(|kind| dump[*kind][name].is_object());
    let kind = found
        .next()
        .ok_or_else(|| format!("找不到制造设备 {name}"))?;
    if found.next().is_some() {
        return Err(format!("设备 {name} 对应多个制造原型"));
    }
    Ok(kind)
}

fn object<'a>(parent: &'a mut Value, name: &str) -> Result<&'a mut Value, String> {
    let entry = parent
        .as_object_mut()
        .ok_or("需要对象")?
        .entry(name)
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        return Err(format!("{name} 不是对象，无法无损应用基础效果"));
    }
    Ok(entry)
}

/// Return the source and choices for an existing materialized context.
/// The source identity is a compatibility guard, not proof of authorship.
pub fn provenance(dump: &Value) -> Result<Option<Profile>, String> {
    let Some(stamp) = dump.get(KEY) else {
        return Ok(None);
    };
    let Some(map) = stamp.as_object() else {
        return Err("规则记录应为对象".into());
    };
    if map.len() != 2 || !map.contains_key("rules") || !map.contains_key("retired") {
        return Err("规则记录必须包含 rules 和 retired".into());
    }
    serde_json::from_value(stamp["rules"].clone())
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Direct readers (e.g. the port registry) must not silently forget a
/// blocked recipe, even if they operate without a typed PrototypeStore.
pub fn read_projection(dump: &Value) -> Result<Option<Projection<'_>>, String> {
    let Some(mut rules) = provenance(dump)? else {
        return Ok(None);
    };
    rules.canonicalize();
    let bytes = serde_json::to_vec(&rules).map_err(|e| e.to_string())?;
    let id = ProfileId(xxhash_rust::xxh3::xxh3_128(&bytes).to_be_bytes());
    let index = rules.index()?;
    let retired = dump[KEY]["retired"]
        .as_object()
        .ok_or("原配方记录必须为对象")?;
    if retired.len() != index.replacements.len() {
        return Err("原配方数量与替换记录不一致".into());
    }
    for (from, to) in &index.replacements {
        if !retired.get(from).is_some_and(Value::is_object)
            || dump["recipe"].get(from).is_some()
            || dump["recipe"][to]["enabled"].as_bool() != Some(true)
        {
            return Err(format!("有效原型与配方替换 {from} → {to} 不一致"));
        }
    }
    for ((name, field), expected) in index.effects {
        let kind = machine_type(dump, name)?;
        if dump[kind][name]["effect_receiver"]["base_effect"][field].as_f64() != Some(expected) {
            return Err(format!("设备 {name} 的基础效果 {field} 与规则记录不一致"));
        }
    }
    Ok(Some(Projection {
        id,
        replacements: index.replacements,
        retired,
    }))
}

/// Validate all contributions before publishing any derived bytes. This
/// materializes a complete new context, never a patch to the current store.
pub fn materialize(raw: &[u8], rules: &str) -> Result<Vec<u8>, String> {
    Ok(prepare(raw, rules)?.raw)
}

/// Return the exact model that was validated so the host need not load
/// the newly serialized dump a second time when registering the context.
pub struct Prepared {
    pub raw: Vec<u8>,
    pub profile: Profile,
    pub store: PrototypeStore,
}

pub fn prepare(raw: &[u8], rules: &str) -> Result<Prepared, String> {
    let json = metatorio_json::parse(rules.strip_prefix('\u{feff}').unwrap_or(rules))
        .map_err(|e| format!("规则档 JSON 无效，{e}"))?;
    let mut profile: Profile = serde_json::from_value(json).map_err(|e| e.to_string())?;
    profile.canonicalize();
    let index = profile.index()?;
    let id = context_id(raw);
    if id != profile.base_context {
        return Err(format!(
            "原始上下文不匹配，规则需要 {}，收到 {id}",
            profile.base_context
        ));
    }
    let mut dump: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    if !dump.is_object() || dump.get(KEY).is_some() {
        return Err("规则档需要原始游戏数据，不能叠加到已生效的快照".into());
    }
    // Normalize before separating active and retired records. Legacy
    // category and probability fields must still feed weight inference.
    if crate::adapt::needs_adaptation(&dump) {
        crate::adapt::normalize_dump(&mut dump);
    }
    let mut retired = Map::new();
    if !index.replacements.is_empty() {
        let recipes = dump["recipe"].as_object_mut().ok_or("原始数据没有配方表")?;
        for (from, to) in index.replacements {
            let old = recipes
                .remove(&from)
                .filter(Value::is_object)
                .ok_or_else(|| format!("找不到原配方 {from}"))?;
            let target = recipes
                .get_mut(&to)
                .and_then(Value::as_object_mut)
                .ok_or_else(|| format!("找不到目标配方 {to}"))?;
            target.insert("enabled".into(), true.into());
            retired.insert(from, old);
        }
    }
    for ((name, field), value) in index.effects {
        let kind = machine_type(&dump, name)?;
        let receiver = object(&mut dump[kind][name], "effect_receiver")?;
        let base = object(receiver, "base_effect")?;
        base[field] = value.into();
    }
    dump[KEY] = serde_json::json!({"rules":profile,"retired":retired});
    // Cargo feature unification may enable preserve_order in one host but
    // not another. Make the derived identity independent of that choice.
    dump.sort_all_objects();
    let store = PrototypeStore::load(&dump).map_err(|e| e.to_string())?;
    let raw = serde_json::to_vec(&dump).map_err(|e| e.to_string())?;
    Ok(Prepared {
        raw,
        profile,
        store,
    })
}
