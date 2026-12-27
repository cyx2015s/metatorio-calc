//! Imported blueprints may have neither a production plan nor a typed
//! store. Retain the force's exclusions and the geometry needed to
//! check receiver-local interference when reading the dump.
mod channels;

use super::FluidPortRegistry;
use crate::{extract::FactoryPlan, schema::Blueprint};
use channels::ChannelLayout;
use metatorio_data::profile::{ProfileId, Projection, Restrictions};
use metatorio_data::store::{PrototypeGroup as Group, PrototypeStore, Retired};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub(super) struct PortProfile {
    pub(super) id: ProfileId,
    replacements: BTreeMap<String, String>,
    restrictions: Restrictions,
    invalid_fixed: BTreeMap<String, String>,
    pub(super) scripted_quality: BTreeSet<String>,
    channels: Option<ChannelLayout>,
}

impl PortProfile {
    pub(super) fn new(p: Projection<'_>, dump: &serde_json::Value) -> Self {
        // A machine with a fixed recipe can omit the recipe from its
        // blueprint entirely. Remember only the now impossible pairings.
        let mut invalid_fixed = BTreeMap::new();
        if !p.replacements.is_empty() || !p.restrictions.disabled_recipes.is_empty() {
            for category in ["assembling-machine", "rocket-silo"] {
                for (name, machine) in dump[category].as_object().into_iter().flatten() {
                    if let Some(recipe) = machine["fixed_recipe"].as_str()
                        && (p.replacements.contains_key(recipe)
                            || p.restrictions.disabled_recipes.contains(recipe))
                    {
                        invalid_fixed.insert(name.clone(), recipe.to_owned());
                    }
                }
            }
        }
        // A direct-drop machine can change quality even with empty visible
        // slots. These routings must be safe across all automatic recipes.
        let scripted_quality = p
            .scripted
            .into_iter()
            .filter_map(|(machine, effect)| {
                let proto = ["furnace", "assembling-machine", "rocket-silo"]
                    .into_iter()
                    .find_map(|kind| dump[kind].get(&machine))?;
                (effect.quality > 0.
                    && proto["effect_receiver"]["uses_beacon_effects"] != false
                    && match &proto["allowed_effects"] {
                        serde_json::Value::Array(kinds) => kinds.iter().any(|v| v == "quality"),
                        serde_json::Value::String(kind) => kind == "quality",
                        _ => true,
                    })
                .then_some(machine)
            })
            .collect();
        let channels = p
            .restrictions
            .has_beacon_channels()
            .then(|| ChannelLayout::new(&p.restrictions, dump));
        Self {
            id: p.id,
            replacements: p.replacements,
            restrictions: p.restrictions,
            invalid_fixed,
            scripted_quality,
            channels,
        }
    }
}

// A retained registry can be older than the live store. Report the
// concrete forbidden prototype as well as their identity mismatch.
enum Usage<'a> {
    Live(&'a PrototypeStore),
    Frozen(&'a PortProfile),
}

impl Usage<'_> {
    fn checks_materials(&self) -> bool {
        match self {
            Self::Live(s) => s.has_scripted_modules(),
            Self::Frozen(r) => !r.restrictions.reserved_modules.is_empty(),
        }
    }
    fn recipe(&self, id: &str) -> Result<(), String> {
        let (replacement, disabled) = match self {
            Self::Live(s) => (
                s.recipe_replacement(id),
                s.retired(Group::Recipe, id) == Some(Retired::Disabled),
            ),
            Self::Frozen(r) => (
                r.replacements.get(id).map(String::as_str),
                r.restrictions.disabled_recipes.contains(id),
            ),
        };
        if let Some(new) = replacement {
            return Err(format!(
                "配方「{id}」已被「{new}」替换，请重新求解并生成蓝图。"
            ));
        }
        if disabled {
            return Err(format!("当前规则已禁用配方「{id}」。"));
        }
        Ok(())
    }

    fn entity(&self, id: &str) -> Result<(), String> {
        let (replacement, scripted) = match self {
            Self::Live(s) => (
                s.replacement(Group::Entity, id),
                s.retired(Group::Entity, id) == Some(Retired::ScriptOnly),
            ),
            Self::Frozen(r) => (
                r.restrictions
                    .machine_replacements
                    .get(id)
                    .map(String::as_str),
                r.restrictions.reserved_beacons.contains(id),
            ),
        };
        if let Some(new) = replacement {
            return Err(format!(
                "设备「{id}」已被「{new}」替换，请重新求解并生成蓝图。"
            ));
        }
        if scripted {
            return Err(format!("插件塔「{id}」由脚本管理，不能写入蓝图。"));
        }
        let invalid = match self {
            Self::Frozen(r) => r.invalid_fixed.get(id).map(String::as_str),
            Self::Live(store) => store
                .entity(id)
                .and_then(|record| record.component::<metatorio_data::AssemblingMachineComponent>())
                .map(|m| m.fixed_recipe.as_str())
                .filter(|name| store.recipe_retired(name)),
        };
        if let Some(fixed) = invalid {
            self.recipe(fixed)
                .map_err(|e| format!("设备「{id}」的固定配方失效。{e}"))?;
        }
        Ok(())
    }

    fn item(&self, id: &str) -> Result<(), String> {
        let scripted = match self {
            Self::Live(s) => s.retired(Group::Item, id) == Some(Retired::ScriptOnly),
            Self::Frozen(r) => r.restrictions.reserved_modules.contains(id),
        };
        if scripted {
            return Err(format!("插件「{id}」由脚本管理，不能写入蓝图。"));
        }
        Ok(())
    }

    fn material(&self, key: &str) -> Result<(), String> {
        // Production rows encode an item with its optional @quality suffix.
        self.item(key.split_once('@').map_or(key, |(name, _)| name))
    }
}

impl FluidPortRegistry {
    pub(crate) fn channel_layout(&self) -> Option<(&Restrictions, &ChannelLayout)> {
        let profile = self.profile.as_ref()?.as_deref().ok()?;
        Some((&profile.restrictions, profile.channels.as_ref()?))
    }

    /// An exposure curve is for repetitions of one tower type. Other
    /// combinations are checked on the actual intersecting entities.
    pub(crate) fn receiver_limit_for(&self, machine: &str, tower: &str) -> Option<usize> {
        let limit = self.receiver_limit();
        if let Some((rules, geometry)) = self.channel_layout()
            && geometry.accepts(machine)
            && rules.check_beacon_channels(machine, [(tower, 2)]).is_err()
        {
            return Some(limit.map_or(1, |n| n.min(1)));
        }
        limit
    }

    pub(crate) fn check_profile_usage(
        &self,
        store: Option<&PrototypeStore>,
        bp: &Blueprint,
        plan: Option<&FactoryPlan>,
    ) -> Result<(), String> {
        // An invalid registry is diagnosed by check_profile, even for an
        // empty layout with no prototype references.
        let registry = self.profile.as_ref().and_then(|r| r.as_deref().ok());
        // Use a single source for all name lookups. A different active
        // projection supersedes the old registry, regardless of overlap.
        let Some(p) = store
            .filter(|s| s.profile_id().is_some() && s.profile_id() != registry.map(|r| r.id))
            .map(Usage::Live)
            .or_else(|| registry.map(Usage::Frozen))
        else {
            return Ok(());
        };
        let check_materials = p.checks_materials();
        if let Some(plan) = plan {
            if check_materials {
                for (key, _) in plan
                    .external_items
                    .iter()
                    .chain(&plan.terrain_demand_items)
                    .chain(&plan.inferred_fuels)
                    .chain(&plan.overflow_items)
                    .chain(
                        plan.target_outputs
                            .iter()
                            .filter(|(k, _)| !k.starts_with("fluid:")),
                    )
                {
                    p.material(key)?;
                }
            }
            for branch in &plan.branches {
                // Automatic furnaces need not encode a recipe on the entity.
                if !branch.is_spoil_buffer {
                    p.recipe(&branch.recipe)?;
                    for mode in &branch.furnace_modes {
                        p.recipe(&mode.recipe)?;
                    }
                }
                p.entity(&branch.machine)?;
                if check_materials {
                    for (key, _) in branch.item_inputs.iter().chain(&branch.item_outputs) {
                        p.material(key)?;
                    }
                }
                for (module, _) in &branch.machine_modules {
                    p.item(module)?;
                }
                if let Some(b) = &branch.beacon {
                    p.entity(&b.beacon)?;
                    for (module, _) in &b.modules_per_beacon {
                        p.item(module)?;
                    }
                }
            }
        }
        for e in &bp.entities {
            if let Some(recipe) = &e.recipe {
                p.recipe(recipe)?;
            }
            p.entity(&e.name)?;
            if !check_materials {
                continue;
            }
            for insert in &e.items {
                p.item(&insert.id.name)?;
            }
            for filter in &e.filters {
                p.item(&filter.name)?;
            }
            if let Some(filter) = &e.filter
                && filter.signal_type.as_deref().is_none_or(|t| t == "item")
            {
                p.item(&filter.name)?;
            }
            if e.name == "infinity-chest"
                && let Some(settings) = &e.infinity_settings
                && let Some(filters) = settings["filters"].as_array()
            {
                for filter in filters {
                    if let Some(name) = filter["name"].as_str() {
                        p.item(name)?;
                    }
                }
            }
        }
        Ok(())
    }
}
