//! Prototypes needed for an inventory-controlled full-hand unload.
//! Do not infer a general-purpose inventory from an entity's dimensions.
use super::{CraftingEntity, FluidPortRegistry};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Default, Clone)]
pub(super) struct Sorting {
    boxes: BTreeMap<String, usize>,
    hoppers: BTreeMap<String, usize>,
    selector: bool,
    hands: HashSet<String>,
    quality_modules: HashSet<String>,
}

impl Sorting {
    pub(super) fn load(dump: &Value) -> Self {
        let quality_modules = dump["module"]
            .as_object()
            .into_iter()
            .flat_map(|v| v.iter())
            .filter(|(_, v)| v["effect"]["quality"].as_f64().is_some_and(|q| q > 0.))
            .map(|(k, _)| k.clone())
            .collect();
        let visible: HashSet<_> = dump
            .get("item")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|v| v.values())
            .filter(|v| v["hidden"] != true)
            .filter_map(|v| v["place_result"].as_str())
            .collect();
        let wired = |v: &Value| {
            v["circuit_wire_max_distance"]
                .as_f64()
                .is_some_and(|d| d >= 6.)
        };
        let unit = |v: &Value, kind: &str| CraftingEntity::from_raw(v, kind).size == Some((1, 1));
        let constant = &dump["constant-combinator"]["constant-combinator"];
        let selector = visible.contains("constant-combinator")
            && wired(constant)
            && unit(constant, "constant-combinator");
        let mut out = Self {
            selector,
            quality_modules,
            ..Self::default()
        };
        for kind in ["container", "furnace", "inserter"] {
            let Some(data) = dump[kind].as_object() else {
                continue;
            };
            for (name, v) in data {
                if !wired(v) || v.get("circuit_connector").is_none() {
                    continue;
                }
                match kind {
                    "container"
                        if visible.contains(name.as_str())
                            && unit(v, kind)
                            && v["hidden"] != true =>
                    {
                        let Some(slots) = v["inventory_size"].as_u64().filter(|&n| n > 0) else {
                            continue;
                        };
                        out.boxes.insert(name.clone(), slots as usize);
                    }
                    "inserter"
                        if v["wait_for_full_hand"] == true
                            && v["filter_count"].as_u64().is_some_and(|n| n > 0) =>
                    {
                        out.hands.insert(name.clone());
                    }
                    "furnace" if v["vector_to_place_result"].is_array() => {
                        let Some(slots) = v["result_inventory_size"].as_u64().filter(|&n| n > 0)
                        else {
                            continue;
                        };
                        out.hoppers.insert(name.clone(), slots as usize);
                    }
                    _ => {}
                }
            }
        }
        out
    }
    pub(super) fn restrict(&mut self, available: impl Fn(&str) -> bool) {
        self.selector &= available("constant-combinator");
        self.boxes.retain(|name, _| available(name));
    }
}

impl FluidPortRegistry {
    pub(crate) fn controlled_hand(&self, arm: &str, tech: crate::TechBonuses) -> Option<u32> {
        let spec = self.inserters.as_ref()?.get(arm)?;
        (self.sorting.selector
            && self.sorting.hands.contains(arm)
            && spec.reach == 1
            && spec.max_stack > 1)
            .then(|| spec.hand(tech, None))
    }
    pub(crate) fn changes_quality(&self, modules: &[(String, String)]) -> bool {
        modules
            .iter()
            .any(|(k, _)| self.sorting.quality_modules.contains(k))
    }
    pub(crate) fn result_slots(&self, machine: &str) -> Option<usize> {
        self.sorting.hoppers.get(machine).copied()
    }
    pub(crate) fn buffer_slots(&self, name: &str) -> Option<usize> {
        self.sorting.boxes.get(name).copied()
    }
    pub(crate) fn buffer(&self, min: usize) -> Option<&str> {
        self.sorting
            .boxes
            .iter()
            .filter(|(_, n)| **n >= min)
            .max_by_key(|(_, n)| **n)
            .map(|(name, _)| name.as_str())
    }
}
