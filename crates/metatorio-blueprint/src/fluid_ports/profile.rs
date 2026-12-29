//! Retain a cheap handle to the exact rules used at import. No second copy
//! of replacements, hidden categories or scripted receiver policy.
pub(super) mod channels;

use super::FluidPortRegistry;
use crate::{extract::FactoryPlan, schema::Blueprint};
use channels::ChannelLayout;
use metatorio_data::store::{ForceRules, PrototypeGroup as Group, PrototypeStore, Retired};

struct Usage<'a>(&'a PrototypeStore);

impl Usage<'_> {
    fn recipe(&self, id: &str) -> Result<(), String> {
        if let Some(new) = self.0.recipe_replacement(id) {
            return Err(format!(
                "配方「{id}」已被「{new}」替换，请重新求解并生成蓝图。"
            ));
        }
        if self.0.retired(Group::Recipe, id) == Some(Retired::Disabled) {
            return Err(format!("当前规则已禁用配方「{id}」。"));
        }
        Ok(())
    }

    fn entity(&self, id: &str) -> Result<(), String> {
        if let Some(new) = self.0.replacement(Group::Entity, id) {
            return Err(format!(
                "设备「{id}」已被「{new}」替换，请重新求解并生成蓝图。"
            ));
        }
        if self.0.retired(Group::Entity, id) == Some(Retired::ScriptOnly) {
            return Err(format!("插件塔「{id}」由脚本管理，不能写入蓝图。"));
        }
        let invalid = self
            .0
            .entity(id)
            .and_then(|record| record.component::<metatorio_data::AssemblingMachineComponent>())
            .map(|m| m.fixed_recipe.as_str())
            .filter(|name| self.0.recipe_retired(name));
        if let Some(fixed) = invalid {
            self.recipe(fixed)
                .map_err(|e| format!("设备「{id}」的固定配方失效。{e}"))?;
        }
        Ok(())
    }

    fn item(&self, id: &str) -> Result<(), String> {
        if self.0.retired(Group::Item, id) == Some(Retired::ScriptOnly) {
            return Err(format!("插件「{id}」由脚本管理，不能写入蓝图。"));
        }
        Ok(())
    }

    fn material(&self, key: &str) -> Result<(), String> {
        // Production rows encode an item with its optional @quality suffix.
        self.item(crate::extract::item_parts(key).0)
    }
}

impl FluidPortRegistry {
    pub(crate) fn channel_layout(&self) -> Option<(ForceRules<'_>, &ChannelLayout)> {
        Some((
            self.catalog.as_ref()?.restrictions()?,
            self.channels.as_deref()?,
        ))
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
        // Prefer the live rules for precise diagnostics on a stale view.
        // check_profile also rejects the identity mismatch itself.
        let Some(store) = store
            .filter(|s| s.profile_id().is_some())
            .or(self.catalog.as_ref().filter(|s| s.profile_id().is_some()))
        else {
            return Ok(());
        };
        let p = Usage(store);
        let check_materials = store.has_scripted_modules();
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
                p.recipe(&branch.recipe)?;
                for mode in &branch.furnace_modes {
                    p.recipe(&mode.recipe)?;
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
