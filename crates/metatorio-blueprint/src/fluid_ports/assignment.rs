//! Physical probes are not fluid boxes. Number only declared recipe
//! storages, even when none of a storage's pipe contacts can be routed.
use super::{FluidPortDef, FluidPortKind as Kind, FluidPortRegistry, energy};
use metatorio_data::crafting::{FluidBoxClaim, assign_fluid_boxes};
use metatorio_data::{CraftingMachineComponent, store::placement::FluidContacts};
use std::ops::Range;

#[derive(Debug, Clone)]
struct RecipeFluid {
    name: String,
    claim: FluidBoxClaim,
}

#[derive(Debug, Clone, Default)]
pub(super) struct RecipeFluids {
    inputs: Vec<RecipeFluid>,
    outputs: Vec<RecipeFluid>,
}

impl RecipeFluids {
    pub(super) fn push(&mut self, kind: Kind, name: &str, claim: &FluidBoxClaim) {
        let slots = match kind {
            Kind::Input => &mut self.inputs,
            Kind::Output => &mut self.outputs,
            Kind::InputOutput => unreachable!(),
        };
        slots.push(RecipeFluid {
            name: name.into(),
            claim: claim.clone(),
        });
    }

    pub(super) fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.outputs.is_empty()
    }

    /// A name-only route must not mistake two products for interchangeable
    /// pipe faces of a single storage. Direction is part of the lookup.
    fn unique_slot(&self, kind: Kind, fluid: &str) -> Result<Option<usize>, &'static str> {
        let mut matches = self
            .slots(kind)
            .iter()
            .enumerate()
            .filter(|(_, s)| s.name == fluid);
        let first = matches.next().map(|(slot, _)| slot);
        if matches.next().is_some() {
            return Err("对应多个独立储槽，当前布局按流体名称选管口，无法确认每个储槽都有连接");
        }
        Ok(first)
    }

    fn slots(&self, kind: Kind) -> &[RecipeFluid] {
        match kind {
            Kind::Input => &self.inputs,
            Kind::Output => &self.outputs,
            Kind::InputOutput => &[],
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct MachinePorts {
    pub(super) faces: Vec<FluidPortDef>,
    // Raw box number for each face, in increasing order, including
    // independent energy storages at the end.
    pub(super) owners: Vec<usize>,
    limits: Vec<Option<u32>>,
    // Direction-local ordinal -> raw box number. Empty boxes still count.
    inputs: Vec<usize>,
    outputs: Vec<usize>,
}

impl MachinePorts {
    pub(super) fn parse(
        machine: &CraftingMachineComponent,
        contacts: Option<&FluidContacts>,
    ) -> (Self, Option<energy::Interface>) {
        let mut physical = Self::default();
        let boxes = machine.fluid_boxes.boxes();
        let geometry = contacts.filter(|c| c.recipe.len() == boxes.len());
        physical
            .limits
            .extend(boxes.iter().map(|b| b.max_pipeline_extent));
        if let metatorio_data::types::EnergySource::Fluid(source) = &machine.energy_source {
            physical.limits.push(source.fluid_box.max_pipeline_extent);
            if let Some(out) = &source.output_fluid_box {
                physical.limits.push(out.max_pipeline_extent);
            }
        }
        for (index, fb) in boxes.iter().enumerate() {
            // FluidBox.production_type defaults to none. A bidirectional
            // connection does not imply a bidirectional recipe storage.
            let kind = match fb.production_type.as_deref() {
                Some("input") => {
                    physical.inputs.push(index);
                    Kind::Input
                }
                Some("output") => {
                    physical.outputs.push(index);
                    Kind::Output
                }
                _ => continue,
            };
            let Some(geometry) = geometry else { continue };
            for conn in &geometry.recipe[index].connections {
                if let Ok(face) = super::connection(conn, kind) {
                    physical.owners.push(index);
                    physical.faces.push(face);
                }
            }
        }
        let energy = energy::Interface::parse(
            &machine.energy_source,
            contacts,
            boxes.len(),
            &mut physical.faces,
            &mut physical.owners,
        );
        (physical, energy)
    }

    fn probes(&self, owner: usize) -> Range<usize> {
        self.owners.partition_point(|&v| v < owner)..self.owners.partition_point(|&v| v <= owner)
    }
}

impl FluidPortRegistry {
    pub(crate) fn box_extent(&self, entity: &str, face: usize) -> Option<i32> {
        let machine = self.physical.ports.get(entity)?;
        match machine.limits.get(*machine.owners.get(face)?)? {
            Some(n) => i32::try_from(*n).ok(),
            None => self.default_pipeline_extent(),
        }
    }

    pub(super) fn recipe_uses(&self, recipe: &str, fluid: &str, kind: Kind) -> bool {
        self.physical
            .recipe_fluids
            .get(recipe)
            .is_some_and(|r| r.slots(kind).iter().any(|s| s.name == fluid))
    }

    /// Only a layout projecting this branch onto name-keyed pipelines
    /// needs this restriction. Physical demand and other planners do not.
    pub(crate) fn check_recipe_storages(
        &self,
        recipe: &str,
        inputs: &[(String, f64)],
        outputs: &[(String, f64)],
    ) -> Result<(), String> {
        let Some(slots) = self.physical.recipe_fluids.get(recipe) else {
            return Ok(());
        };
        for (direction, label, rates) in [
            (Kind::Input, "输入", inputs),
            (Kind::Output, "输出", outputs),
        ] {
            for (fluid, rate) in rates {
                if *rate > 0.0 {
                    slots.unique_slot(direction, fluid).map_err(|reason| {
                        format!("配方 {recipe} 的{label}流体 {fluid} {reason}。")
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Connections of *one* storage. Placement chooses its first usable
    /// probe, validation can accept any of the probes on that same storage.
    pub(crate) fn recipe_ports(
        &self,
        entity: &str,
        recipe: &str,
        fluid: &str,
        kind: Kind,
        fallback: usize,
    ) -> Vec<usize> {
        let Some(machine) = self.physical.ports.get(entity) else {
            return Vec::new();
        };
        let boxes = match kind {
            Kind::Input => &machine.inputs,
            Kind::Output => &machine.outputs,
            Kind::InputOutput => return Vec::new(),
        };
        let Some(r) = self.physical.recipe_fluids.get(recipe) else {
            if let Some(source @ energy::Interface::Fluid { .. }) = self.physical.energy.get(entity)
            {
                return source.ports(kind, fluid);
            }
            // An imported geometry-only dump may not contain any recipes.
            // Its caller's ordinal still names a box, never a pipe face.
            return boxes
                .get(fallback)
                .into_iter()
                .flat_map(|&i| machine.probes(i))
                .collect();
        };
        let slot = match r.unique_slot(kind, fluid) {
            Ok(Some(index)) => index,
            Ok(None) => {
                return self
                    .physical
                    .energy
                    .get(entity)
                    .map_or_else(Vec::new, |source| source.ports(kind, fluid));
            }
            Err(_) => return Vec::new(),
        };
        let slots = r.slots(kind);
        let Ok(groups) = assign_fluid_boxes(boxes.len(), slots.iter().map(|s| &s.claim)) else {
            return Vec::new();
        };
        groups[slot]
            .iter()
            .flat_map(|&i| machine.probes(boxes[i]))
            .collect()
    }
}

#[cfg(test)]
mod tests;
