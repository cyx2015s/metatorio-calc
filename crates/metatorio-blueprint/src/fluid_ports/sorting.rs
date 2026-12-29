//! Prototypes needed for an inventory-controlled full-hand unload.
//! Do not infer a general-purpose inventory from an entity's dimensions.
use super::{CraftingEntity, FluidPortRegistry};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Default, Clone)]
pub(super) struct Sorting {
    // Presence means an accessible, visible container. Only eligible
    // one-tile stores carry a slot count for logistics and aging. Larger
    // devices may have an independent use under an equipment contract.
    containers: BTreeMap<String, Option<usize>>,
    boxes: BTreeMap<String, usize>,
    hoppers: BTreeMap<String, usize>,
    selector: bool,
    hands: BTreeMap<String, f64>,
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
                if kind == "container" && visible.contains(name.as_str()) && v["hidden"] != true {
                    let slots = v["inventory_size"]
                        .as_u64()
                        .filter(|&n| n > 0 && unit(v, kind))
                        .and_then(|n| usize::try_from(n).ok());
                    out.containers.insert(name.clone(), slots);
                }
                if !wired(v) || v["circuit_connector"].is_null() {
                    continue;
                }
                match kind {
                    "container" => {
                        if let Some(&Some(slots)) = out.containers.get(name) {
                            out.boxes.insert(name.clone(), slots);
                        }
                    }
                    "inserter"
                        if v["wait_for_full_hand"] == true
                            && v["filter_count"].as_u64().is_some_and(|n| n > 0) =>
                    {
                        if let Some(reach) = super::wire_reach(v) {
                            out.hands.insert(name.clone(), reach);
                        }
                    }
                    "furnace"
                        if crate::catalog::parse_vec2(&v["vector_to_place_result"]).is_some()
                            && !v["effect_receiver"]["base_effect"]["quality"]
                                .as_f64()
                                .is_some_and(|q| q > 0.) =>
                    {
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
        self.containers.retain(|name, _| available(name));
        self.boxes.retain(|name, _| available(name));
    }
}

impl FluidPortRegistry {
    pub(crate) fn controlled_hand(&self, arm: &str, tech: crate::TechBonuses) -> Option<u32> {
        let spec = self.inserters.as_ref()?.get(arm)?;
        (self.sorting.selector
            && self.sorting.hands.contains_key(arm)
            && spec.reach == 1
            && spec.max_stack > 1)
            .then(|| spec.hand(tech, None))
    }
    fn has_quality_module(&self, modules: &[(String, String)]) -> bool {
        modules
            .iter()
            .any(|(k, _)| self.sorting.quality_modules.contains(k))
    }
    pub(crate) fn machine_changes_quality(
        &self,
        machine: &str,
        modules: &[(String, String)],
    ) -> bool {
        self.has_quality_module(modules)
            || self.profile.as_ref().is_some_and(|p| {
                p.as_ref()
                    .is_ok_and(|p| p.scripted_quality.contains(machine))
            })
    }
    pub(crate) fn changes_quality(&self, b: &crate::extract::BranchSpec) -> bool {
        self.machine_changes_quality(&b.machine, &b.machine_modules)
            || b.beacon
                .as_ref()
                .is_some_and(|t| self.has_quality_module(&t.modules_per_beacon))
    }
    pub(crate) fn result_slots(&self, machine: &str) -> Option<usize> {
        self.sorting.hoppers.get(machine).copied()
    }
    pub(crate) fn can_read_result(&self, machine: &str, arm: &str, distance: f64) -> bool {
        self.physical
            .crafting
            .get(machine)
            .and_then(|m| m.wire_reach)
            .zip(self.sorting.hands.get(arm))
            .is_some_and(|(a, b)| distance <= a.min(*b) + 1e-6)
    }
    pub fn output_container(&self) -> Option<&str> {
        self.sorting
            .containers
            .iter()
            .filter_map(|(name, slots)| Some((name.as_str(), (*slots)?)))
            .max_by_key(|(_, slots)| *slots)
            .map(|(name, _)| name)
    }

    /// Accessible, visible 1×1 storage, independent of any circuit capability.
    pub fn storage_slots(&self, name: &str) -> Option<usize> {
        self.sorting.containers.get(name).copied().flatten()
    }

    pub(crate) fn available_container(&self, name: &str) -> bool {
        self.sorting.containers.contains_key(name)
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
