//! Selectable physical device families. Catalog listing, the two interactive
//! editors and committing a manual choice use the same membership predicate.
//! Recipe and resource compatibility are additional constraints on a pair.

use metatorio_core::mechanic::MechanicKind;
use metatorio_data::{
    self as data,
    store::{PrototypeGroup, PrototypeRecord},
};

#[derive(Clone, Copy)]
pub struct Equipment {
    pub kind: MechanicKind,
    pub catalog: &'static str,
    pub label: &'static str,
    pub title: &'static str,
    accepts: fn(PrototypeRecord<'_>) -> bool,
}

impl Equipment {
    pub fn accepts(&self, record: PrototypeRecord<'_>) -> bool {
        record.group == PrototypeGroup::Entity && (self.accepts)(record)
    }

    /// Validate explicit choices and saved equipment against exactly the
    /// same membership rule used by the catalog. Keep missing old devices
    /// editable at the file boundary, independently of the active catalog.
    pub fn check(&self, record: PrototypeRecord<'_>) -> Result<(), String> {
        if self.accepts(record) {
            Ok(())
        } else if self.kind == Reactor && has::<data::ReactorComponent>(record) {
            Err(format!(
                "反应堆 {} 无法向热网供热，请检查热接口和能量源",
                record.name
            ))
        } else {
            Err(format!("{} 不支持{}", record.name, self.label))
        }
    }
}

fn has<T: Send + Sync + 'static>(record: PrototypeRecord<'_>) -> bool {
    record.component::<T>().is_some()
}

const fn device(
    kind: MechanicKind,
    catalog: &'static str,
    label: &'static str,
    title: &'static str,
    accepts: fn(PrototypeRecord<'_>) -> bool,
) -> Equipment {
    Equipment {
        kind,
        catalog,
        label,
        title,
        accepts,
    }
}

use MechanicKind::*;

/// Devices that actually enter a machine shortlist. A script can supply
/// one grade on one terrain without manufacturing the other grades.
#[derive(Default)]
pub struct RankedMachines(std::collections::HashMap<data::store::PrototypeId, Vec<String>>);

impl data::store::Projection for RankedMachines {
    fn build(store: &data::store::PrototypeStore) -> Self {
        let mut devices = Self::default();
        for record in store.group(PrototypeGroup::Entity) {
            if has::<data::CraftingMachineComponent>(record)
                || has::<data::MiningDrillComponent>(record)
            {
                let mut grades = store.quality_order().to_vec();
                if grades.is_empty() {
                    grades.push(metatorio_core::NORMAL_QUALITY.into());
                }
                devices.0.insert(record.id(), grades);
            }
        }
        for variant in metatorio_core::Processes::active(store).ranked_variants() {
            let entity = store.entity(&variant.id).expect("installed process device");
            let grades = devices.0.entry(entity.id()).or_default();
            if !grades.contains(&variant.quality) {
                grades.push(variant.quality.clone());
            }
        }
        devices
    }
}

impl RankedMachines {
    pub fn grades(&self, record: PrototypeRecord<'_>) -> &[String] {
        self.0
            .get(&record.id())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
    pub fn choices(store: &data::store::PrototypeStore) -> Vec<metatorio_core::IdWithQuality> {
        let devices = store.projection::<Self>();
        store
            .group(PrototypeGroup::Entity)
            .flat_map(|r| {
                devices
                    .grades(r)
                    .iter()
                    .map(move |q| metatorio_core::IdWithQuality::new(&r.name, q))
            })
            .collect()
    }
}

/// A provider-owned selection has a Machine role for costing and display,
/// but changing just that role would invalidate its private selection.
pub const EQUIPMENT: &[Equipment] = &[
    device(
        Recipe,
        "machine",
        "制造机",
        "选择机器",
        has::<data::CraftingMachineComponent>,
    ),
    device(
        Mining,
        "mining-machine",
        "采矿机",
        "选择采矿机",
        has::<data::MiningDrillComponent>,
    ),
    device(
        Generator,
        "generator",
        "发电机",
        "选择发电机",
        |r| has::<data::GeneratorComponent>(r) || has::<data::BurnerGeneratorComponent>(r),
    ),
    device(
        Boiler,
        "boiler",
        "锅炉",
        "选择锅炉",
        has::<data::BoilerComponent>,
    ),
    device(Reactor, "reactor", "反应堆", "选择反应堆", |r| {
        r.component::<data::ReactorComponent>()
            .is_some_and(data::ReactorComponent::can_supply_heat)
    }),
    device(
        FusionReactor,
        "fusion-reactor",
        "聚变反应堆",
        "选择聚变反应堆",
        has::<data::FusionReactorComponent>,
    ),
    device(
        FusionGenerator,
        "fusion-generator",
        "聚变发电机",
        "选择聚变发电机",
        has::<data::FusionGeneratorComponent>,
    ),
    device(
        Solar,
        "solar-panel",
        "太阳能板",
        "选择太阳能板",
        has::<data::SolarPanelComponent>,
    ),
];

pub fn equipment(kind: MechanicKind) -> Option<&'static Equipment> {
    EQUIPMENT.iter().find(|family| family.kind == kind)
}
