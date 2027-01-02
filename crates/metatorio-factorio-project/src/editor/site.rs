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
        tile: Option<&String>,
        location: Option<&Location>,
    ) -> Result<ProcessSite, String> {
        let env = self.factory_environment();
        let home = env.default_location();
        mode.check_site(store, location.or(home.as_ref()))?;
        let (planet, surface) = location
            .map(Location::environment)
            .unwrap_or_else(|| (env.planet.as_deref(), env.surface.as_deref()));
        let machine = mode
            .machine()
            .map(|machine| {
                store
                    .entity(&machine.id)
                    .ok_or_else(|| format!("找不到设备 {}", machine.id))
            })
            .transpose()?;
        let site = BuildSite::new(store, planet, surface, false).placed(location);
        let heating_watts = if let Some(machine) = machine
            && metatorio_core::planet::requires_heating(store, planet, surface)
        {
            metatorio_core::expand::entity_heating(machine)
        } else {
            0.
        };
        let required = mode.placement_tile(tile);
        let missing_tile = required.filter(|t| !site.permits_tile(t));
        // Report an absent tile independently. When the tile does exist,
        // the device must fit a platform where that tile is available.
        let machine_allowed = machine.is_none_or(|device| {
            if missing_tile.is_some() {
                site.allows(device)
            } else {
                site.allows_on(device, required)
            }
        });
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
