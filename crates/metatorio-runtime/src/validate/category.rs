//! A partial row is editable. Once both prototypes are known, an impossible
//! machine/recipe or drill/resource pair must not yield a production column.
use crate::{MechanicId, RuntimeError};
use metatorio_core::{Mechanic, modules::ModuleHost};
use metatorio_data::crafting::RecipeMismatch;
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::{MiningDrillComponent, RecipeComponent, ResourceEntityComponent};

pub(super) fn check(
    store: &PrototypeStore,
    id: MechanicId,
    row: &Mechanic,
) -> Result<(), RuntimeError> {
    match row {
        Mechanic::Recipe(m) => {
            let Some(recipe) = store
                .get(PrototypeGroup::Recipe, &m.recipe.id)
                .and_then(|r| r.component::<RecipeComponent>())
            else {
                return super::check_profile_row(store, id, row);
            };
            if let Some(machine) = store.entity(&m.machine.id) {
                let machine = machine
                    .recipe_machine(&m.recipe.id, recipe)
                    .map_err(|reason| {
                        if let Err(issue) = super::check_profile_row(store, id, row) {
                            return issue;
                        }
                        let reason = match reason {
                            RecipeMismatch::Category => "制造类别不匹配".to_string(),
                            RecipeMismatch::Fixed(name) => format!("设备固定使用配方 {name}"),
                            RecipeMismatch::FluidInput => "设备缺少配方流体输入口".to_string(),
                            RecipeMismatch::NotCrafter => "设备没有制造能力".to_string(),
                        };
                        RuntimeError::InvalidValue(format!(
                            "机制 {}：设备 {} 无法制造配方 {}（{reason}），请更换机器或配方",
                            id.0, m.machine.id, m.recipe.id
                        ))
                    })?;
                ModuleHost::Crafting(machine, Some(recipe))
                    .check_installed(store, &m.machine, &m.module_config)
                    .map_err(|reason| {
                        RuntimeError::InvalidValue(format!(
                            "机制 {}（{}）：{reason}",
                            id.0, m.recipe.id
                        ))
                    })?;
            }
        }
        Mechanic::Mining(m) => {
            if let Some(resource) = store.entity(&m.resource)
                && let Some(drill) = store
                    .entity(&m.machine.id)
                    .and_then(|r| r.component::<MiningDrillComponent>())
            {
                if let Some(resource) = resource.component::<ResourceEntityComponent>()
                    && drill.supports_resource(resource) == Some(false)
                {
                    return Err(RuntimeError::InvalidValue(format!(
                        "机制 {}：采矿机 {} 无法开采资源 {}（需要 {} 类别），请更换采矿机或资源",
                        id.0,
                        m.machine.id,
                        m.resource,
                        resource.effective_category()
                    )));
                }
                ModuleHost::Drill(drill)
                    .check_installed(store, &m.machine, &m.module_config)
                    .map_err(|reason| {
                        RuntimeError::InvalidValue(format!(
                            "机制 {}（{}）：{reason}",
                            id.0, m.resource
                        ))
                    })?;
            }
        }
        // Legacy generators could carry fluid fields even on a solid-fuel
        // device. Discarding them would silently change the model.
        Mechanic::Generator(m) => {
            if let Some(burner) = generator(store, &m.generator.id)? {
                let error = |reason: &str| {
                    RuntimeError::InvalidValue(format!(
                        "机制 {}：燃烧发电机 {}，{reason}",
                        id.0, m.generator.id
                    ))
                };
                if !m.fluid.is_empty() || m.temperature.is_some() {
                    return Err(error(
                        "使用固体燃料，不能指定流体或温度，请重选发电机以清空残留值",
                    ));
                }
                metatorio_core::energy::validate_burner_generator(store, burner).map_err(error)?;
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
