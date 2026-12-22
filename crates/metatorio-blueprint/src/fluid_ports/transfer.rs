//! Inventory roles used by direct-discharge fan-in. A recipe inventory
//! alone is never evidence of a readable, general-purpose buffer.
use super::{CraftingEntity, FluidPortRegistry};
use metatorio_core::{
    NORMAL_QUALITY, accessibility::Accessible, planet::surface_condition_satisfied,
};
use metatorio_data::{
    ContainerComponent, EntityComponent, RecipeComponent, RocketSiloComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::InventoryType,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, Clone)]
pub(crate) struct Catalog {
    pub(crate) inventories: BTreeMap<String, Inventory>,
    // Sorted by level, then ID. A missing or locked tier must not become
    // a usable recipe setting just because it is common in another mod.
    qualities: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Inventory {
    pub(crate) size: (i32, i32),
    cargo: Option<Cargo>,
}

#[derive(Debug, Clone)]
struct Cargo {
    recipe: String,
    fixed_quality: Option<String>,
    ingredients: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Setting<'a> {
    pub(crate) recipe: Option<&'a str>,
    pub(crate) quality: Option<&'a str>,
}

impl Cargo {
    fn load(dump: &Value, proto: &Value) -> Option<Self> {
        // Only the independent, manual space-platform cargo hold. The
        // pre-Space-Age launch slot can have different acceptance rules.
        if proto["launch_to_space_platforms"] != true
            || proto["energy_source"]["type"] != "electric"
            || proto["rocket_parts_required"].as_u64()? == 0
        {
            return None;
        }
        let recipe = proto["fixed_recipe"].as_str()?;
        let raw = &dump["recipe"][recipe];
        if recipe.is_empty() || raw["hidden"] == true {
            return None;
        }
        let mut ingredients = BTreeSet::new();
        for ingredient in raw["ingredients"].as_array()? {
            // Do not silently equate an ingredient's quality to the
            // recipe tier when the prototype shifts or clamps it.
            if ingredient["type"] != "item"
                || ingredient["amount"].as_u64()? == 0
                || ingredient.get("quality_min").is_some()
                || ingredient.get("quality_max").is_some()
                || ingredient.get("quality_change").is_some_and(|v| v != 0)
            {
                return None;
            }
            ingredients.insert(ingredient["name"].as_str()?.to_owned());
        }
        let fixed_quality = match proto.get("fixed_quality") {
            Some(v) => Some(v.as_str()?.to_owned()),
            None => None,
        };
        (!ingredients.is_empty()).then(|| Self {
            recipe: recipe.to_owned(),
            fixed_quality,
            ingredients,
        })
    }
}

impl Catalog {
    pub(super) fn load(dump: &Value) -> Self {
        let mut tiers: Vec<_> = dump["quality"]
            .as_object()
            .into_iter()
            .flat_map(|t| t.iter())
            .filter(|(_, v)| v["hidden"] != true)
            .filter_map(|(n, v)| Some((v["level"].as_u64()?, n.clone())))
            .collect();
        tiers.sort();
        let mut inventories = BTreeMap::new();
        let mut visible = BTreeSet::new();
        for &(kind, components) in metatorio_data::COMPONENT_LIST {
            if components.contains(&"ItemComponent")
                && let Some(items) = dump[kind].as_object()
            {
                visible.extend(
                    items
                        .values()
                        .filter(|v| v["hidden"] != true)
                        .filter_map(|v| v["place_result"].as_str()),
                );
            }
        }
        for kind in ["container", "rocket-silo"] {
            for (name, proto) in dump[kind].as_object().into_iter().flatten() {
                if !visible.contains(name.as_str())
                    || proto["hidden"] == true
                    || proto["flags"].as_array().is_some_and(|flags| {
                        flags.iter().any(|f| {
                            matches!(
                                f.as_str(),
                                Some(
                                    "not-blueprintable"
                                        | "not-on-map"
                                        | "placeable-off-grid"
                                        | "not-selectable-in-game"
                                )
                            )
                        })
                    })
                {
                    continue;
                }
                let Some(size) = CraftingEntity::from_raw(proto, kind).size else {
                    continue;
                };
                if [("tile_width", size.0), ("tile_height", size.1)]
                    .iter()
                    .any(|&(k, n)| {
                        proto
                            .get(k)
                            .is_some_and(|v| v.as_i64() != Some(i64::from(n)))
                    })
                {
                    continue;
                }
                let cargo = if kind == "rocket-silo" {
                    let Some(guard) = Cargo::load(dump, proto) else {
                        continue;
                    };
                    Some(guard)
                } else {
                    if !proto["inventory_size"].as_u64().is_some_and(|v| v > 0)
                        || proto.get("inventory_type").is_some_and(|v| {
                            !matches!(
                                v.as_str(),
                                Some(
                                    "normal"
                                        | "with_bar"
                                        | "with_filters_and_bar"
                                        | "with_weight_limit"
                                )
                            )
                        })
                    {
                        continue;
                    }
                    None
                };
                inventories.insert(name.clone(), Inventory { size, cargo });
            }
        }
        Self {
            inventories,
            qualities: tiers.into_iter().map(|(_, k)| k).collect(),
        }
    }

    pub(super) fn restrict(
        &mut self,
        available: impl Fn(&str) -> bool,
        unlocked: impl Fn(Accessible) -> bool,
    ) {
        self.qualities
            .retain(|q| unlocked(Accessible::Quality(q.clone())));
        self.inventories.retain(|name, inventory| {
            available(name)
                && inventory
                    .cargo
                    .as_ref()
                    .is_none_or(|guard| unlocked(Accessible::Recipe(guard.recipe.clone())))
        });
    }

    /// Exact item-quality keys, unioned across *all* physical supply
    /// contacts. A plain key is normal, never a wildcard.
    pub(crate) fn setting<'a>(
        &'a self,
        name: &str,
        items: &BTreeSet<String>,
    ) -> Option<Setting<'a>> {
        if items.is_empty() {
            return None;
        }
        let inventory = self.inventories.get(name)?;
        let Some(guard) = &inventory.cargo else {
            return Some(Setting {
                recipe: None,
                quality: None,
            });
        };
        let selected = self.qualities.iter().find(|q| {
            guard.fixed_quality.as_ref().is_none_or(|fixed| fixed == *q)
                && items.iter().all(|k| {
                    let (item, tier) = k.split_once('@').unwrap_or((k, NORMAL_QUALITY));
                    !guard.ingredients.contains(item) || tier != q.as_str()
                })
        })?;
        Some(Setting {
            recipe: Some(&guard.recipe),
            quality: (selected != NORMAL_QUALITY).then_some(selected.as_str()),
        })
    }
}

impl Inventory {
    pub(crate) fn requires_power(&self) -> bool {
        self.cargo.is_some()
    }

    pub(crate) fn fits_surface(
        &self,
        store: &PrototypeStore,
        name: &str,
        surface: Option<&BTreeMap<String, f64>>,
    ) -> bool {
        let Some(entity) = store
            .entity(name)
            .and_then(|r| r.component::<EntityComponent>())
        else {
            return false;
        };
        let ok = |conditions: &[_]| {
            conditions.is_empty()
                || surface.is_some_and(|properties| {
                    surface_condition_satisfied(store, conditions, properties)
                })
        };
        ok(&entity.surface_conditions)
            && self.cargo.as_ref().is_none_or(|guard| {
                store
                    .get(PrototypeGroup::Recipe, &guard.recipe)
                    .and_then(|r| r.component::<RecipeComponent>())
                    .is_some_and(|r| ok(&r.surface_conditions))
            })
    }

    /// Require simultaneous room for a batch of every stream. An
    /// unstacked filtered arm can pick a single item. Full-stack delivery
    /// must have room to assemble the requested stack for every stream.
    pub(crate) fn has_room(
        &self,
        store: &PrototypeStore,
        name: &str,
        items: &BTreeSet<String>,
        batch: u32,
    ) -> bool {
        let Some(record) = store.entity(name) else {
            return false;
        };
        if items.is_empty() || batch == 0 {
            return false;
        }
        let capacity = if self.cargo.is_some() {
            let Some(silo) = record.component::<RocketSiloComponent>() else {
                return false;
            };
            if !silo.launch_to_space_platforms {
                return false;
            }
            if silo.lift_weight > 0. {
                silo.lift_weight
            } else {
                store.weight_constants().default_rocket_lift_weight
            }
        } else {
            if record.type_ != "container" {
                return false;
            }
            let Some(container) = record.component::<ContainerComponent>() else {
                return false;
            };
            if usize::from(container.inventory_size) < items.len() {
                return false;
            }
            match container.inventory_type.as_ref() {
                Some(InventoryType::WithWeightLimit) => container.inventory_weight_limit,
                Some(InventoryType::WithCustomStackSize) => return false,
                _ => return true,
            }
        };
        let mut mass = 0.;
        for item in items {
            let key = item.split_once('@').map_or(item.as_str(), |p| p.0);
            let Some(w) = store.item_weight(key).filter(|v| v.weight > 0.) else {
                return false;
            };
            mass += f64::from(batch) * w.weight;
        }
        capacity.is_finite() && mass <= capacity
    }
}

impl FluidPortRegistry {
    pub(crate) fn transfer_items(&self, items: &BTreeSet<String>, batch: u32) -> bool {
        items.iter().all(|item| {
            self.spoil_ticks(item).is_none()
                && self
                    .hand_limit_for_item(item, None)
                    .is_some_and(|size| size >= batch)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dump() -> Value {
        json!({
            "quality":{
                "normal":{"level":0}, "secret":{"level":1,"hidden":true},
                "azure":{"level":2},"violet":{"level":3}
            },
            "item":{
                "one":{"place_result":"port-a"},
                "two":{"place_result":"wall-box"},
                "hidden":{"place_result":"other","hidden":true}
            },
            "rocket-silo":{"port-a":{
                "collision_box":[[-2.4,-3.4],[2.4,3.4]], "rocket_parts_required":4,
                "fixed_recipe":"bundling","launch_to_space_platforms":true,
                "energy_source":{"type":"electric"}
            }},
            "recipe":{"bundling":{"ingredients":[
                {"type":"item","name":"bearing","amount":1},
                {"type":"item","name":"casing","amount":2}
            ]}},
            "container":{
                "wall-box":{"inventory_size":20,"collision_box":[[-1.4,-3.4],[1.4,3.4]]},
                "other":{"inventory_size":20,"collision_box":[[-2.4,-2.4],[2.4,2.4]]}
            },
            "assembling-machine":{"decoy":{"result_inventory_size":120,"fixed_recipe":"bundling"}}
        })
    }

    #[test]
    fn disjoint_quality_is_selected_over_the_union_of_incoming_contacts() {
        let mut c = Catalog::load(&dump());
        assert_eq!(c.inventories.len(), 2);
        assert_eq!(c.inventories["wall-box"].size, (3, 7));
        assert_eq!(c.inventories["port-a"].size, (5, 7));
        let mut items = BTreeSet::from(["shell".to_owned()]);
        assert_eq!(c.setting("port-a", &items).unwrap().quality, None);
        items.insert("bearing".into());
        assert_eq!(c.setting("port-a", &items).unwrap().quality, Some("azure"));
        items.insert("casing@azure".into());
        assert_eq!(c.setting("port-a", &items).unwrap().quality, Some("violet"));
        items.insert("bearing@violet".into());
        assert_eq!(c.setting("port-a", &items), None);
        assert_eq!(c.setting("wall-box", &items).unwrap().recipe, None);
        items.remove("bearing@violet");
        c.restrict(
            |n| n != "wall-box",
            |node| node != Accessible::Quality("violet".into()),
        );
        assert_eq!(c.setting("port-a", &items), None);
        assert_eq!(c.setting("wall-box", &items), None);
        c.restrict(
            |_| true,
            |node| node != Accessible::Recipe("bundling".into()),
        );
        assert!(c.inventories.is_empty());
    }

    #[test]
    fn fixed_tiers_and_unknown_acceptance_rules_fail_closed() {
        let mut d = dump();
        d["rocket-silo"]["port-a"]["fixed_quality"] = json!("azure");
        let c = Catalog::load(&d);
        let items = BTreeSet::from(["casing@azure".to_owned()]);
        assert_eq!(c.setting("port-a", &items), None);
        for (key, value) in [
            ("quality_change", json!(1)),
            ("quality_max", json!("normal")),
            ("type", json!("fluid")),
        ] {
            let mut altered = d.clone();
            altered["recipe"]["bundling"]["ingredients"][0][key] = value;
            assert!(!Catalog::load(&altered).inventories.contains_key("port-a"));
        }
        d["rocket-silo"]["port-a"]["launch_to_space_platforms"] = json!(false);
        d["container"]["wall-box"]["inventory_type"] = json!("with_custom_stack_size");
        assert!(Catalog::load(&d).inventories.is_empty());
    }
}
