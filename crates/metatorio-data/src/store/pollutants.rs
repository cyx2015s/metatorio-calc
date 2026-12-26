use super::{AIndexMap, ComponentValue as C, PrototypeGroup, PrototypeRecord};
use crate::types::EnergySource;
use std::collections::{BTreeMap, BTreeSet};

/// 只查合并后仍有效的组件。同名原型合并时，已被覆盖的排放字段不能作证。
pub(super) fn references(
    groups: &AIndexMap<PrototypeGroup, AIndexMap<String, PrototypeRecord>>,
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let components = [PrototypeGroup::Entity, PrototypeGroup::Tile]
        .into_iter()
        .filter_map(|group| groups.get(&group))
        .flat_map(|records| records.values())
        .flat_map(|record| record.components.values());
    for component in components {
        visit(component, |rates| {
            for name in rates.keys() {
                if !names.contains(name) {
                    names.insert(name.clone());
                }
            }
        });
    }
    names
}

/// 标量排放倍率不定义污染物。双能源设备的两个字典都要检查。
fn visit(component: &C, mut add: impl FnMut(&BTreeMap<String, f64>)) {
    let source = match component {
        C::EntityComponent(c) => return add(&c.emissions_per_second),
        C::AsteroidComponent(c) => return add(&c.emissions_per_second),
        C::PlantComponent(c) => return add(&c.harvest_emissions),
        C::TileComponent(c) => return add(&c.absorptions_per_second),
        C::AccumulatorComponent(c) => return add(&c.energy_source.emissions_per_minute),
        C::GeneratorComponent(c) => return add(&c.energy_source.emissions_per_minute),
        C::FusionGeneratorComponent(c) => return add(&c.energy_source.emissions_per_minute),
        C::SolarPanelComponent(c) => return add(&c.energy_source.emissions_per_minute),
        C::BurnerGeneratorComponent(c) => {
            add(&c.burner.emissions_per_minute);
            return add(&c.energy_source.emissions_per_minute);
        }
        C::FusionReactorComponent(c) => {
            add(&c.burner.emissions_per_minute);
            return add(&c.energy_source.emissions_per_minute);
        }
        C::AgriculturalTowerComponent(c) => &c.energy_source,
        C::AsteroidCollectorComponent(c) => &c.energy_source,
        C::BeaconComponent(c) => &c.energy_source,
        C::BoilerComponent(c) => &c.energy_source,
        C::CraftingMachineComponent(c) => &c.energy_source,
        C::InserterComponent(c) => &c.energy_source,
        C::LabComponent(c) => &c.energy_source,
        C::LoaderComponent(c) => match &c.energy_source {
            Some(source) => source,
            None => return,
        },
        C::MiningDrillComponent(c) => &c.energy_source,
        C::OffshorePumpComponent(c) => &c.energy_source,
        C::PumpComponent(c) => &c.energy_source,
        C::ReactorComponent(c) => &c.energy_source,
        _ => return,
    };
    add(match source {
        EnergySource::Void => return,
        EnergySource::Electric(c) => &c.emissions_per_minute,
        EnergySource::Burner(c) => &c.emissions_per_minute,
        EnergySource::Heat(c) => &c.emissions_per_minute,
        EnergySource::Fluid(c) => &c.emissions_per_minute,
    });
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
            "fusion-reactor": {"fusion": {
                "burner": {"emissions_per_minute": {"burn": 1}},
                "energy_source": {"emissions_per_minute": {"grid": 2}}
            }},
            "furnace": {"kiln": {"energy_source": {
                "type": "burner", "emissions_per_minute": {"smoke": 1}
            }}},
            "boiler": {"heater": {"energy_source": {
                "type": "heat", "emissions_per_minute": {"steam": 1}
            }}},
            "mining-drill": {"drill": {"energy_source": {
                "type": "fluid", "emissions_per_minute": {"vapor": 1}
            }}}
        }))
        .unwrap();
        for name in ["burn", "grid", "smoke", "steam", "vapor"] {
            assert!(store.knows_pollutant(name), "{name}");
        }
    }
}
