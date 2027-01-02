//! Import only the prototype facts which SE's control scripts consume.
//! Wagon inventories and hidden energy interfaces are not ordinary machines.
//! Read their missing fields at import, never from the dump during a solve.
use super::*;
use metatorio_data::{
    ContainerComponent, CraftingMachineComponent, FluidComponent, ItemComponent, ReactorComponent,
    RecipeComponent,
    store::{Annotation, CatalogBuilder, PrototypeGroup},
    types::{ElectricEnergySource, EnergySource, Ingredient, Product},
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const PAD: &str = "se-rocket-launch-pad";
pub(crate) const SECTION: &str = "se-cargo-rocket-section";
pub(crate) const CAPSULE: &str = "se-space-capsule";
pub(crate) const LIQUID: &str = "se-liquid-rocket-fuel";
pub(crate) const SHELL: &str = "se-delivery-cannon-capsule";
pub(crate) const CABLE: &str = "se-space-elevator-cable";

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct CannonRound {
    pub item: String,
    pub amount: u32,
    pub seconds: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Fleet {
    /// Per locomotive, fuel slots. Per wagon, usable slots or fluid capacity.
    pub engines: BTreeMap<String, u32>,
    pub wagons: BTreeMap<String, u32>,
    pub tanks: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Equipment {
    pub rocket_slots: u32,
    pub capsule_slots: u32,
    pub link_slots: u32,
    pub fleet: Fleet,
    pub banned: BTreeSet<String>,
    pub rounds: BTreeMap<String, CannonRound>,
    pub cannon_joules: f64,
    pub cannon_watts: f64,
    pub cannon_drain: f64,
    pub receiver_temperature: f64,
    #[serde(skip)]
    pub(crate) beam: Option<Beam>,
    #[serde(skip)]
    pub(crate) maintenance: Option<Maintenance>,
    pub warnings: Vec<String>,
}
impl Annotation for Equipment {}

#[derive(Debug, Clone)]
pub(crate) struct Beam {
    pub emitter_watts: f64,
    pub injector_watts: f64,
    pub injection_per_pulse: f64,
    pub receiver_heat: f64,
    pub receiver_limit: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct Maintenance {
    pub idle_watts: f64,
    pub joules: f64,
    pub seconds: f64,
}

fn electric<'a>(
    c: &'a PrototypeCatalog,
    name: &str,
) -> Option<(&'a CraftingMachineComponent, f64)> {
    let machine = c.entity(name)?.component::<CraftingMachineComponent>()?;
    if !matches!(machine.energy_source, EnergySource::Electric(_)) {
        return None;
    }
    let drain = metatorio_core::energy::electric_drain_watts(
        &machine.energy_source,
        machine.energy_usage,
        true,
    );
    Some((machine, drain))
}

fn maintenance(c: &PrototypeCatalog) -> Option<Maintenance> {
    let (machine, idle_watts) = electric(c, "se-space-elevator")?;
    let assembler = c
        .entity("se-space-elevator")?
        .component::<metatorio_data::AssemblingMachineComponent>()?;
    let recipe = c
        .get(PrototypeGroup::Recipe, &assembler.fixed_recipe)?
        .component::<RecipeComponent>()?;
    let [Ingredient::Item(item)] = recipe.ingredients.as_slice() else {
        return None;
    };
    if item.name != CABLE
        || item.amount != 1
        || machine.crafting_speed <= 0.
        || recipe.energy_required <= 0.
    {
        return None;
    }
    let seconds = recipe.energy_required / machine.crafting_speed;
    Some(Maintenance {
        idle_watts,
        seconds,
        joules: seconds * machine.energy_usage.amount * 60.,
    })
}

fn beam(c: &PrototypeCatalog, receiver: &ReactorComponent) -> Option<Beam> {
    let (emitter, drain) = electric(c, "se-energy-transmitter-emitter")?;
    let injector = c
        .entity("se-energy-transmitter-injector-reactor")?
        .component::<ReactorComponent>()?;
    let EnergySource::Electric(grid) = &injector.energy_source else {
        return None;
    };
    let watts = injector.consumption.amount * 60.;
    let standby = metatorio_core::energy::electric_drain_watts(
        &injector.energy_source,
        injector.consumption,
        false,
    );
    let input = grid
        .input_flow_limit
        .map_or(watts + standby, |n| (watts + standby).min(n.amount * 60.));
    let heat = injector.heat_buffer.specific_heat.amount;
    if heat <= 0. || input <= standby || receiver.heat_buffer.specific_heat.amount <= 0. {
        return None;
    }
    // One pulse each second. At equilibrium the degrees extracted equal
    // the degrees restored between pulses. SE soft-clips above one degree.
    let rise = (input - standby) / heat;
    if rise > (injector.heat_buffer.max_temperature - 15.) * 0.05 {
        return None;
    }
    Some(Beam {
        emitter_watts: emitter.energy_usage.amount * 60. + drain,
        injector_watts: input,
        injection_per_pulse: rise,
        receiver_heat: receiver.heat_buffer.specific_heat.amount,
        receiver_limit: receiver.heat_buffer.max_transfer.amount * 60.,
    })
}

pub(crate) struct EquipmentPass;
fn supported(c: &PrototypeCatalog) -> bool {
    c.item(SECTION).is_some() && c.entity(PAD).is_some()
}
impl CatalogPass for EquipmentPass {
    fn accepts_preloaded(&self, catalog: &PrototypeCatalog) -> bool {
        !supported(catalog) || catalog.resource::<Equipment>().is_some()
    }

    fn attach(&self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
        let c = builder.catalog();
        if !supported(c) {
            return Ok(());
        }
        let source = builder.source();
        let records = |group: &str| {
            source
                .get(group)
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flatten()
        };
        let vehicles = |kind: &str, size: fn(&serde_json::Value) -> Option<u64>| {
            records(kind)
                .filter_map(|(id, v)| {
                    let n = u32::try_from(size(v)?).ok()?;
                    (n > 0).then(|| (id.clone(), n))
                })
                .collect()
        };
        let fleet = Fleet {
            engines: vehicles("locomotive", |v| {
                v["energy_source"]["fuel_inventory_size"].as_u64()
            }),
            wagons: vehicles("cargo-wagon", |v| v["inventory_size"].as_u64()),
            tanks: records("fluid-wagon")
                .filter_map(|(id, v)| {
                    let n = v["capacity"].as_f64()?;
                    (n > 0.).then(|| (id.clone(), n))
                })
                .collect(),
        };
        let banned = records("item-with-inventory")
            .filter(|(id, v)| {
                !matches!(id.as_str(), "item-with-inventory" | "blank-gui-item")
                    && v["inventory_size"].as_u64().unwrap_or_default() > 0
            })
            .map(|(id, _)| id.clone())
            .collect();

        let mut warnings = vec![];
        let energy = &source["electric-energy-interface"]["se-delivery-cannon-energy-interface"]["energy_source"];
        let network =
            serde_json::from_value::<ElectricEnergySource>(energy.clone()).unwrap_or_default();
        let cannon_joules = network.buffer_capacity.unwrap_or_default().amount;
        let cannon_watts = network.input_flow_limit.unwrap_or_default().amount * 60.;
        let cannon_drain = network.drain.unwrap_or_default().amount * 60.;
        let speed = c
            .entity("se-delivery-cannon")
            .and_then(|p| p.component::<CraftingMachineComponent>())
            .map_or(0., |m| m.crafting_speed);
        let mut rounds = BTreeMap::new();
        for (record, recipe) in c.query::<RecipeComponent>() {
            if !recipe
                .categories
                .as_ref()
                .is_some_and(|cats| cats.iter().any(|cat| cat == "delivery-cannon"))
            {
                continue;
            }
            let Some(round) = round(c, recipe, speed) else {
                warnings.push(format!(
                    "{} 的投送炮包装或设备不受支持，未提供该弹药",
                    record.name
                ));
                continue;
            };
            rounds.insert(record.name.clone(), round);
        }
        let slots = |entity: &str| {
            c.entity(entity)
                .and_then(|p| p.component::<ContainerComponent>())
                .map_or(0, |p| p.inventory_size.into())
        };
        let rocket_slots = slots(PAD);
        let capsule_slots = slots(CAPSULE);
        let link_slots = source["linked-container"]["se-linked-container"]["inventory_size"]
            .as_u64()
            .and_then(|v| v.try_into().ok())
            .unwrap_or_default();
        let receiver = c
            .entity("se-energy-receiver")
            .and_then(|r| r.component::<ReactorComponent>());
        let receiver_temperature = receiver.map_or(0., |r| r.heat_buffer.max_temperature);
        let beam = receiver.and_then(|receiver| beam(c, receiver));
        let maintenance = maintenance(c);
        builder.attach_resource(Equipment {
            beam,
            maintenance,
            rocket_slots,
            capsule_slots,
            link_slots,
            fleet,
            banned,
            rounds,
            cannon_joules,
            cannon_watts,
            cannon_drain,
            receiver_temperature,
            warnings,
        })
    }
}

fn round(c: &PrototypeCatalog, r: &RecipeComponent, speed: f64) -> Option<CannonRound> {
    let [Ingredient::Item(a), Ingredient::Item(b)] = r.ingredients.as_slice() else {
        return None;
    };
    let (shell, item) = if b.name == SHELL { (b, a) } else { (a, b) };
    let [Product::Item(product)] = r.results.as_slice() else {
        return None;
    };
    if shell.name != SHELL
        || shell.amount != 1
        || item.name == SHELL
        || item.amount == 0
        || a.quality_change != 0
        || b.quality_change != 0
        || product.amount != Some(1)
        || product.probability_info.chance() != 1.
        || c.item(&product.name).is_none()
        || c.item(&item.name).is_none()
        || r.energy_required <= 0.
        || speed <= 0.
    {
        return None;
    }
    Some(CannonRound {
        item: item.name.clone(),
        amount: item.amount.into(),
        seconds: r.energy_required / speed,
    })
}

pub(crate) fn item<'a>(c: &'a PrototypeCatalog, name: &str) -> Result<&'a ItemComponent, String> {
    c.item(name)
        .and_then(|p| p.component::<ItemComponent>())
        .filter(|i| i.stack_size > 0 && !i.cursor_only())
        .ok_or_else(|| format!("找不到可堆叠的物品 {name}"))
}

pub(crate) fn fluid<'a>(c: &'a PrototypeCatalog, name: &str) -> Result<&'a FluidComponent, String> {
    c.get(PrototypeGroup::Fluid, name)
        .and_then(|p| p.component::<FluidComponent>())
        .ok_or_else(|| format!("缺少流体 {name}"))
}
