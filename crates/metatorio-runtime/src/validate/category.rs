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
        _ => {}
    }
    Ok(())
}
