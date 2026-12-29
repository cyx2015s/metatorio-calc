//! A partial row is editable. Once both prototypes are known, an impossible
//! machine/recipe or drill/resource pair must not yield a production column.
use crate::{MechanicId, RuntimeError};
use metatorio_core::{
    mechanic::{MechanicComponents, MechanicKind},
    modules::ModuleHost,
};
use metatorio_data::crafting::RecipeMismatch;
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::{
    CraftingMachineComponent, MiningDrillComponent, RecipeComponent, ResourceEntityComponent,
};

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

/// A sparse catalog component holds the same grade intersections used by
/// the scalar and full expansions. Do not offer a machine for an impossible
/// port, or reinterpret the recipe without its missing input.
fn recipe<'a>(
    store: &'a PrototypeStore,
    name: &str,
) -> Result<Option<&'a RecipeComponent>, RuntimeError> {
    let Some(record) = store.get(PrototypeGroup::Recipe, name) else {
        return Ok(None);
    };
    record
        .recipe_inlets()
        .map_err(|reason| RuntimeError::InvalidValue(reason.to_owned()))?;
    Ok(record.component::<RecipeComponent>())
}

/// Physical choices for a manual row. Only production with a recipe or
/// a resource further constrains the family by work. An unfinished row
/// may select any machine of its role. Missing legacy categories do not
/// prove a mismatch, unlike automatic planning which requires a positive match.
pub fn allowed_machines(
    store: &PrototypeStore,
    kind: MechanicKind,
    selection: &str,
) -> Result<Vec<String>, RuntimeError> {
    let mut choices: Vec<_> = match kind {
        MechanicKind::Recipe => {
            let recipe = recipe(store, selection)?;
            store
                .query::<CraftingMachineComponent>()
                .filter(|(machine, _)| {
                    machine.group == PrototypeGroup::Entity
                        && recipe.is_none_or(|r| machine.recipe_machine(selection, r).is_ok())
                        && super::profile::retired_fixed_recipe(store, &machine.name).is_none()
                })
                .map(|(machine, _)| machine.name.clone())
                .collect()
        }
        MechanicKind::Mining => {
            let resource = resource(store, selection)?;
            store
                .query::<MiningDrillComponent>()
                .filter(|(machine, drill)| {
                    machine.group == PrototypeGroup::Entity
                        && resource.is_none_or(|r| drill.supports_resource(r) != Some(false))
                })
                .map(|(machine, _)| machine.name.clone())
                .collect()
        }
        _ => {
            let family = crate::prototype::equipment(kind)
                .ok_or(RuntimeError::InvalidOperation("该机制没有可单独更改的设备"))?;
            store
                .group(PrototypeGroup::Entity)
                .filter(|record| family.accepts(*record))
                .map(|record| record.name.clone())
                .collect()
        }
    };
    choices.sort_unstable();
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
            if let Some(recipe) = recipe(store, &selected.id)?
                && let Some(record) = store.entity(machine)
            {
                let host = record
                    .recipe_machine(&selected.id, recipe)
                    .map_err(|reason| {
                        let reason = match reason {
                            RecipeMismatch::Category => "制造类别不匹配".to_string(),
                            RecipeMismatch::Fixed(name) => format!("设备固定使用配方 {name}"),
                            RecipeMismatch::FluidInput => "设备缺少配方流体输入口".to_string(),
                            RecipeMismatch::InputSlots(error) => fluid_slot_error("输入", error),
                            RecipeMismatch::OutputSlots(error) => fluid_slot_error("输出", error),
                            RecipeMismatch::SharedSlot => {
                                "配方的流体输入和输出占用了同一槽位".to_string()
                            }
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

fn fluid_slot_error(direction: &str, error: metatorio_data::crafting::FluidSlotError) -> String {
    use metatorio_data::crafting::FluidSlotError;
    let detail = match error {
        FluidSlotError::OutOfRange { index, available } => {
            format!("指定第 {index} 个，设备仅有 {available} 个")
        }
        FluidSlotError::Occupied { index } => format!("第 {index} 个被重复占用"),
        FluidSlotError::Capacity {
            required,
            available,
        } => format!("需要 {required} 个，设备仅有 {available} 个"),
    };
    format!("配方流体{direction}槽位不匹配（{detail}）")
}

pub(super) fn check(
    store: &PrototypeStore,
    id: MechanicId,
    row: MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    if let Some(machine) = row.machine.filter(|m| !m.id.is_empty())
        && let Some(family) = crate::prototype::equipment(row.kind)
        && let Some(record) = store.entity(&machine.id)
    {
        family
            .check(record)
            .map_err(|reason| RuntimeError::InvalidValue(format!("机制 {}：{reason}", id.0)))?;
    }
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
