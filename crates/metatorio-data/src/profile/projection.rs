//! Projection is performed once, before any catalog, reachability graph,
//! picker or port metadata can be built. Archive script-only prototypes
//! separately so reopening a dump needs neither the base file nor a VM.
mod materials;

use super::*;
use crate::store::{Column, PrototypeGroup};
use crate::{
    AgriculturalTowerComponent, BeaconComponent, BurnerGeneratorComponent,
    CraftingMachineComponent, LabComponent, MiningDrillComponent, ModuleComponent, PROTOTYPES,
    types::Effect,
};

impl Selection {
    pub(super) fn extended(&self) -> bool {
        !self.recipe_substitutions.is_empty()
            || !self.enabled_recipes.is_empty()
            || !self.disabled_recipes.is_empty()
            || !self.machine_replacements.is_empty()
            || !self.reserved_modules.is_empty()
            || !self.reserved_beacons.is_empty()
            || !self.scripted_beacons.is_empty()
            || self.beacon_channels.is_some()
            || !self.disable_beacons.is_empty()
    }
}

impl<'a> Index<'a> {
    pub(super) fn extend(&mut self, entry: &'a Selection) -> Result<(), String> {
        let limits = &mut self.restrictions;
        if let Some(policy) = &entry.beacon_channels {
            policy.validate()?;
            limits.channels.push(policy.clone());
        }
        for name in &entry.disable_beacons {
            named("停用插件塔的设备", name)?;
            if !self.disable_beacons.insert(name) {
                return Err(format!("设备 {name} 有重复的插件塔接收限制"));
            }
        }
        for (title, entries, keys) in [
            ("配方解锁", &entry.enabled_recipes, &mut self.enabled),
            (
                "配方禁用",
                &entry.disabled_recipes,
                &mut limits.disabled_recipes,
            ),
            (
                "脚本专用插件",
                &entry.reserved_modules,
                &mut limits.reserved_modules,
            ),
            (
                "脚本专用插件塔",
                &entry.reserved_beacons,
                &mut limits.reserved_beacons,
            ),
        ] {
            for name in entries {
                named(title, name)?;
                if !keys.insert(name.clone()) {
                    return Err(format!("{title} {name} 重复声明"));
                }
            }
        }
        for Replacement { from, to } in &entry.machine_replacements {
            named("原设备", from)?;
            named("目标设备", to)?;
            if limits
                .machine_replacements
                .insert(from.clone(), to.clone())
                .is_some()
            {
                return Err(format!("设备 {from} 有多个替换声明"));
            }
        }
        for source in &entry.scripted_beacons {
            named("被作用的设备", &source.machine)?;
            if self.beacons.insert(&source.machine, source).is_some() {
                return Err(format!(
                    "不支持设备 {} 同时受到多个脚本塔的作用",
                    source.machine
                ));
            }
        }
        Ok(())
    }

    pub(super) fn retired_recipes(&self) -> impl Iterator<Item = &String> {
        self.replacements
            .keys()
            .chain(&self.restrictions.disabled_recipes)
    }

    pub(super) fn check(&self) -> Result<(), String> {
        let limits = &self.restrictions;
        for (kind, map) in [
            ("配方", &self.replacements),
            ("设备", &limits.machine_replacements),
        ] {
            for (from, to) in map {
                if map.contains_key(to) {
                    return Err(format!(
                        "{kind} {from} → {to} 涉及自引用、链或环，请提供最终替换目标"
                    ));
                }
            }
        }
        for (from, to) in &self.replacements {
            if limits.disabled_recipes.contains(from) || limits.disabled_recipes.contains(to) {
                return Err(format!("配方 {from} → {to} 与禁用声明冲突"));
            }
        }
        for name in self.retired_recipes() {
            if self.enabled.contains(name) {
                return Err(format!("配方 {name} 同时被启用和退役"));
            }
        }
        for source in self.beacons.values() {
            if self.disable_beacons.contains(source.machine.as_str()) {
                return Err(format!(
                    "设备 {} 同时停用插件塔并声明了脚本塔",
                    source.machine
                ));
            }
            if !limits.reserved_beacons.contains(&source.beacon)
                || !limits.reserved_modules.contains(&source.module)
            {
                return Err(format!(
                    "{} 的脚本塔及其插件必须声明为脚本专用",
                    source.machine
                ));
            }
        }
        Ok(())
    }

    pub(super) fn project(&self, dump: &mut Value) -> Result<Value, String> {
        let limits = &self.restrictions;
        // Expansion, pricing and beacon selection all read this receiver flag.
        for &name in &self.disable_beacons {
            let kind = receiver_type(dump, name)?;
            let receiver = object(&mut dump[kind][name], "effect_receiver")?;
            receiver["uses_beacon_effects"] = false.into();
        }
        let mut archive = Value::Object(Map::new());
        let mut take = |kind: &str, name: &str| -> Result<(), String> {
            let old = dump
                .get_mut(kind)
                .and_then(Value::as_object_mut)
                .and_then(|entries| entries.remove(name))
                .filter(Value::is_object)
                .ok_or_else(|| format!("找不到 {kind} 原型 {name}"))?;
            archive[kind][name] = old;
            Ok(())
        };
        for name in &limits.reserved_modules {
            take("module", name)?;
        }
        for name in &limits.reserved_beacons {
            take("beacon", name)?;
        }
        for (from, to) in &limits.machine_replacements {
            let kind = machine(dump, from)?;
            if machine(dump, to)? != kind {
                return Err(format!("暂不支持跨类型设备替换 {from} → {to}"));
            }
            let old = dump[kind].as_object_mut().unwrap().remove(from).unwrap();
            archive[kind][from] = old;
        }
        // The building item retains its original cost, weight and name.
        // Only its resulting entity changes. Use the generated inheritance
        // table so this also works with items of a derived prototype type.
        if !limits.machine_replacements.is_empty() {
            for kind in PrototypeGroup::Item.classes() {
                if let Some(items) = dump.get_mut(kind).and_then(Value::as_object_mut) {
                    for (item, prototype) in items {
                        if let Some(old) = prototype["place_result"].as_str()
                            && let Some(new) = limits.machine_replacements.get(old)
                        {
                            archive["placements"][kind][item] = old.into();
                            prototype["place_result"] = new.as_str().into();
                        }
                    }
                }
            }
        }
        Ok(archive)
    }

    pub(super) fn read_archive(
        &self,
        dump: &Value,
    ) -> Result<BTreeMap<String, ModuleComponent>, String> {
        let archive = &dump[KEY]["archive"];
        let limits = &self.restrictions;
        for policy in &limits.channels {
            policy.verify_prototypes(dump, archive)?;
        }
        for &name in &self.disable_beacons {
            let source = if limits.machine_replacements.contains_key(name) {
                archive
            } else {
                dump
            };
            let kind = receiver_type(source, name)?;
            if source[kind][name]["effect_receiver"]["uses_beacon_effects"] != false {
                return Err(format!("设备 {name} 的插件塔接收限制未生效"));
            }
        }
        if !limits.reserved_modules.is_empty() {
            materials::check(dump, &limits.reserved_modules)?;
        }
        let mut count = 0;
        for (kind, entries) in archive.as_object().ok_or("缺少脚本原型归档")? {
            if kind == "placements" {
                continue;
            }
            let entries = entries.as_object().ok_or("无效的脚本原型归档")?;
            let equipment = classes(replaceable).any(|class| class == kind);
            for (name, proto) in entries {
                count += 1;
                let owned = match kind.as_str() {
                    "module" => limits.reserved_modules.contains(name) && proto["hidden"] == true,
                    "beacon" => limits.reserved_beacons.contains(name) && proto["hidden"] == true,
                    _ => equipment && limits.machine_replacements.contains_key(name),
                };
                if !owned
                    || !proto.is_object()
                    || dump[kind].get(name).is_some()
                    || proto.get("name").is_some_and(|v| v != name)
                    || proto.get("type").is_some_and(|v| v != kind)
                {
                    return Err(format!("脚本专用或退役原型归档与规则不符 {kind}/{name}"));
                }
            }
        }
        if count
            != limits.machine_replacements.len()
                + limits.reserved_modules.len()
                + limits.reserved_beacons.len()
        {
            return Err("设备或脚本原型归档数量与规则不符".into());
        }
        // PrototypeStore groups all subtypes with one shared namespace.
        // An item may legitimately have the same name as a replaced entity.
        // A second item with the name of a reserved module may not survive.
        for spec in PROTOTYPES {
            let kind = spec.name;
            let Some(entries) = dump[kind].as_object() else {
                continue;
            };
            let conflict = match spec.group {
                PrototypeGroup::Item => limits
                    .reserved_modules
                    .iter()
                    .find(|n| entries.contains_key(*n)),
                PrototypeGroup::Entity => limits
                    .reserved_beacons
                    .iter()
                    .chain(limits.machine_replacements.keys())
                    .find(|n| entries.contains_key(*n)),
                _ => None,
            };
            if let Some(name) = conflict {
                return Err(format!("退役名称仍存在于目录 {kind}/{name}"));
            }
        }
        for (from, to) in &limits.machine_replacements {
            if machine(archive, from)? != machine(dump, to)? {
                return Err(format!("无效的设备替换 {from} → {to}"));
            }
        }
        if !limits.machine_replacements.is_empty() || !limits.reserved_beacons.is_empty() {
            for kind in PrototypeGroup::Item.classes() {
                for (item, proto) in dump[kind].as_object().into_iter().flatten() {
                    if let Some(name) = proto["place_result"].as_str()
                        && (limits.machine_replacements.contains_key(name)
                            || limits.reserved_beacons.contains(name))
                    {
                        return Err(format!("物品 {item} 仍可放置失效设备 {name}"));
                    }
                }
            }
        }
        if let Some(placements) = archive.get("placements") {
            for (kind, items) in placements.as_object().ok_or("放置记录需要对象")? {
                if !PrototypeGroup::Item.classes().any(|ty| ty == kind) {
                    return Err(format!("不支持的放置物品类型 {kind}"));
                }
                for (item, old) in items.as_object().ok_or("放置物品需要对象")? {
                    let new = old
                        .as_str()
                        .and_then(|s| limits.machine_replacements.get(s));
                    if !new.is_some_and(|s| dump[kind][item]["place_result"] == *s) {
                        return Err(format!("物品 {item} 的放置实体与设备替换不一致"));
                    }
                }
            }
        }
        self.beacons
            .values()
            .map(|source| {
                let kind = entity_type(dump, &source.machine, "脚本塔接收设备", scripted_receiver)?;
                source.check_coverage(archive, &dump[kind][&source.machine])?;
                let module = source.resolve(archive)?;
                Ok((source.machine.clone(), module))
            })
            .collect()
    }
}

// Projection precedes catalog loading. Use the same inherited components
// the loader will attach, without decoding a second copy of each machine.
fn classes(supports: fn(&Column) -> bool) -> impl Iterator<Item = &'static str> {
    PROTOTYPES
        .iter()
        .filter(move |s| s.group == PrototypeGroup::Entity && s.columns.iter().any(supports))
        .map(|s| s.name)
}

fn entity_type(
    dump: &Value,
    name: &str,
    role: &str,
    supports: fn(&Column) -> bool,
) -> Result<&'static str, String> {
    let mut found = classes(supports).filter(|&kind| dump[kind][name].is_object());
    let kind = found.next().ok_or_else(|| format!("找不到{role} {name}"))?;
    if found.next().is_some() {
        return Err(format!("{role} {name} 存在同名冲突"));
    }
    Ok(kind)
}

fn replaceable(column: &Column) -> bool {
    column.is::<CraftingMachineComponent>() || column.is::<BurnerGeneratorComponent>()
}

fn machine(dump: &Value, name: &str) -> Result<&'static str, String> {
    entity_type(dump, name, "支持替换的设备", replaceable)
}

pub(super) fn crafting_type(dump: &Value, name: &str) -> Result<&'static str, String> {
    entity_type(
        dump,
        name,
        "制造设备",
        Column::is::<CraftingMachineComponent>,
    )
}

// Only these operations expand a machine loadout. A global reception
// restriction can also target labs and farms without modeling their rates.
fn scripted_receiver(column: &Column) -> bool {
    column.is::<CraftingMachineComponent>() || column.is::<MiningDrillComponent>()
}

pub(super) fn receiver_type(dump: &Value, name: &str) -> Result<&'static str, String> {
    entity_type(dump, name, "插件塔接收设备", |column| {
        scripted_receiver(column)
            || column.is::<LabComponent>()
            || column.is::<AgriculturalTowerComponent>()
    })
}

impl ScriptedBeacon {
    fn check_coverage(&self, archive: &Value, receiver: &Value) -> Result<(), String> {
        // This primitive models a centered private transmitter. A transmitter
        // that could reach beyond the receiver needs a layout-dependent model.
        type Bounds = ((f64, f64), (f64, f64));
        let tower = &archive["beacon"][&self.beacon];
        let Some(range) = tower.get("supply_area_distance") else {
            // A virtual source without a physical footprint is private.
            if tower.get("collision_box").is_some() {
                return Err(format!("脚本塔 {} 缺少覆盖距离", self.beacon));
            }
            return Ok(());
        };
        let distance = range
            .as_f64()
            .ok_or_else(|| format!("脚本塔 {} 覆盖距离无效", self.beacon))?;
        let bounds =
            |proto: &Value| serde_json::from_value::<Bounds>(proto["collision_box"].clone()).ok();
        let Some(((x0, y0), (x1, y1))) = bounds(receiver) else {
            return Err(format!(
                "缺少 {} 的碰撞范围，无法确认脚本塔覆盖",
                self.machine
            ));
        };
        let Some(((left, top), (right, bottom))) = bounds(tower) else {
            return Err(format!("缺少脚本塔 {} 的碰撞范围", self.beacon));
        };
        if distance < 0.
            || left > right
            || top > bottom
            || left - distance < x0
            || top - distance < y0
            || right + distance > x1
            || bottom + distance > y1
        {
            return Err(format!(
                "脚本塔 {} 可能影响 {} 之外的设备，无法按单机计算",
                self.beacon, self.machine
            ));
        }
        Ok(())
    }

    fn resolve(&self, archive: &Value) -> Result<ModuleComponent, String> {
        let tower = &archive["beacon"][&self.beacon];
        let module = &archive["module"][&self.module];
        // We account for a free, always-on, normal-quality transmitter.
        // Variable efficiency and placement/energy costs need a different model.
        if tower["module_slots"] != 1
            || tower["energy_source"]["type"] != "void"
            || tower["distribution_effectivity"].as_f64() != Some(1.0)
            || tower.get("profile").is_some_and(|v| {
                v.as_array()
                    .is_none_or(|a| a.iter().any(|x| x.as_f64() != Some(1.0)))
            })
        {
            return Err(format!(
                "脚本塔 {} 必须为单槽、无消耗、恒定 100% 分发",
                self.beacon
            ));
        }
        let raw: ModuleBonuses = serde_json::from_value(module["effect"].clone())
            .map_err(|e| format!("插件 {} 效果无效，{e}", self.module))?;
        let actual = self.observed.as_ref().unwrap_or(&raw);
        for (key, expected, observed) in [
            ("speed", raw.speed, actual.speed),
            ("productivity", raw.productivity, actual.productivity),
            ("pollution", raw.pollution, actual.pollution),
            ("consumption", raw.consumption, actual.consumption),
            ("quality", raw.quality, actual.quality),
        ] {
            // A runtime percentage such as 3.6 may have been assembled by
            // floating-point arithmetic in data.lua (3.6000000000000005).
            if !observed.is_finite()
                || (expected - observed).abs() > 32.0 * f64::EPSILON * expected.abs()
            {
                return Err(format!(
                    "插件 {} 的 {key} 与游戏实际效果不符，原型 {expected}，游戏 {observed}",
                    self.module
                ));
            }
        }
        // Use the same typed tower policy as a player installation. The
        // broadcast may still be rejected by a receiving recipe later.
        let tower: BeaconComponent = serde_json::from_value(tower.clone())
            .map_err(|e| format!("脚本塔 {} 原型无效，{e}", self.beacon))?;
        let mut module: ModuleComponent = serde_json::from_value(module.clone())
            .map_err(|e| format!("脚本插件 {} 原型无效，{e}", self.module))?;
        if !module.fits(
            tower.allowed_module_categories(),
            tower.allowed_effects(),
            None,
        ) {
            return Err(format!("脚本塔 {} 不接受插件 {}", self.beacon, self.module));
        }
        module.effect = Effect {
            consumption: actual.consumption,
            pollution: actual.pollution,
            productivity: actual.productivity,
            speed: actual.speed,
            quality: actual.quality,
        };
        Ok(module)
    }
}
