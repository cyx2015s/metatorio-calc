//! Physical energy connections on crafting machines. A fuel inlet and spent
//! fluid outlet have their own storages, independent of recipe fluid boxes.
use super::{FluidPortDef, FluidPortKind as Kind, FluidPortRegistry, connection};
use crate::{Blueprint, FactoryPlan};
use metatorio_data::{
    CraftingMachineComponent, FluidComponent, SpentFluidSpecification,
    store::{PrototypeGroup, PrototypeStore},
    types::EnergySource,
};
use metatorio_data::{
    FluidBox,
    store::placement::{BoxContacts, FluidContacts},
};
use std::{collections::BTreeSet, ops::Range};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug)]
pub(super) enum Interface {
    Heat,
    Fluid { input: EnergyBox, output: EnergyBox },
}

#[derive(Clone, Debug)]
pub(super) struct EnergyBox {
    ports: Range<usize>,
    filter: Option<String>,
    unavailable: &'static str,
}

impl EnergyBox {
    fn parse(
        storage: Option<&FluidBox>,
        contacts: Option<&BoxContacts>,
        kind: Kind,
        index: usize,
        ports: &mut Vec<FluidPortDef>,
        boxes: &mut Vec<usize>,
    ) -> Self {
        let start = ports.len();
        let mut unavailable = "原型没有可用的能源管口";
        let reversed = matches!(
            (kind, storage.and_then(|b| b.production_type.as_deref())),
            (Kind::Input, Some("output")) | (Kind::Output, Some("input"))
        );
        if reversed {
            unavailable = "能源流体箱的生产方向不符";
        } else if storage.is_some()
            && let Some(contacts) = contacts
        {
            for conn in &contacts.connections {
                match connection(conn, kind) {
                    Ok(p) => {
                        ports.push(p);
                        boxes.push(index);
                    }
                    Err(why) => unavailable = why,
                }
            }
        }
        Self {
            ports: start..ports.len(),
            filter: storage
                .and_then(|b| b.filter.clone())
                .filter(|v| !v.is_empty()),
            unavailable,
        }
    }

    fn selected(&self, fluid: &str) -> Result<Range<usize>, &'static str> {
        if self.filter.as_deref().is_some_and(|v| v != fluid) {
            Err("流体不符合能源箱的过滤条件")
        } else if self.ports.is_empty() {
            Err(self.unavailable)
        } else {
            Ok(self.ports.clone())
        }
    }
}

impl Interface {
    pub(super) fn parse(
        source: &EnergySource,
        contacts: Option<&FluidContacts>,
        first: usize,
        ports: &mut Vec<FluidPortDef>,
        boxes: &mut Vec<usize>,
    ) -> Option<Self> {
        match source {
            EnergySource::Heat(_) => Some(Self::Heat),
            EnergySource::Fluid(source) => {
                let input = EnergyBox::parse(
                    Some(&source.fluid_box),
                    contacts.and_then(|c| c.energy.as_deref()),
                    Kind::Input,
                    first,
                    ports,
                    boxes,
                );
                let mut output = EnergyBox::parse(
                    source.output_fluid_box.as_ref(),
                    contacts.and_then(|c| c.spent.as_deref()),
                    Kind::Output,
                    first + 1,
                    ports,
                    boxes,
                );
                // If the recipe-independent spent fluid is fixed, even an
                // unfiltered outlet can only carry that particular material.
                if output.filter.is_none() {
                    output.filter = (!source.spent_fluid.name.is_empty())
                        .then(|| source.spent_fluid.name.clone());
                }
                Some(Self::Fluid { input, output })
            }
            _ => None,
        }
    }

    pub(super) fn ports(&self, kind: Kind, fluid: &str) -> Vec<usize> {
        let port = match (self, kind) {
            (Self::Fluid { input, .. }, Kind::Input) => input,
            (Self::Fluid { output, .. }, Kind::Output) => output,
            _ => return Vec::new(),
        };
        port.selected(fluid).into_iter().flatten().collect()
    }
}

fn source<'a>(store: &'a PrototypeStore, machine: &str) -> Option<&'a EnergySource> {
    store
        .entity(machine)?
        .component::<CraftingMachineComponent>()
        .map(|m| &m.energy_source)
}

fn liquid<'a>(store: &'a PrototypeStore, name: &str) -> Option<&'a FluidComponent> {
    store.get(PrototypeGroup::Fluid, name)?.component()
}

fn spent<'a>(
    store: &'a PrototypeStore,
    machine: &str,
    fluid: &str,
) -> Option<&'a SpentFluidSpecification> {
    let EnergySource::Fluid(energy) = source(store, machine)? else {
        return None;
    };
    energy.effective_spent_fluid(liquid(store, fluid)?)
}

/// Check the entire planned interval against the physical inlet limits.
/// A sensible-heat load requires one exact temperature above the default.
fn valid_inlet(store: &PrototypeStore, machine: &str, name: &str, plan: &FactoryPlan) -> bool {
    let (Some(EnergySource::Fluid(source)), Some(fluid), Some(&[lo, hi])) = (
        source(store, machine),
        liquid(store, name),
        plan.fluid_temperatures.get(name),
    ) else {
        return false;
    };
    let Some([minimum, maximum]) = metatorio_core::energy::fluid_energy_bounds(source, name, fluid)
    else {
        return false;
    };
    lo <= hi
        && f64::from(lo) >= minimum
        && f64::from(hi) <= maximum
        && (source.burns_fluid() || (lo == hi && f64::from(lo) > fluid.default_temperature))
}

fn exact_temperature(
    store: &PrototypeStore,
    spec: &SpentFluidSpecification,
    plan: &FactoryPlan,
) -> bool {
    let Some(output) = liquid(store, &spec.name) else {
        return false;
    };
    let expected = store.spent_fluid_temperature(spec);
    (output.default_temperature..=output.max_temperature()).contains(&expected)
        && plan
            .fluid_temperatures
            .get(&spec.name)
            .is_some_and(|&[lo, hi]| lo == hi && f64::from(lo) == expected)
}

impl FluidPortRegistry {
    pub(crate) fn fluid_powered(&self, name: &str) -> bool {
        matches!(
            self.physical.energy.get(name),
            Some(Interface::Fluid { .. })
        )
    }

    /// Reject a known incompatible port before a layout search can obscure
    /// the cause behind a generic no-route diagnostic.
    pub(crate) fn check_energy(
        &self,
        machine: &str,
        recipe: &str,
        fluid: &str,
        store: &PrototypeStore,
    ) -> Result<(), String> {
        let Some(Interface::Fluid { input, output }) = self.physical.energy.get(machine) else {
            return Ok(());
        };
        let check = |port: &EnergyBox, kind: Kind, label: &str, name: &str| {
            if self.recipe_uses(recipe, name, kind) {
                return Err(format!(
                    "{recipe}（{machine}）的配方与{label}都使用 {name}，当前布局策略无法分别布置同名流体的两个独立管口。"
                ));
            }
            port.selected(name).map(|_| ()).map_err(|reason| {
                format!("{recipe}（{machine}）的{label} {name} 不可用，{reason}。")
            })
        };
        check(input, Kind::Input, "能源入口", fluid)?;
        if let Some(waste) = spent(store, machine, fluid) {
            if waste.name == fluid {
                return Err(format!(
                    "{recipe}（{machine}）的能源入口与废液出口都使用 {fluid}，当前布局策略无法分别布置同名流体的两个独立管口。"
                ));
            }
            check(output, Kind::Output, "能源废液出口", &waste.name)?;
        }
        Ok(())
    }

    /// A missing energy proof is separate from a broken material route. The
    /// ordinary transport verifier checks every selected physical fluid box.
    pub(crate) fn unverified_energy(
        &self,
        bp: &Blueprint,
        plan: Option<&FactoryPlan>,
        store: Option<&PrototypeStore>,
    ) -> Vec<String> {
        let mut notes = BTreeSet::new();
        let heat =
            |name: &str| format!("{name} 需要外接热源，未验证热管连接、工作温度与传热能力。");
        let unresolved = |name: &str| {
            format!("{name} 缺少可核对的独立能源流体接口，未验证实际燃料供给与废液排放。")
        };
        if let Some(plan) = plan {
            for b in &plan.branches {
                let name = &b.machine;
                match self.physical.energy.get(name) {
                    Some(Interface::Heat) => {
                        notes.insert(heat(name));
                    }
                    Some(Interface::Fluid { input, output }) => {
                        let feed = b.fluid_inputs.iter().find(|(f, r)| {
                            *r > 1e-9
                                && !self.recipe_uses(&b.recipe, f, Kind::Input)
                                && input.selected(f).is_ok()
                        });
                        let (Some((fluid, rate)), Some(store)) = (feed, store) else {
                            notes.insert(unresolved(name));
                            continue;
                        };
                        if !valid_inlet(store, name, fluid, plan) {
                            notes.insert(format!(
                                "{name} 的能源入口 {fluid} 温度无法从原型和管线区间核实。"
                            ));
                        }
                        if let Some(waste) = spent(store, name, fluid) {
                            let f = &waste.name;
                            let expected = rate * waste.amount;
                            if self.recipe_uses(&b.recipe, f, Kind::Output)
                                || output.selected(f).is_err()
                                || !b.fluid_outputs.iter().any(|(k, r)| {
                                    k == f && *r > 1e-9 && (r - expected).abs() <= 1e-8 * expected
                                })
                            {
                                notes.insert(unresolved(name));
                            }
                            if !exact_temperature(store, waste, plan) {
                                notes.insert(format!(
                                    "{name} 的废液 {f} 温度无法从原型和管线区间精确核对。"
                                ));
                            }
                        }
                    }
                    None if !self.physical.crafting.contains_key(name) => {
                        match store.and_then(|s| source(s, name)) {
                            Some(EnergySource::Heat(_)) => {
                                notes.insert(heat(name));
                            }
                            Some(EnergySource::Fluid(_)) => {
                                notes.insert(unresolved(name));
                            }
                            _ => {}
                        }
                    }
                    None => {}
                }
            }
        } else if !self.physical.energy.is_empty() {
            for entity in &bp.entities {
                match self.physical.energy.get(&entity.name) {
                    Some(Interface::Heat) => {
                        notes.insert(heat(&entity.name));
                    }
                    Some(Interface::Fluid { .. }) => {
                        notes.insert(unresolved(&entity.name));
                    }
                    None => {}
                }
            }
        }
        notes.into_iter().collect()
    }
}
