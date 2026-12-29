//! Extra constraints belong to the originating prototype, never to a layout
//! proposed by a planner. The same catalog component checks a codec round
//! trip. An ID in a saved plan cannot install code or remove a requirement.
use super::BlueprintActivity;
use crate::{
    Blueprint, ProductionRow,
    fluid_ports::{rotate_direction, rotate_offset},
    schema::{BlueprintEntity, Direction},
    topology::{self, Tile},
};
use metatorio_core::{Context, mechanic::MechanicKind};
use metatorio_data::{
    BoilerComponent, BurnerGeneratorComponent, ContainerComponent, GeneratorComponent,
    SolarPanelComponent,
    store::{Annotation, PrototypeRecord, PrototypeStore},
};
use std::collections::HashMap;

/// A trusted catalog extension for one original machine per active unit.
/// Both checks are mandatory. They can reject a site but cannot certify
/// throughput, replace a solved port or opt out of shared geometry checks.
pub trait EquipmentCheck: Send + Sync + 'static {
    /// Confirm that a unit of this solved row is one unit of the original
    /// device in the proposed mode. Check assumptions such as neighbours
    /// here, while the full mechanic and project defaults are available.
    fn source(&self, row: &ProductionRow<'_>, ctx: &Context<'_>) -> Result<(), String>;

    /// Check each assigned device in the actual layout. Also called by
    /// verify_generated with the original plan after a blueprint edit.
    fn placement(&self, device: &InstalledDevice<'_>) -> Result<(), String>;
}

/// Attach to the appropriate entities using CatalogBuilder::attach in a
/// trusted import pass. Change the stable ID if the contract changes.
pub struct EquipmentContract {
    pub(super) id: &'static str,
    pub(super) check: Box<dyn EquipmentCheck>,
}
impl Annotation for EquipmentContract {}

impl EquipmentContract {
    pub fn new(id: &'static str, check: impl EquipmentCheck) -> Result<Self, String> {
        if !id.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        {
            return Err(format!("无效的设备契约标识 {id:?}"));
        }
        Ok(Self {
            id,
            check: Box::new(check),
        })
    }

    pub fn id(&self) -> &'static str {
        self.id
    }
}

/// A read-only view of the physical assignment. Tile lookups share the
/// verifier's occupancy index even for sites containing many installations.
pub struct InstalledDevice<'a> {
    pub activity: &'a BlueprintActivity,
    pub entity: &'a BlueprintEntity,
    pub prototype: PrototypeRecord<'a>,
    pub load: f64,
    /// Oriented left, top, width and height in tiles.
    pub rect: (i32, i32, i32, i32),
    pub(super) blueprint: &'a Blueprint,
    pub(super) tiles: &'a HashMap<Tile, usize>,
}

impl InstalledDevice<'_> {
    pub fn at(&self, tile: (i32, i32)) -> Option<&BlueprintEntity> {
        self.tiles
            .get(&tile)
            .map(|&index| &self.blueprint.entities[index])
    }

    /// External tile of a north-facing prototype connector, taking the
    /// *actual* entity direction into account. Reject non-grid connectors.
    pub fn outside(&self, offset: (f64, f64), facing: Direction) -> Result<(i32, i32), String> {
        let dir = topology::dir(self.entity);
        topology::contact(
            rotate_offset(offset, dir),
            self.rect,
            rotate_direction(facing, dir),
        )
        .map(|(_, tile)| tile)
    }
}

impl BlueprintActivity {
    /// Resolve from the actual prototype, never from the ID in a proposal.
    /// A built-in role may use its own checks only for matching equipment.
    pub(super) fn required_check<'a>(
        &self,
        store: &'a PrototypeStore,
    ) -> Result<Option<&'a EquipmentContract>, String> {
        let first = self
            .devices
            .first()
            .ok_or_else(|| format!("机制 #{} 缺少主体设备", self.mechanic.0))?;
        match (self.kind, &self.process) {
            (MechanicKind::Process, Some(key)) => key.check(store, &first.entity)?,
            (MechanicKind::Process, None) | (_, Some(_)) => {
                return Err(format!("机制 #{} 的生产方式与类型不匹配", self.mechanic.0));
            }
            _ => {}
        }
        let proto = store
            .entity(&first.entity.id)
            .ok_or_else(|| format!("缺少设备原型「{}」", first.entity.id))?;
        if let Some(check) = proto.component::<EquipmentContract>() {
            if self.devices.len() != 1 || self.amount != first.equivalents {
                return Err(format!(
                    "机制 #{} 的设备契约需要单一主体和一一对应的额定负载",
                    self.mechanic.0
                ));
            }
            return Ok(Some(check));
        }
        let builtin = match self.kind {
            MechanicKind::Spoil => proto.component::<ContainerComponent>().is_some(),
            MechanicKind::Solar => proto.component::<SolarPanelComponent>().is_some(),
            MechanicKind::Generator => {
                proto.component::<GeneratorComponent>().is_some()
                    || proto.component::<BurnerGeneratorComponent>().is_some()
            }
            MechanicKind::Boiler => proto.component::<BoilerComponent>().is_some(),
            _ => false,
        };
        if builtin {
            Ok(None)
        } else {
            Err(format!(
                "独立设备区不支持机制 #{}（{:?}），原型「{}」缺少设备契约。",
                self.mechanic.0, self.kind, first.entity.id
            ))
        }
    }
}
