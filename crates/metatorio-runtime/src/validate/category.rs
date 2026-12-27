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

pub(super) fn check(
    store: &PrototypeStore,
    id: MechanicId,
    row: MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    match row.kind {
        MechanicKind::Recipe => {
            let selected = row.recipe.expect("recipe role");
            let host = row.machine.expect("crafting machine role");
            let Some(recipe) = store
                .get(PrototypeGroup::Recipe, &selected.id)
                .and_then(|r| r.component::<RecipeComponent>())
            else {
                return Ok(());
            };
            if let Some(machine) = store.entity(&host.id) {
                let machine = machine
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
                            id.0, host.id, selected.id
                        ))
                    })?;
                ModuleHost::Crafting(machine, Some(recipe))
                    .check_installed(store, host, row.modules.expect("module role"))
                    .map_err(|reason| {
                        RuntimeError::InvalidValue(format!(
                            "机制 {}（{}）：{reason}",
                            id.0, selected.id
                        ))
                    })?;
            }
        }
        MechanicKind::Mining => {
            let selected = row.resource.expect("resource role");
            let host = row.machine.expect("drill role");
            if let Some(resource) = resource(store, selected)?
                && let Some(drill) = store
                    .entity(&host.id)
                    .and_then(|r| r.component::<MiningDrillComponent>())
            {
                if drill.supports_resource(resource) == Some(false) {
                    return Err(RuntimeError::InvalidValue(format!(
                        "机制 {}：采矿机 {} 无法开采资源 {}（需要 {} 类别），请更换采矿机或资源",
                        id.0,
                        host.id,
                        selected,
                        resource.effective_category()
                    )));
                }
                ModuleHost::Drill(drill)
                    .check_installed(store, host, row.modules.expect("module role"))
                    .map_err(|reason| {
                        RuntimeError::InvalidValue(format!(
                            "机制 {}（{}）：{reason}",
                            id.0, selected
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
