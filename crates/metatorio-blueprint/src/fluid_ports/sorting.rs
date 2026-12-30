//! Prototypes needed for an inventory-controlled full-hand unload.
//! Do not infer a general-purpose inventory from an entity's dimensions.
use super::{FluidPortRegistry, combinator, footprint, visible, wire_reach};
use metatorio_data::{
    ContainerComponent, CraftingMachineComponent, FurnaceComponent, InserterComponent,
    ItemComponent, ModuleComponent, store::PrototypeStore, types::EffectType,
};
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
    pub(super) fn load(store: &PrototypeStore) -> Self {
        let quality_modules = store
            .query::<ModuleComponent>()
            .filter(|(_, m)| m.effect.quality > 0.)
            .map(|(r, _)| r.name.clone())
            .collect();
        let placeable: HashSet<_> = store
            .query::<ItemComponent>()
            .filter(|(_, i)| !i.hidden && !i.place_result.is_empty())
            .map(|(_, i)| i.place_result.as_str())
            .collect();
        let selector = placeable.contains("constant-combinator")
            && combinator(store, "constant-combinator", (1, 1), 6., false);
        let mut out = Self {
            selector,
            quality_modules,
            ..Default::default()
        };
        for (r, c) in store.query::<ContainerComponent>() {
            // The strategy assumes a passive, persistent buffer. Logistic
            // and temporary containers inherit the same inventory fields.
            if !r.is_exact::<ContainerComponent>()
                || !visible(r)
                || !placeable.contains(r.name.as_str())
            {
                continue;
            }
            let slots = (c.inventory_size > 0
                && footprint(r) == Some((1, 1))
                && !matches!(
                    c.inventory_type,
                    Some(metatorio_data::types::InventoryType::WithCustomStackSize)
                ))
            .then_some(usize::from(c.inventory_size));
            out.containers.insert(r.name.clone(), slots);
            if let Some(slots) = slots
                && wire_reach(r, c.circuit_wire_max_distance).is_some_and(|v| v >= 6.)
            {
                out.boxes.insert(r.name.clone(), slots);
            }
        }
        for (r, i) in store.query::<InserterComponent>() {
            if i.wait_for_full_hand
                && i.filter_count.is_some_and(|n| n > 0)
                && let Some(reach) = wire_reach(r, i.circuit_wire_max_distance).filter(|d| *d >= 6.)
            {
                out.hands.insert(r.name.clone(), reach);
            }
        }
        for (r, f) in store.query::<FurnaceComponent>() {
            if f.result_inventory_size > 0
                && wire_reach(r, f.circuit_wire_max_distance).is_some_and(|d| d >= 6.)
                && let Some(c) = r.component::<CraftingMachineComponent>()
                && c.vector_to_place_result
                    .as_ref()
                    .and_then(crate::catalog::parse_vec2)
                    .is_some()
                && !c
                    .effect_receiver
                    .as_ref()
                    .and_then(|e| e.base_effect)
                    .is_some_and(|e| e.quality > 0.)
            {
                out.hoppers
                    .insert(r.name.clone(), usize::from(f.result_inventory_size));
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
        let spec = self.inserters.get(arm)?;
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
            || self.catalog.as_ref().is_some_and(|store| {
                store
                    .scripted_beacon_effect(machine)
                    .is_some_and(|effect| effect.quality > 0.)
                    && store
                        .entity(machine)
                        .and_then(|r| r.component::<CraftingMachineComponent>())
                        .is_some_and(|c| {
                            c.effect_receiver
                                .as_ref()
                                .is_none_or(|e| e.uses_beacon_effects)
                                && c.allowed_effects
                                    .is_none_or(|effects| effects[EffectType::Quality])
                        })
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
