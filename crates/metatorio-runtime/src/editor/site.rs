//! Site facts for a selected, installed operating point. The editor may
//! inspect one before adding a row, including on an otherwise empty planet.
//! No accessibility traversal, candidate enumeration or solve is needed.
use crate::{settings::fields::IgnoreSurfaceConditions, state::read::ReadScope};
use metatorio_core::{Location, planet::BuildSite, process::FrozenProcess};
use metatorio_data::store::PrototypeStore;

/// Check the physical site even in a relaxed search. An explicit
/// relaxation changes admission, never the site's heating requirement.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProcessSite {
    pub planet: Option<String>,
    pub surface: Option<String>,
    pub heating_watts: f64,
    pub missing_tile: Option<String>,
    pub machine_allowed: bool,
    pub ignore_surface_conditions: bool,
}

impl ReadScope<'_> {
    pub fn process_site(
        self,
        store: &PrototypeStore,
        mode: &FrozenProcess,
        location: Option<&Location>,
    ) -> Result<ProcessSite, String> {
        let (planet, surface) = match (self.factory_environment(), location) {
            (Some(at), None) => (at.planet.as_deref(), at.surface.as_deref()),
            (None, Some(location)) => crate::universe::environment_for(location),
            (Some(_), Some(_)) => return Err("普通工厂的工作地点由工厂设置决定".into()),
            (None, None) => return Err("请指定宇宙工厂的工作地点".into()),
        };
        let machine = store
            .entity(&mode.machine().id)
            .ok_or_else(|| format!("找不到设备 {}", mode.machine().id))?;
        let site = BuildSite::new(store, planet, surface, false);
        let heating_watts = if metatorio_core::planet::requires_heating(store, planet, surface) {
            metatorio_core::expand::entity_heating(machine)
        } else {
            0.
        };
        let required = mode.required_tile();
        let missing_tile = required.filter(|t| !site.permits_tile(t));
        // Report an absent tile independently. When the tile does exist,
        // the device must fit a platform where that tile is available.
        let machine_allowed = if missing_tile.is_some() {
            site.allows(machine)
        } else {
            site.allows_on(machine, required)
        };
        Ok(ProcessSite {
            planet: planet.map(str::to_owned),
            surface: surface.map(str::to_owned),
            heating_watts,
            missing_tile: missing_tile.map(str::to_owned),
            machine_allowed,
            ignore_surface_conditions: *self
                .setting::<IgnoreSurfaceConditions>()
                .map_err(|e| e.to_string())?,
        })
    }
}
