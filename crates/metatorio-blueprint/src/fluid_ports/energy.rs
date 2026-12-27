//! Physical energy connections on crafting machines. A fuel inlet and spent
//! fluid outlet have their own storages, independent of recipe fluid boxes.
use super::{FluidPortDef, FluidPortKind as Kind, FluidPortRegistry, rotate_offset};
use crate::{Blueprint, FactoryPlan, schema::Direction};
use metatorio_core::{Fuel, RecipeMechanic};
use metatorio_data::{
    CraftingMachineComponent, FluidComponent, SpentFluidSpecification,
    store::{PrototypeGroup, PrototypeStore},
    types::EnergySource,
};
use serde_json::Value;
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

fn position(raw: &Value) -> Option<(f64, f64)> {
    if raw.is_array() {
        Some((raw[0].as_f64()?, raw[1].as_f64()?))
    } else {
        Some((raw["x"].as_f64()?, raw["y"].as_f64()?))
    }
}

fn connection(conn: &Value, kind: Kind) -> Result<FluidPortDef, &'static str> {
    if conn["connection_type"]
        .as_str()
        .is_some_and(|k| k != "normal")
    {
        return Err("暂不支持地下或链接式能源管口");
    }
    if let Some(cat) = conn.get("connection_category")
        && cat != "default"
        && !cat
            .as_array()
            .is_some_and(|v| v.iter().any(|c| c == "default"))
    {
        return Err("能源管口需要专用类别的管道");
    }
    let allowed = match kind {
        Kind::Input => "input",
        Kind::Output => "output",
        Kind::InputOutput => unreachable!(),
    };
    if conn["flow_direction"]
        .as_str()
        .is_some_and(|v| v != allowed && v != "input-output")
    {
        return Err("能源管口的流向不符");
    }
    let direction = conn["direction"]
        .as_u64()
        .and_then(|d| u8::try_from(d).ok())
        .and_then(Direction::from_u8)
        .ok_or("能源管口缺少有效的正交方向")?;
    let coord = if let Some(p) = position(&conn["position"]) {
        p
    } else {
        let positions = &conn["positions"];
        let p = position(&positions[0]).ok_or("能源管口缺少位置")?;
        for (i, dir) in [
            Direction::North,
            Direction::East,
            Direction::South,
            Direction::West,
        ]
        .into_iter()
        .enumerate()
        {
            if position(&positions[i]) != Some(rotate_offset(p, dir)) {
                return Err("暂不支持随朝向独立移动的能源管口");
            }
        }
        p
    };
    Ok(FluidPortDef {
        kind,
        position: coord,
        direction,
    })
}

impl EnergyBox {
    fn parse(
        raw: &Value,
        kind: Kind,
        index: usize,
        ports: &mut Vec<FluidPortDef>,
        boxes: &mut Vec<usize>,
    ) -> Self {
        let start = ports.len();
        let mut unavailable = "原型没有可用的能源管口";
        let reversed = matches!(
            (kind, raw["production_type"].as_str()),
            (Kind::Input, Some("output")) | (Kind::Output, Some("input"))
        );
        if reversed {
            unavailable = "能源流体箱的生产方向不符";
        } else if let Some(conns) = raw["pipe_connections"].as_array() {
            for conn in conns {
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
            filter: raw["filter"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(str::to_owned),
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
        source: &Value,
        first: usize,
        ports: &mut Vec<FluidPortDef>,
        boxes: &mut Vec<usize>,
    ) -> Option<Self> {
        match source["type"].as_str()? {
            "heat" => Some(Self::Heat),
            "fluid" => {
                let input =
                    EnergyBox::parse(&source["fluid_box"], Kind::Input, first, ports, boxes);
                let mut output = EnergyBox::parse(
                    &source["output_fluid_box"],
                    Kind::Output,
                    first + 1,
                    ports,
                    boxes,
                );
                // If the recipe-independent spent fluid is fixed, even an
                // unfiltered outlet can only carry that particular material.
                if output.filter.is_none() {
                    output.filter = source["spent_fluid"]["name"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
                Some(Self::Fluid { input, output })
            }
            _ => None,
        }
    }

    pub(super) fn recipe_port_count(&self) -> Option<usize> {
        match self {
            Self::Fluid { input, .. } => Some(input.ports.start),
            Self::Heat => None,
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

/// Independently compare the planned pipe against the original floating-point
/// limits, without repeating the solver's conversion to an integer interval.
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
    // The generated schema folds missing temperature and explicit zero.
    if spec.temperature == 0. && output.default_temperature < 0. && output.max_temperature() >= 0. {
        return false;
    }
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

    fn recipe_uses(&self, recipe: &str, fluid: &str, kind: Kind) -> bool {
        let map = match kind {
            Kind::Input => &self.physical.recipe_fluid_in_indices,
            Kind::Output => &self.physical.recipe_fluid_out_indices,
            Kind::InputOutput => unreachable!(),
        };
        map.get(recipe)
            .is_some_and(|entries| entries.iter().any(|e| e.name == fluid))
    }

    /// Reject a known incompatible port before a layout search can obscure
    /// the cause behind a generic no-route diagnostic.
    pub(crate) fn check_energy(
        &self,
        rm: &RecipeMechanic,
        store: &PrototypeStore,
    ) -> Result<(), String> {
        let machine = &rm.machine.id;
        let recipe = &rm.recipe.id;
        let Some(Interface::Fluid { input, output }) = self.physical.energy.get(machine) else {
            return Ok(());
        };
        let Some(Fuel::Fluid { fluid, .. }) = &rm.fuel else {
            return Ok(());
        };
        let check = |port: &EnergyBox, kind: Kind, label: &str, name: &str| {
            if self.recipe_uses(recipe, name, kind) {
                return Err(format!(
                    "{recipe}（{machine}）的配方与{label}都使用 {name}，当前无法从合并流量分离两个独立管口。"
                ));
            }
            port.selected(name).map(|_| ()).map_err(|reason| {
                format!("{recipe}（{machine}）的{label} {name} 不可用，{reason}。")
            })
        };
        check(input, Kind::Input, "能源入口", fluid)?;
        if let Some(waste) = spent(store, machine, fluid) {
            if waste.name == *fluid {
                return Err(format!(
                    "{recipe}（{machine}）的能源入口与废液出口都使用 {fluid}，当前无法从净流量恢复两个独立的管口。"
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
