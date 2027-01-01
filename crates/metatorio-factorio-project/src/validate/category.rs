//! A partial row is editable. Once both prototypes are known, an impossible
//! machine/recipe or drill/resource pair must not yield a production column.
use metatorio_core::{mechanic::MechanicComponents, modules::ModuleHost};
use metatorio_data::crafting::{MiningMismatch, MiningResource, RecipeMismatch};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::{CraftingMachineComponent, MiningDrillComponent, RecipeComponent};
use metatorio_factorio_model::{MechanicId, RuntimeError};

// Buildings also have minable results so that the player can dismantle
// them. Only a resource prototype can be the input of a mining drill.
// Missing prototypes remain editable in old documents.
pub(super) fn resource<'a>(
    store: &'a PrototypeStore,
    name: &str,
) -> Result<Option<MiningResource<'a>>, RuntimeError> {
    store
        .entity(name)
        .map(|record| {
            record
                .mining_resource(store)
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
    row: MechanicComponents<'_>,
) -> Result<Vec<String>, RuntimeError> {
    if !row.valid_shape() {
        return Err(RuntimeError::InvalidOperation("生产组件与机制类型不匹配"));
    }
    let family = metatorio_factorio_catalog::prototype::equipment(row.kind)
        .ok_or(RuntimeError::InvalidOperation("该机制没有可单独更改的设备"))?;
    let mut choices: Vec<_> = if let Some(work) = row.recipe {
        let selection = work.id.as_str();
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
    } else if let Some(selection) = row.resource {
        let resource = resource(store, selection)?;
        store
            .query::<MiningDrillComponent>()
            .filter(|(machine, drill)| {
                machine.group == PrototypeGroup::Entity
                    && resource.is_none_or(|r| r.check_drill(drill).is_ok())
            })
            .map(|(machine, _)| machine.name.clone())
            .collect()
    } else {
        store
            .group(PrototypeGroup::Entity)
            .filter(|record| family.accepts(*record))
            .map(|record| record.name.clone())
            .collect()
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
    if let Some(selected) = row.recipe {
        if let Some(recipe) = recipe(store, &selected.id)?
            && let Some(record) = store.entity(machine)
        {
            let host = record
                .recipe_machine(&selected.id, recipe)
                .map_err(|reason| {
                    let reason = match reason {
                        RecipeMismatch::Category => "制造类别不匹配".to_string(),
                        RecipeMismatch::Fixed(name) => format!("设备固定使用配方 {name}"),
                        RecipeMismatch::FurnaceNeedsFeed => {
                            "冶炼炉需要投入物品或流体才能启动".to_owned()
                        }
                        RecipeMismatch::ItemInputs {
                            required,
                            available,
                        } => format!("需要 {required} 个物品输入槽，只有 {available} 个"),
                        RecipeMismatch::ItemOutputs {
                            required,
                            available,
                        } => format!("需要 {required} 个物品输出槽，只有 {available} 个"),
                        RecipeMismatch::InputSlots(error) => fluid_slot_error("输入", error),
                        RecipeMismatch::OutputSlots(error) => fluid_slot_error("输出", error),
                        RecipeMismatch::NotCrafter => "设备没有制造能力".to_string(),
                    };
                    RuntimeError::InvalidValue(format!(
                        "机制 {}：设备 {} 无法制造配方 {}（{reason}），请更换机器或配方",
                        id.0, machine, selected.id
                    ))
                })?;
            return Ok(Some(ModuleHost::Crafting(host, Some(recipe))));
        }
    } else if let Some(selected) = row.resource {
        if let Some(resource) = resource(store, selected)?
            && let Some(drill) = store
                .entity(machine)
                .and_then(|r| r.component::<MiningDrillComponent>())
        {
            if let Err(reason) = resource.check_drill(drill) {
                let reason = match reason {
                    MiningMismatch::Category(category) => format!("需要 {category} 类别"),
                    MiningMismatch::FluidOutput(name) => format!("缺少可排出 {name} 的流体出口"),
                    MiningMismatch::MissingFluid => "资源未声明所需的采矿流体".into(),
                    MiningMismatch::FluidInput(name) => format!("缺少可接收 {name} 的采矿流体入口"),
                    MiningMismatch::InputTemperature(name) => {
                        format!("{name} 没有可用的采矿输入温区")
                    }
                };
                return Err(RuntimeError::InvalidValue(format!(
                    "机制 {}：采矿机 {} 无法开采资源 {}（{reason}），请更换采矿机或资源",
                    id.0, machine, selected
                )));
            }
            return Ok(Some(ModuleHost::Drill(drill)));
        }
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
    format!("配方流体{direction}口不匹配（{detail}）")
}

pub(super) fn check(
    store: &PrototypeStore,
    id: MechanicId,
    row: MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    if let Some(machine) = row.machine.filter(|m| !m.id.is_empty())
        && let Some(family) = metatorio_factorio_catalog::prototype::equipment(row.kind)
        && let Some(record) = store.entity(&machine.id)
    {
        family
            .check(record)
            .map_err(|reason| RuntimeError::InvalidValue(format!("机制 {}：{reason}", id.0)))?;
    }
    if let (Some(host), Some(modules)) = (row.machine, row.modules)
        && let Some(site) = machine_pair(store, id, row, &host.id)?
    {
        site.check_installed(store, host, modules)
            .map_err(|reason| {
                RuntimeError::InvalidValue(format!(
                    "机制 {}（{}）：{reason}",
                    id.0,
                    row.recipe.map_or(host.id.as_str(), |r| r.id.as_str())
                ))
            })?;
    }
    // An archived solid-fuel generator may carry stale fluid choices.
    // Reject them before expansion instead of deleting them.
    if let (Some(host), Some(burner)) = (row.machine, row.burner_generator(store)) {
        let error = |reason: &str| {
            RuntimeError::InvalidValue(format!("机制 {}：燃烧发电机 {}，{reason}", id.0, host.id))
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
    Ok(())
}
