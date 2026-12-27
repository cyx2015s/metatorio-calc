//! A partial row is editable. Once both prototypes are known, an impossible
//! machine/recipe or drill/resource pair must not yield a production column.
use crate::{MechanicId, RuntimeError};
use metatorio_core::{
    mechanic::{MechanicComponents, MechanicKind},
    modules::ModuleHost,
};
use metatorio_data::crafting::RecipeMismatch;
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::{MiningDrillComponent, RecipeComponent, ResourceEntityComponent};

// Buildings also have minable results so that the player can dismantle
// them. Only a resource prototype can be the input of a mining drill.
// Missing prototypes remain editable in old documents.
pub(super) fn resource<'a>(
    store: &'a PrototypeStore,
    name: &str,
) -> Result<Option<&'a ResourceEntityComponent>, RuntimeError> {
    store
        .entity(name)
        .map(|record| {
            record
                .component::<ResourceEntityComponent>()
                .ok_or_else(|| RuntimeError::InvalidValue(format!("实体 {name} 不是采矿资源")))
        })
        .transpose()
}

/// Physical choices for a manual recipe or mining row. An unfinished row
/// may select any machine of its role. Missing legacy categories do not
/// prove a mismatch, unlike automatic planning which requires a positive match.
pub fn allowed_machines(
    store: &PrototypeStore,
    kind: MechanicKind,
    selection: &str,
) -> Result<Vec<String>, RuntimeError> {
    let entities = store.group(PrototypeGroup::Entity);
    let choices = match kind {
        MechanicKind::Recipe => {
            let recipe = store
                .get(PrototypeGroup::Recipe, selection)
                .and_then(|record| record.component::<RecipeComponent>());
            entities
                .filter(|machine| {
                    let fits = match recipe {
                        Some(recipe) => machine.recipe_machine(selection, recipe).is_ok(),
                        None => machine
                            .component::<metatorio_data::CraftingMachineComponent>()
                            .is_some(),
                    };
                    fits && super::profile::retired_fixed_recipe(store, &machine.name).is_none()
                })
                .map(|machine| machine.name.clone())
                .collect()
        }
        MechanicKind::Mining => {
            let resource = resource(store, selection)?;
            entities
                .filter(|machine| {
                    machine
                        .component::<MiningDrillComponent>()
                        .is_some_and(|drill| {
                            resource.is_none_or(|resource| {
                                drill.supports_resource(resource) != Some(false)
                            })
                        })
                })
                .map(|machine| machine.name.clone())
                .collect()
        }
        _ => {
            return Err(RuntimeError::InvalidOperation(
                "只有配方和采矿机制支持此选机查询",
            ));
        }
    };
    Ok(choices)
}

// Validate the physical pair separately from installed modules. Switching
// to a smaller compatible machine may trim slots, and other old fields may
// still need repair. Neither justifies substituting a different machine.
pub(crate) fn machine_pair<'s>(
    store: &'s PrototypeStore,
    id: MechanicId,
    row: MechanicComponents<'_>,
    machine: &str,
) -> Result<Option<ModuleHost<'s>>, RuntimeError> {
    match row.kind {
        MechanicKind::Recipe => {
            let selected = row.recipe.expect("recipe role");
            if let Some(recipe) = store
                .get(PrototypeGroup::Recipe, &selected.id)
                .and_then(|r| r.component::<RecipeComponent>())
                && let Some(record) = store.entity(machine)
            {
                let host = record
                    .recipe_machine(&selected.id, recipe)
                    .map_err(|reason| {
                        let reason = match reason {
                            RecipeMismatch::Category => "制造类别不匹配".to_string(),
                            RecipeMismatch::Fixed(name) => format!("设备固定使用配方 {name}"),
                            RecipeMismatch::FluidInput => "设备缺少配方流体输入口".to_string(),
                            RecipeMismatch::NotCrafter => "设备没有制造能力".to_string(),
                        };
                        RuntimeError::InvalidValue(format!(
                            "机制 {}：设备 {} 无法制造配方 {}（{reason}），请更换机器或配方",
                            id.0, machine, selected.id
                        ))
                    })?;
                return Ok(Some(ModuleHost::Crafting(host, Some(recipe))));
            }
        }
        MechanicKind::Mining => {
            let selected = row.resource.expect("resource role");
            if let Some(resource) = resource(store, selected)?
                && let Some(drill) = store
                    .entity(machine)
                    .and_then(|r| r.component::<MiningDrillComponent>())
            {
                if drill.supports_resource(resource) == Some(false) {
                    return Err(RuntimeError::InvalidValue(format!(
                        "机制 {}：采矿机 {} 无法开采资源 {}（需要 {} 类别），请更换采矿机或资源",
                        id.0,
                        machine,
                        selected,
                        resource.effective_category()
                    )));
                }
                return Ok(Some(ModuleHost::Drill(drill)));
            }
        }
        _ => {}
    }
    Ok(None)
}

pub(super) fn check(
    store: &PrototypeStore,
    id: MechanicId,
    row: MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    match row.kind {
        MechanicKind::Recipe | MechanicKind::Mining => {
            let host = row.machine.expect("machine role");
            if let Some(site) = machine_pair(store, id, row, &host.id)? {
                site.check_installed(store, host, row.modules.expect("module role"))
                    .map_err(|reason| {
                        RuntimeError::InvalidValue(format!(
                            "机制 {}（{}）：{reason}",
                            id.0,
                            row.recipe.map_or(host.id.as_str(), |r| r.id.as_str())
                        ))
                    })?;
            }
        }
        MechanicKind::TileExtract => {
            let host = row.machine.expect("offshore pump role");
            if let Some(pump) = store
                .entity(&host.id)
                .and_then(|r| r.component::<metatorio_data::OffshorePumpComponent>())
            {
                metatorio_core::energy::pump_load(pump, 1.).map_err(|reason| {
                    RuntimeError::InvalidValue(format!(
                        "机制 {}：海上泵 {}，{reason}",
                        id.0, host.id
                    ))
                })?;
            }
        }
        // Legacy generators could carry fluid fields even on a solid-fuel
        // device. Discarding them would silently change the model.
        MechanicKind::Generator => {
            let host = row.machine.expect("generator role");
            if let Some(burner) = generator(store, &host.id)? {
                let error = |reason: &str| {
                    RuntimeError::InvalidValue(format!(
                        "机制 {}：燃烧发电机 {}，{reason}",
                        id.0, host.id
                    ))
                };
                if row.fluid.is_some_and(|value| !value.is_empty())
                    || row.input.is_some_and(Option::is_some)
                {
                    return Err(error(
                        "使用固体燃料，不能指定流体或温度，请重选发电机以清空残留值",
                    ));
                }
                metatorio_core::energy::validate_burner_generator(burner).map_err(error)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// A known entity in a generator row must have a matching expansion.
/// Missing prototypes are handled by the normal reference checks.
pub(super) fn generator<'a>(
    store: &'a PrototypeStore,
    name: &str,
) -> Result<Option<&'a metatorio_data::BurnerGeneratorComponent>, RuntimeError> {
    let Some(entity) = store.entity(name) else {
        return Ok(None);
    };
    let burner = entity.component::<metatorio_data::BurnerGeneratorComponent>();
    if burner.is_none()
        && entity
            .component::<metatorio_data::GeneratorComponent>()
            .is_none()
    {
        return Err(RuntimeError::InvalidValue(format!(
            "实体 {name} 不支持流体或固体燃料发电"
        )));
    }
    Ok(burner)
}
