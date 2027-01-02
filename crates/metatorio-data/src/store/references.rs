use super::PrototypeCatalog;
use crate::types::EnergySource;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Clone)]
pub(super) struct References {
    pub(super) pollutants: BTreeSet<String>,
    pub(super) fuel_categories: BTreeSet<String>,
}

fn record<'a>(names: &mut BTreeSet<String>, values: impl IntoIterator<Item = &'a String>) {
    for name in values {
        if !names.contains(name) {
            names.insert(name.clone());
        }
    }
}

/// Only final, visible components count. A replaced component must not
/// contribute stale names to the index of a reduced catalog.
pub(super) fn collect(catalog: &PrototypeCatalog) -> References {
    let mut names = References::default();
    let mut add = |rates: &BTreeMap<String, f64>| record(&mut names.pollutants, rates.keys());
    let mut fuel = |categories: &[String]| record(&mut names.fuel_categories, categories);
    for (_, c) in catalog.query::<crate::ItemComponent>() {
        fuel(&c.fuel_categories);
    }
    for (_, c) in catalog.query::<crate::EntityComponent>() {
        add(&c.emissions_per_second);
    }
    for (_, c) in catalog.query::<crate::AsteroidComponent>() {
        add(&c.emissions_per_second);
    }
    for (_, c) in catalog.query::<crate::PlantComponent>() {
        add(&c.harvest_emissions);
    }
    for (_, c) in catalog.query::<crate::TileComponent>() {
        add(&c.absorptions_per_second);
    }
    for (_, c) in catalog.query::<crate::AccumulatorComponent>() {
        add(&c.energy_source.emissions_per_minute);
    }
    for (_, c) in catalog.query::<crate::GeneratorComponent>() {
        add(&c.energy_source.emissions_per_minute);
    }
    for (_, c) in catalog.query::<crate::FusionGeneratorComponent>() {
        add(&c.energy_source.emissions_per_minute);
    }
    for (_, c) in catalog.query::<crate::SolarPanelComponent>() {
        add(&c.energy_source.emissions_per_minute);
    }
    for (_, c) in catalog.query::<crate::BurnerGeneratorComponent>() {
        fuel(&c.burner.fuel_categories);
        add(&c.burner.emissions_per_minute);
        add(&c.energy_source.emissions_per_minute);
    }
    for (_, c) in catalog.query::<crate::FusionReactorComponent>() {
        fuel(&c.burner.fuel_categories);
        add(&c.burner.emissions_per_minute);
        add(&c.energy_source.emissions_per_minute);
    }
    let mut add_source = |source: &EnergySource| {
        add(match source {
            EnergySource::Void => return,
            EnergySource::Electric(c) => &c.emissions_per_minute,
            EnergySource::Burner(c) => {
                fuel(&c.fuel_categories);
                &c.emissions_per_minute
            }
            EnergySource::Heat(c) => &c.emissions_per_minute,
            EnergySource::Fluid(c) => &c.emissions_per_minute,
        })
    };
    for (_, c) in catalog.query::<crate::AgriculturalTowerComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::AsteroidCollectorComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::BeaconComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::BoilerComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::CraftingMachineComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::InserterComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::LabComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::LoaderComponent>() {
        if let Some(source) = &c.energy_source {
            add_source(source)
        }
    }
    for (_, c) in catalog.query::<crate::MiningDrillComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::OffshorePumpComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::PumpComponent>() {
        add_source(&c.energy_source);
    }
    for (_, c) in catalog.query::<crate::ReactorComponent>() {
        add_source(&c.energy_source);
    }
    names
}

#[cfg(test)]
mod tests {
    use crate::store::PrototypeStore;
    use serde_json::{Value, json};

    #[test]
    fn reduced_ammonia_dump_keeps_pollution_without_the_table() {
        let dump: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/ammonia-fluid-smelting.json"
        ))
        .unwrap();
        assert!(dump.get("airborne-pollutant").is_none());
        let store = PrototypeStore::load(&dump).unwrap();
        assert!(store.knows_pollutant("pollution"));
        assert!(!store.knows_pollutant("spores"));
    }

    #[test]
    fn declared_names_and_typed_references_are_both_valid() {
        let store = PrototypeStore::load(&json!({
            "airborne-pollutant": {"unused": {}},
            "assembling-machine": {"press": {
                "emissions_per_second": {"passive": -2},
                "energy_source": {"type": "electric", "emissions_per_minute": {
                    "mist": 60, "smog": -3, "trace": 0
                }}
            }},
            "plant": {"crop": {"harvest_emissions": {"spores": 1}}},
            "tile": {"soil": {"absorptions_per_second": {"dust": 0.1}}},
            "recipe": {"r": {"emissions_multiplier": 2, "emissions_per_second": {"typo": 1}}},
            "metadata": {"energy_source": {"emissions_per_minute": {"ghost": 1}}}
        }))
        .unwrap();
        for name in [
            "unused", "passive", "mist", "smog", "trace", "spores", "dust",
        ] {
            assert!(store.knows_pollutant(name), "{name}");
        }
        for name in ["", "typo", "ghost", "Mist", "pollution"] {
            assert!(!store.knows_pollutant(name), "{name}");
        }
    }

    #[test]
    fn typed_sources_include_both_halves_of_a_dual_source() {
        let store = PrototypeStore::load(&json!({
            "fuel-category": {"unused": {}},
            "fusion-reactor": {"fusion": {
                "burner": {"fuel_categories": ["cell"], "emissions_per_minute": {"burn": 1}},
                "energy_source": {"emissions_per_minute": {"grid": 2}}
            }},
            "furnace": {"kiln": {"energy_source": {
                "type": "burner", "emissions_per_minute": {"smoke": 1}
            }}},
            "boiler": {"heater": {"energy_source": {
                "type": "heat", "fuel_categories": ["ghost"], "emissions_per_minute": {"steam": 1}
            }}},
            "mining-drill": {"drill": {"energy_source": {
                "type": "fluid", "emissions_per_minute": {"vapor": 1}
            }}}
        }))
        .unwrap();
        for name in ["burn", "grid", "smoke", "steam", "vapor"] {
            assert!(store.knows_pollutant(name), "{name}");
        }
        for name in ["unused", "cell", "chemical"] {
            assert!(store.knows_fuel_category(name), "{name}");
        }
        assert!(!store.knows_fuel_category("ghost"));
    }
}
