//! Physical requirements independent of the compact material router.

use metatorio_core::{
    DualVar, IdWithQuality, NORMAL_QUALITY, expand::solar_balance_components,
    mechanic::MechanicKind,
};
use metatorio_data::{ContainerComponent, ItemComponent, types::InventoryType};
use metatorio_factorio_output::MechanicId;
use serde::{Deserialize, Serialize};

use crate::{
    ExtractError, FactoryPlan, ProductionDemand, ProductionRow,
    catalog::entity_footprint_from_store, extract::check_quality,
};

/// Signed, unscaled, per-second flow. Same-resource inlets and outlets
/// can both be present (e.g. catalysts). Never key this by display text.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityPort {
    #[serde(default)]
    pub role: crate::PortRole,
    pub flow: DualVar,
    pub rate: f64,
}

/// Contribution of a physical entity to this job. Measured in units of
/// prototype capacity (stock, sustained production, or storage), not a
/// statement about run time over the next game tick.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DevicePlacement {
    pub entity: u32,
    pub load: f64,
}

/// The continuous requirement under this particular equipment choice.
/// It can be covered by many different assignments to real entities.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLoad {
    pub entity: IdWithQuality,
    pub equivalents: f64,
    pub footprint: Option<(i32, i32)>,
    /// Bound by entity number, not array position or classification by
    /// display name. Empty for a requirement before placement or off site.
    #[serde(default)]
    pub placements: Vec<DevicePlacement>,
}

/// Requirements retained even for an activity outside the placed block.
/// An off-site machine type is informative; no construction is implied.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlueprintActivity {
    pub mechanic: MechanicId,
    pub kind: MechanicKind,
    /// Independent of the equipment checker. Several scripted modes can
    /// use the same device, ports or normalized production rates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<metatorio_core::ProcessKey>,
    /// Stable identity of the installed manual-equipment checker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<String>,
    pub amount: f64,
    pub ports: Vec<ActivityPort>,
    pub devices: Vec<DeviceLoad>,
}

impl BlueprintActivity {
    pub(crate) fn from_row(
        row: &ProductionRow<'_>,
        demand: &ProductionDemand<'_>,
    ) -> Result<Self, ExtractError> {
        let mut activity = Self {
            mechanic: row.sol.mechanic,
            kind: row.mechanic.kind,
            process: row.mechanic.process.cloned(),
            contract: None,
            amount: row.remaining(),
            ports: row
                .connections()
                .map(|(role, flow, rate)| ActivityPort {
                    role,
                    flow: flow.clone(),
                    rate,
                })
                .collect(),
            devices: vec![],
        };
        if let Some(machine) = row.mechanic.machine {
            activity.add_device(demand, machine, row.sol.amount)?;
        }
        if let Some(accumulator) = row.mechanic.accumulator {
            let balance = solar_balance_components(&demand.context(), row.mechanic)
                .ok_or_else(|| ExtractError::Mechanic("无法还原太阳能昼夜配平".into()))?;
            if balance.recommended_accumulators != 0. {
                activity.add_device(
                    demand,
                    accumulator,
                    row.sol.amount * balance.recommended_accumulators,
                )?;
            }
        }
        Ok(activity)
    }

    fn add_device(
        &mut self,
        demand: &ProductionDemand<'_>,
        entity: &IdWithQuality,
        equivalents: f64,
    ) -> Result<(), ExtractError> {
        if !equivalents.is_finite() || equivalents <= 0. {
            return Err(ExtractError::Mechanic(format!(
                "机制 #{} 的设备用量无效",
                self.mechanic.0
            )));
        }
        self.devices.push(DeviceLoad {
            entity: entity.clone(),
            equivalents,
            footprint: entity_footprint_from_store(demand.delivery.store, &entity.id),
            placements: Vec::new(),
        });
        Ok(())
    }
}

impl ProductionDemand<'_> {
    /// Instantiate the recipe-and-logistics contract used by the standard
    /// material planners. This is where a single network per fluid and
    /// choices of beacon banks, belts and recycling reserves start to apply.
    pub fn material_plan(
        &self,
        options: &crate::LayoutOptions,
    ) -> Result<FactoryPlan, ExtractError> {
        Ok(crate::extract::material_plan(self, options)?.plan)
    }

    /// Resolve a standalone equipment block. An aging row requires a real
    /// selected container. The LP amount is the stock being aged; its value
    /// already includes the effective lifetime of the selected quality.
    pub fn equipment_plan(&self, container: Option<&str>) -> Result<FactoryPlan, ExtractError> {
        self.equipment_plan_for(container, self.activities().map(|r| r.sol.mechanic))
    }

    /// Select by original activity, never by a material or machine name.
    /// Unselected activities retain their complete signed obligations.
    pub fn equipment_plan_for(
        &self,
        container: Option<&str>,
        onsite: impl IntoIterator<Item = MechanicId>,
    ) -> Result<FactoryPlan, ExtractError> {
        let mut selected = std::collections::HashSet::new();
        for id in onsite {
            if !selected.insert(id) {
                return Err(ExtractError::Mechanic(format!("重复布置机制 #{}", id.0)));
            }
        }
        let mut plan = FactoryPlan {
            name: self.label().to_owned(),
            profile_id: self.delivery.store.profile_id(),
            inferred_fuels: self.inferred_fuels.clone(),
            ..Default::default()
        };
        let mut inventory = false;
        for row in self.activities() {
            let mut activity = BlueprintActivity::from_row(row, self)?;
            if !selected.remove(&activity.mechanic) {
                plan.offsite.push(activity);
                continue;
            }
            row.require_single_fluid_fuel()?;
            match (row.mechanic.kind, row.mechanic.item) {
                (MechanicKind::Spoil, Some(item)) => {
                    inventory = true;
                    check_quality(self.delivery.store, &item.quality)
                        .map_err(ExtractError::Mechanic)?;
                    let name = container.ok_or_else(|| {
                        ExtractError::Mechanic(
                            "没有可用于存放待腐物品的容器，请检查物流科技与设备。".into(),
                        )
                    })?;
                    let slots = self
                        .registry
                        .storage_slots(name)
                        .and_then(|slots| {
                            let c = self
                                .delivery
                                .store
                                .entity(name)?
                                .component::<ContainerComponent>()?;
                            (usize::from(c.inventory_size) == slots
                                && !matches!(
                                    c.inventory_type,
                                    Some(
                                        InventoryType::WithWeightLimit
                                            | InventoryType::WithCustomStackSize
                                    )
                                ))
                            .then_some(slots)
                        })
                        .ok_or_else(|| {
                            ExtractError::Mechanic(format!(
                                "无法确认「{name}」的可用性或普通堆叠容量。"
                            ))
                        })?;
                    let stack = self
                        .delivery
                        .store
                        .item(&item.id)
                        .and_then(|r| r.component::<ItemComponent>())
                        .map(|i| i.stack_size)
                        .filter(|n| *n > 0)
                        .ok_or_else(|| {
                            ExtractError::Mechanic(format!("无法确认「{}」的堆叠上限", item.id))
                        })?;
                    activity.add_device(
                        self,
                        &IdWithQuality::new(name, NORMAL_QUALITY),
                        row.sol.amount / (slots as f64 * f64::from(stack)),
                    )?;
                }
                (MechanicKind::Generator | MechanicKind::Boiler, _) => {
                    if activity.devices.len() != 1
                        || self
                            .registry
                            .device_boxes(&activity.devices[0].entity.id)
                            .is_none()
                    {
                        return Err(ExtractError::Mechanic(format!(
                            "无法确认机制 #{} 的普通管口类型与方向。",
                            row.sol.mechanic.0
                        )));
                    }
                }
                _ => {}
            }
            if let Some(contract) = activity
                .required_check(self.delivery.store)
                .map_err(ExtractError::Mechanic)?
            {
                let original = row.mechanic;
                if original.machine.is_none()
                    || original.recipe.is_some()
                    || original
                        .modules
                        .is_some_and(|m| !m.modules.is_empty() || !m.beacons.is_empty())
                {
                    return Err(ExtractError::Mechanic(format!(
                        "机制 #{} 缺少原始设备或依赖配方、插件、信标，不能按裸机布置。",
                        row.sol.mechanic.0
                    )));
                }
                contract.check.source(row, &self.context()).map_err(|e| {
                    ExtractError::Mechanic(format!(
                        "{}，机制 #{}：{e}",
                        contract.id, row.sol.mechanic.0
                    ))
                })?;
                activity.contract = Some(contract.id.to_owned());
            }
            for device in &activity.devices {
                check_quality(self.delivery.store, &device.entity.quality)
                    .map_err(ExtractError::Mechanic)?;
                if device.footprint.is_none() {
                    return Err(ExtractError::Mechanic(format!(
                        "无法确认「{}」的占地",
                        device.entity.id
                    )));
                }
            }
            plan.installations.push(activity);
        }
        if let Some(id) = selected.iter().min() {
            return Err(ExtractError::Mechanic(format!(
                "机制 #{} 不属于可布置的有效负载",
                id.0
            )));
        }
        if plan.installations.is_empty() {
            return Err(ExtractError::Mechanic("没有需要布置的设备。".into()));
        }
        if inventory {
            plan.unverified_production.push(
                "仅布置待腐库存容量。需要补充原料、及时取出产物并预留分拣空间，尚未验证自动装卸、新鲜度和持续吞吐。".into()
            );
        }
        if plan.installations.iter().any(|a| {
            matches!(a.kind, MechanicKind::Boiler | MechanicKind::Generator)
                && a.ports.iter().any(|p| matches!(p.flow, DualVar::Item(_)))
        }) {
            plan.unverified_production
                .push("燃料需另行装卸，未布置供料和燃尽物物流。".into());
        }
        if plan.installations.iter().flat_map(|a| &a.ports).any(|p| {
            matches!(
                p.flow,
                DualVar::FluidHeat { .. } | DualVar::FluidFuel { .. }
            )
        }) {
            return Err(ExtractError::Fuel(
                "尚未确定供能设备的实际流体、温度与副产物。请在设备上指定实际燃料后重新求解。"
                    .into(),
            ));
        }
        Ok(plan)
    }
}
