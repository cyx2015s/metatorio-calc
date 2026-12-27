//! reducer 之前的原型名校验。
//!
//! `set-recipe: "not-a-real-recipe"` 这类输入应在查找编辑目标前拒绝。旧行为是**静默写入
//! 垃圾**并返回 `changed: true`。对 LLM agent 尤其危险：它会把幻觉出的名字
//! 当成成功。
//!
//! 这里在 [`crate::solve::Runtime::dispatch`] 进入 reducer 之前，用项目当前
//! 上下文校验消息里引用的原型名（配方 / 机器 / 资源 / 物品 / 流体 / 科技 /
//! 星球 / 品质）。**拿不到 store 时跳过**（项目还没绑定游戏数据，不应阻塞）。
//!
//! **删除类动作只校验「原型是否存在」，不校验「是否真的在列表里」**：后者是 GUI
//! 重复操作时的正常幂等（`retain` 找不到就报「无变化」，不算错误），但一个**不存在
//! 的名字**必须报错——同样因为 `retain` 是静默 no-op，调用方（尤其 LLM）会以为删掉
//! 了，而那条设置/条目依旧生效。

use metatorio_core::{BeaconConfig, DualVar, Fuel, IdWithQuality, Mechanic};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};

use crate::document::{AutoBeaconPlan, ExternalInput, FlowTarget, TargetExpression};
use crate::id::MechanicId;
use crate::message::{
    AppMessage, ExternalInputAction, FactoryAction, FactoryContextAction, FlowAction,
    MechanicAction, MiningMechanicAction, ModuleAction, PlanningAction, ProjectAction,
    RecipeMechanicAction, TargetAction, TargetExpressionAction, TemperatureEdit,
};
use crate::state::RuntimeError;

mod category;

/// 校验一条消息里引用的原型名。只校验**本次要写入的字段**——文档里已有的
/// 其它引用（可能来自别的上下文/旧 modpack）不受影响。
pub fn validate_message(store: &PrototypeStore, message: &AppMessage) -> Result<(), RuntimeError> {
    match message {
        // 撤销/重做不改写任何带原型名的字段，无需校验。
        AppMessage::Application(_) | AppMessage::History(_) => Ok(()),
        AppMessage::Project { action, .. } => validate_project(store, action),
        AppMessage::Settings {
            action: crate::SettingAction::Set(action),
            ..
        } => {
            crate::SettingKey::for_edit(action)?;
            validate_project(store, action)
        }
        AppMessage::Settings { .. } | AppMessage::DisableIncompatible { .. } => Ok(()),
        AppMessage::Factory { action, .. } => validate_factory(store, action),
        AppMessage::Universe { action, .. } => validate_universe(store, action),
    }
}

fn validate_location(
    store: &PrototypeStore,
    location: &metatorio_core::Location,
) -> Result<(), RuntimeError> {
    match location {
        metatorio_core::Location::Planet(name) => {
            require(store, PrototypeGroup::Planet, "星球", name)
        }
        metatorio_core::Location::Space => Ok(()),
    }
}

fn validate_budgets(
    store: &PrototypeStore,
    budgets: &[crate::analysis::Budget],
    located: bool,
) -> Result<(), RuntimeError> {
    indicators(store, budgets.iter().map(|b| &b.metric), located)
}

fn require_pollutant(store: &PrototypeStore, name: &str) -> Result<(), RuntimeError> {
    if store.knows_pollutant(name) {
        Ok(())
    } else {
        Err(missing("排放物", name))
    }
}

/// A budget can outlive both its editor and the original context. Check
/// built-in and extension metrics at the same boundary for every snapshot.
/// A valid but unused machine can have coefficient zero. A misspelled
/// machine or quality must never silently turn a cap into 0 <= max.
pub(crate) fn indicators<'a>(
    store: &PrototypeStore,
    metrics: impl IntoIterator<Item = &'a crate::analysis::Indicator>,
    located: bool,
) -> Result<(), RuntimeError> {
    use crate::analysis::{Indicator, Measure};
    for metric in metrics {
        let definition = match metric {
            Indicator::Linear(definition) => definition,
            Indicator::Machine(machine) => {
                require_id(store, PrototypeGroup::Entity, "机器", machine)?;
                continue;
            }
            Indicator::Pollution(name) => {
                require_pollutant(store, name)?;
                continue;
            }
            Indicator::Supply(resource) => {
                if resource.location.is_some() != located {
                    return Err(RuntimeError::InvalidValue(
                        "普通工厂的外供预算不带地点，宇宙工厂的外供预算需指定地点".into(),
                    ));
                }
                if let Some(location) = &resource.location {
                    validate_location(store, location)?;
                }
                require_flow(store, &resource.flow)?;
                continue;
            }
            Indicator::Cost | Indicator::ExternalCost | Indicator::Power | Indicator::Machines => {
                continue;
            }
        };
        definition.validate()?;
        definition.validate_scope(located)?;
        for term in &definition.terms {
            if let Some(location) = &term.location {
                validate_location(store, location)?;
            }
            match &term.measure {
                Measure::Machine(machine) => {
                    require_id(store, PrototypeGroup::Entity, "机器", machine)?;
                }
                Measure::Recipe(recipe) => {
                    require_id(store, PrototypeGroup::Recipe, "配方", recipe).map_err(|error| {
                        RuntimeError::InvalidValue(format!(
                            "线性指标“{}”（{}）：{error}",
                            definition.label, definition.id
                        ))
                    })?;
                }
                Measure::NetInput(flow) | Measure::NetOutput(flow) | Measure::Supply(flow) => {
                    require_flow(store, flow)?;
                    // Legacy virtual flows use open names. New indicator
                    // definitions also check their prototype-backed filters.
                    // A typo here otherwise turns a binding limit into 0 <= cap.
                    match flow {
                        DualVar::FluidHeat { filter } | DualVar::FluidFuel { filter }
                            if !filter.is_empty() =>
                        {
                            require(store, PrototypeGroup::Fluid, "流体", filter)?;
                        }
                        DualVar::Pollution { name } => {
                            require_pollutant(store, name)?;
                        }
                        DualVar::ItemFuel { category, .. }
                        | DualVar::ItemFuelSupply { category, .. } => {
                            for name in category {
                                require(store, PrototypeGroup::FuelCategory, "燃料类别", name)?;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_universe(
    store: &PrototypeStore,
    action: &crate::message::UniverseAction,
) -> Result<(), RuntimeError> {
    use crate::message::UniverseAction;
    match action {
        UniverseAction::SetBudgets { budgets, .. } => validate_budgets(store, budgets, true),
        UniverseAction::AddLocalMechanic { location, .. }
        | UniverseAction::SetMechanicLocation { location, .. } => {
            validate_location(store, location)
        }
        UniverseAction::AddRocketExport { location, item }
        | UniverseAction::AddOrbitalDrop { location, item } => {
            validate_location(store, location)?;
            require_id(store, PrototypeGroup::Item, "物品", item)
        }
        UniverseAction::SetTransportItem { item, .. } => {
            require_id(store, PrototypeGroup::Item, "物品", item)
        }
        UniverseAction::Mechanic { action, .. } => validate_mechanic(store, action),
        UniverseAction::SetExternalPrices { prices } => prices.iter().try_for_each(|price| {
            validate_location(store, &price.flow.location)?;
            require_flow(store, &price.flow.flow)
        }),
        UniverseAction::AddTargetExpressionTerm { flow, .. }
        | UniverseAction::SetTargetExpressionTermFlow { flow, .. }
        | UniverseAction::AddTarget { flow, .. }
        | UniverseAction::AddExternalInput { flow, .. }
        | UniverseAction::SetExternalInputFlow { flow, .. } => {
            validate_location(store, &flow.location)?;
            require_flow(store, &flow.flow)
        }
        UniverseAction::SetTargetFlow { flow, .. } => {
            validate_location(store, &flow.location)?;
            require_flow(store, &flow.flow)
        }
        _ => Ok(()),
    }
}

fn missing(kind: &str, name: &str) -> RuntimeError {
    RuntimeError::InvalidValue(format!("{kind} {name} 不存在于当前游戏上下文"))
}

// A profile is a decision, not an alias. Never rebind old rows, milestones
// or constraints to a recipe with different inputs or throughput.
fn retired_recipe(store: &PrototypeStore, name: &str) -> Option<String> {
    let target = store.recipe_replacement(name)?;
    Some(format!(
        "当前规则已将配方 {name} 替换为 {target}，请核对后重新选择"
    ))
}

fn retired_fixed_recipe(store: &PrototypeStore, machine: &str) -> Option<String> {
    let assembler = store
        .entity(machine)?
        .component::<metatorio_data::AssemblingMachineComponent>()?;
    let issue = retired_recipe(store, &assembler.fixed_recipe)?;
    Some(format!("设备 {machine} 的固定配方已失效。{issue}"))
}

/// Reject a retired recipe, including a machine's fixed recipe, in a force's
/// projected context. Check enabled rows before filtering out idle loads.
/// Pass `None` when the caller supplies its own row identifier in diagnostics.
/// This checks only recipe replacements, not general machine compatibility.
pub fn check_profile_row(
    store: &PrototypeStore,
    id: impl Into<Option<MechanicId>>,
    row: &Mechanic,
) -> Result<(), RuntimeError> {
    if store.has_recipe_replacements()
        && let Mechanic::Recipe(m) = row
        && !m.recipe.id.is_empty()
        && let Some(issue) = retired_recipe(store, &m.recipe.id)
            .or_else(|| retired_fixed_recipe(store, &m.machine.id))
    {
        return Err(RuntimeError::InvalidValue(match id.into() {
            Some(id) => format!("机制 {}：{issue}", id.0),
            None => issue,
        }));
    }
    Ok(())
}

// Candidate exports and publications may bypass the solver. Check original
// IDs before enumeration renumbers them, or writeback allocates new IDs.
pub(crate) fn factory_profile(
    store: &PrototypeStore,
    factory: &crate::FactoryDocument,
    preserve: bool,
    plan: &[Mechanic],
) -> Result<(), RuntimeError> {
    if store.has_recipe_replacements() {
        if preserve {
            for e in factory.mechanics.iter().filter(|e| e.enabled) {
                check_profile_row(store, e.id, &e.mechanic)?;
            }
        }
        for row in plan {
            check_profile_row(store, None, row)?;
        }
    }
    Ok(())
}

pub(crate) fn universe_profile(
    store: &PrototypeStore,
    universe: &crate::UniverseDocument,
    preserve: bool,
    plan: &[metatorio_core::LocatedMechanic],
) -> Result<(), RuntimeError> {
    if store.has_recipe_replacements() {
        if preserve {
            for e in universe.mechanics.iter().filter(|e| e.enabled) {
                check_located_profile_row(store, e.id, &e.mechanic)?;
            }
        }
        for row in plan {
            check_located_profile_row(store, None, row)?;
        }
    }
    Ok(())
}

pub(crate) fn check_located_profile_row(
    store: &PrototypeStore,
    id: impl Into<Option<MechanicId>>,
    row: &metatorio_core::LocatedMechanic,
) -> Result<(), RuntimeError> {
    if let metatorio_core::LocatedMechanic::Local(local) = row {
        check_profile_row(store, id, &local.mechanic)?;
    }
    Ok(())
}

fn require(
    store: &PrototypeStore,
    group: PrototypeGroup,
    kind: &str,
    name: &str,
) -> Result<(), RuntimeError> {
    if store.get(group, name).is_some() {
        Ok(())
    } else if group == PrototypeGroup::Recipe
        && let Some(issue) = retired_recipe(store, name)
    {
        Err(RuntimeError::InvalidValue(issue))
    } else {
        Err(missing(kind, name))
    }
}

fn require_id(
    store: &PrototypeStore,
    group: PrototypeGroup,
    kind: &str,
    id: &IdWithQuality,
) -> Result<(), RuntimeError> {
    require(store, group, kind, &id.id)?;
    require_quality(store, &id.quality)
}

fn require_tile(store: &PrototypeStore, tile: &str) -> Result<(), RuntimeError> {
    require(store, PrototypeGroup::Tile, "地格", tile)
}

/// 可销毁物品的地格：必须带 `destroys_dropped_items`（原版的岩浆）。
///
/// 这是「不是随便找个地格就能把东西扔进去」的守卫——判据来自原型数据，
/// 不是我们规定的。
fn require_disposal_tile(store: &PrototypeStore, tile: &str) -> Result<(), RuntimeError> {
    require_tile(store, tile)?;
    let can_destroy = metatorio_core::planet::tile_capabilities(store, tile)
        .is_some_and(|tile| tile.destroys_dropped_items);
    if can_destroy {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!(
            "地格 {tile} 不能销毁物品（原型没有 destroys_dropped_items）"
        )))
    }
}

/// 品质名必须在该仓库的品质顺序里（仓库没有品质原型时不做限制）。
fn require_quality(store: &PrototypeStore, quality: &str) -> Result<(), RuntimeError> {
    let order = store.quality_order();
    if order.is_empty() || order.iter().any(|candidate| candidate == quality) {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!(
            "品质 {quality} 不存在于当前游戏上下文"
        )))
    }
}

fn require_fuel(store: &PrototypeStore, fuel: &Option<Fuel>) -> Result<(), RuntimeError> {
    match fuel {
        None => Ok(()),
        Some(Fuel::Item { item }) => require_id(store, PrototypeGroup::Item, "物品", item),
        Some(Fuel::Fluid { fluid, .. }) => require(store, PrototypeGroup::Fluid, "流体", fluid),
    }
}

/// A stored row can predate both its current prototype pack and the editor's
/// validation. Leave unfinished cards editable, but diagnose an invalid active
/// machine even when another provider could satisfy every target.
pub(crate) fn configured_machine(
    store: &PrototypeStore,
    id: MechanicId,
    row: &Mechanic,
) -> Result<(), RuntimeError> {
    category::check(store, id, row)?;
    let Some(fuel) = row.references().fuel else {
        return Ok(());
    };
    match row {
        Mechanic::Recipe(m) if m.recipe.id.is_empty() => return Ok(()),
        Mechanic::Mining(m) if m.resource.is_empty() => return Ok(()),
        Mechanic::Boiler(m) if m.fluid.is_empty() => {
            let filter = store
                .entity(&m.boiler.id)
                .and_then(|r| r.component::<metatorio_data::BoilerComponent>())
                .and_then(|b| b.fluid_box.filter.as_deref());
            if filter.is_none_or(str::is_empty) {
                return Ok(());
            }
        }
        _ => {}
    }
    burner_choice(store, id, row, fuel)
}

/// Check the prospective fuel before a typed edit mutates the card. An empty
/// machine or a machine with another kind of energy source has no such burner.
pub(crate) fn burner_choice(
    store: &PrototypeStore,
    id: MechanicId,
    row: &Mechanic,
    fuel: &Fuel,
) -> Result<(), RuntimeError> {
    use metatorio_data::types::EnergySource;
    use metatorio_data::{
        BoilerComponent, CraftingMachineComponent, FusionReactorComponent, MiningDrillComponent,
        ReactorComponent,
    };
    let Some(machine) = row.references().machine else {
        return Ok(());
    };
    let Some(entity) = store.entity(&machine.id) else {
        return Ok(());
    };
    let source = match row {
        Mechanic::Recipe(_) => entity
            .component::<CraftingMachineComponent>()
            .map(|m| &m.energy_source),
        Mechanic::Mining(_) => entity
            .component::<MiningDrillComponent>()
            .map(|m| &m.energy_source),
        Mechanic::Boiler(_) => entity
            .component::<BoilerComponent>()
            .map(|m| &m.energy_source),
        Mechanic::Reactor(_) => entity
            .component::<ReactorComponent>()
            .map(|m| &m.energy_source),
        _ => None,
    };
    let burner = match (source, row) {
        (Some(EnergySource::Burner(b)), _) => Some(b),
        (_, Mechanic::FusionReactor(_)) => entity
            .component::<FusionReactorComponent>()
            .map(|m| &m.burner),
        _ => None,
    };
    let Some(burner) = burner else {
        return Ok(());
    };
    let (name, result) = match fuel {
        Fuel::Item { item } => (
            &item.id,
            metatorio_core::energy::burner_item(store, burner, &item.id).map(|_| ()),
        ),
        Fuel::Fluid { fluid, .. } => (fluid, Err("燃烧室只接受物品燃料")),
    };
    result.map_err(|reason| {
        RuntimeError::InvalidValue(format!(
            "机制 #{} 的 {} 不能使用燃料 {name}，{reason}。请改选兼容燃料或恢复自动供给。",
            id.0, machine.id
        ))
    })
}

fn validate_project(store: &PrototypeStore, action: &ProjectAction) -> Result<(), RuntimeError> {
    match action {
        ProjectAction::SetReactorNeighbours { estimates } => {
            for name in estimates.keys() {
                require(store, PrototypeGroup::Entity, "反应堆", name)?;
                let entity = store.entity(name).unwrap();
                if !entity.has("ReactorComponent") && !entity.has("FusionReactorComponent") {
                    return Err(RuntimeError::InvalidValue(format!("{name} 不是反应堆")));
                }
            }
            Ok(())
        }
        ProjectAction::SetQualityLimit {
            quality: Some(quality),
        } => require_quality(store, quality),
        ProjectAction::SetMajorQuality { quality } => require_quality(store, quality),
        ProjectAction::SetSolver { solver } => {
            if solver.is_available() {
                Ok(())
            } else {
                Err(RuntimeError::InvalidValue(solver.unavailable_reason()))
            }
        }

        ProjectAction::AddMilestone {
            node: metatorio_core::Accessible::Recipe(name),
            ..
        }
        | ProjectAction::SetMilestoneUnlocked {
            node: metatorio_core::Accessible::Recipe(name),
            ..
        } => {
            if let Some(issue) = retired_recipe(store, name) {
                return Err(RuntimeError::InvalidValue(issue));
            }
            Ok(())
        }
        ProjectAction::SetRecipeProductivity { productivity } => {
            require(store, PrototypeGroup::Recipe, "配方", &productivity.recipe)
        }
        ProjectAction::SetInfiniteTechLevel { level } => {
            require(store, PrototypeGroup::Technology, "科技", &level.tech)
        }
        // 退役配方仍是已知名称，允许清理旧存档的手工覆盖。
        ProjectAction::RemoveRecipeProductivity { recipe } => {
            if store.recipe_replacement(recipe).is_some() {
                return Ok(());
            }
            require(store, PrototypeGroup::Recipe, "配方", recipe)
        }
        ProjectAction::RemoveInfiniteTechLevel { tech } => {
            require(store, PrototypeGroup::Technology, "科技", tech)
        }
        ProjectAction::Planning(planning) => validate_planning(store, planning),
        _ => Ok(()),
    }
}

fn validate_planning(store: &PrototypeStore, action: &PlanningAction) -> Result<(), RuntimeError> {
    match action {
        PlanningAction::AddMachinePreference { machine } => {
            require_id(store, PrototypeGroup::Entity, "机器", machine)
        }
        PlanningAction::AddEnumeratedModule { module } => {
            require_id(store, PrototypeGroup::Item, "插件", module)
        }
        // 删除只查「原型是否存在」，不查「是否在列表里」（理由见模块文档）。
        // 实测踩到过：`remove-enumerated-module` 传 `speed-module-99` 时静默「成功」，
        // 调用方以为已排除，而计划里那条插件依旧生效。
        PlanningAction::RemoveMachinePreference { machine } => {
            require_id(store, PrototypeGroup::Entity, "机器", machine)
        }
        // 同族的「排序」也带机器名。它本来就不是静默失败（reducer 会报
        // `machine preference was not found`），但那个措辞会被读成「不在列表里」——
        // 名字写错与条目真的不在列表里是两件事，先按存在性报错才分得清。
        PlanningAction::ReorderMachinePreference { machine, .. } => {
            require_id(store, PrototypeGroup::Entity, "机器", machine)
        }
        PlanningAction::RemoveEnumeratedModule { module } => {
            require_id(store, PrototypeGroup::Item, "插件", module)
        }
        PlanningAction::SetEnumeratedBeacon { plan, .. } => validate_beacon_plan(store, plan),
        PlanningAction::EnumeratedBeaconModule { action, .. } => validate_module(store, action),
        // 「使用最佳插件」的品质由调用方显式给出（运行时不做推断），必须存在于
        // 当前上下文——品质解锁 ≠ 可量产，所以既不默认也不放宽。
        PlanningAction::UseBestModules { quality } => require_quality(store, quality),
        _ => Ok(()),
    }
}

fn validate_beacon_plan(store: &PrototypeStore, plan: &AutoBeaconPlan) -> Result<(), RuntimeError> {
    for beacon in &plan.module_config.beacons {
        require_id(store, PrototypeGroup::Entity, "插件塔", &beacon.beacon)?;
        for (module, _) in &beacon.modules {
            require_id(store, PrototypeGroup::Item, "插件", module)?;
        }
    }
    Ok(())
}

fn validate_factory(store: &PrototypeStore, action: &FactoryAction) -> Result<(), RuntimeError> {
    match action {
        FactoryAction::SetBudgets { budgets, .. } => validate_budgets(store, budgets, false),
        FactoryAction::Context(context) => match context {
            FactoryContextAction::SetPlanet { planet } => match planet {
                Some(planet) => require(store, PrototypeGroup::Planet, "星球", planet),
                None => Ok(()),
            },
            FactoryContextAction::SetSurface { surface } => match surface {
                Some(surface) => require(store, PrototypeGroup::Surface, "地表", surface),
                None => Ok(()),
            },
            FactoryContextAction::SetDebug { .. } => Ok(()),
        },
        FactoryAction::Mechanic { action, .. } => validate_mechanic(store, action),
        // 目标 / 目标表达式 / 外部输入里都带 `DualVar`：写错物品或流体名以前会被
        // **原样写进文档**（实测 `add-to-external-input` 传 `not-a-real-item` 时那份
        // 外部输入确实进了文档、自动规划还照常报成功），所以这里逐条校验。
        FactoryAction::Target(action) => match action {
            TargetAction::Add { target } => validate_target(store, target),
            TargetAction::SetFlow { flow, .. } => require_flow(store, flow),
            _ => Ok(()),
        },
        FactoryAction::TargetExpression(action) => match action {
            TargetExpressionAction::Add { expression } => validate_expression(store, expression),
            TargetExpressionAction::SetTermFlow { flow, .. } => require_flow(store, flow),
            _ => Ok(()),
        },
        FactoryAction::ExternalInput(action) => match action {
            ExternalInputAction::SetPrices { prices } => prices
                .iter()
                .try_for_each(|price| require_flow(store, &price.flow)),
            ExternalInputAction::Add { input } => validate_external_input(store, input),
            ExternalInputAction::SetFlow { flow, .. } => require_flow(store, flow),
            _ => Ok(()),
        },
        FactoryAction::Flow(action) => match action {
            FlowAction::AddToTarget { flow, .. } | FlowAction::AddToExternalInput { flow, .. } => {
                require_flow(store, flow)
            }
            // `RequestSuggestions` 是**未实现**的变体：让 app 层报「未实现」更有用，
            // 不必先在这里判名字（schema 里也自述了这一点）。
            FlowAction::RequestSuggestions { .. } => Ok(()),
        },
        _ => Ok(()),
    }
}

/// 流（`DualVar`）里引用的原型名必须存在于当前上下文：物品 / 实体（资源、机器）/
/// 流体。其余变体是**虚拟流**（电、热、污染、燃料流与筛选用流），没有对应原型。
///
/// `Unknown` 是 `Default` 留下的占位：`FlowTarget` / `ExternalInput` 都带
/// `#[serde(default)]`，漏填 `flow` 的消息能反序列化成功、然后把这个占位写进文档，
/// 所以它必须报错而不是放行。
pub(crate) fn require_flow(store: &PrototypeStore, flow: &DualVar) -> Result<(), RuntimeError> {
    let result = match flow {
        DualVar::VirtualScience(name) => require_science_pack(store, name),
        DualVar::Item(item) => require_id(store, PrototypeGroup::Item, "物品", item),
        DualVar::Entity(entity) => require_id(store, PrototypeGroup::Entity, "实体", entity),
        DualVar::Fluid { name, .. } => require(store, PrototypeGroup::Fluid, "流体", name),
        DualVar::HeatAt { temperature } if !temperature.0.is_finite() || temperature.0 <= 15. => {
            Err(RuntimeError::InvalidValue(
                "供热温度必须高于 15 ℃；未指定温度请使用普通热量".into(),
            ))
        }
        DualVar::Unknown => Err(RuntimeError::InvalidValue(
            "流未指定：目标 / 外部输入必须给出具体的物品、流体或实体".to_string(),
        )),
        _ => Ok(()),
    };
    result.map_err(|error| {
        let mut diagnostic = crate::Diagnostic::new("invalid-flow", error.to_string());
        diagnostic.flows.push(flow.clone());
        RuntimeError::Diagnostic(Box::new(diagnostic))
    })
}

fn validate_target(store: &PrototypeStore, target: &FlowTarget) -> Result<(), RuntimeError> {
    require_flow(store, &target.flow)
}

fn require_science_pack(store: &PrototypeStore, name: &str) -> Result<(), RuntimeError> {
    require(store, PrototypeGroup::Item, "科研包", name)?;
    if metatorio_core::science::science_pack_names(store).contains(name) {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!(
            "物品 {name} 不是实验室或科技使用的科研包"
        )))
    }
}

fn validate_expression(
    store: &PrototypeStore,
    expression: &TargetExpression,
) -> Result<(), RuntimeError> {
    for term in &expression.terms {
        require_flow(store, &term.flow)?;
    }
    Ok(())
}

fn validate_external_input(
    store: &PrototypeStore,
    input: &ExternalInput,
) -> Result<(), RuntimeError> {
    require_flow(store, &input.flow)
}

pub(crate) fn validate_heat_temperature(
    temperature: Option<f64>,
    floor: f64,
) -> Result<(), RuntimeError> {
    if temperature.is_some_and(|t| !t.is_finite() || t <= floor) {
        return Err(RuntimeError::InvalidValue(format!(
            "供热温度必须高于 {floor} ℃"
        )));
    }
    Ok(())
}

fn validate_mechanic(store: &PrototypeStore, action: &MechanicAction) -> Result<(), RuntimeError> {
    match action {
        MechanicAction::SetTemperature(TemperatureEdit::Heat(t)) => {
            validate_heat_temperature(*t, 15.)
        }
        MechanicAction::SetTemperature(_) => Ok(()),
        MechanicAction::Recipe(action) => match action {
            RecipeMechanicAction::SetRecipe { recipe } => {
                require_id(store, PrototypeGroup::Recipe, "配方", recipe)
            }
            RecipeMechanicAction::SetMachine { machine } => {
                require_id(store, PrototypeGroup::Entity, "机器", machine)?;
                if let Some(issue) = retired_fixed_recipe(store, &machine.id) {
                    return Err(RuntimeError::InvalidValue(issue));
                }
                Ok(())
            }
            RecipeMechanicAction::SetFuel { fuel } => require_fuel(store, fuel),
            RecipeMechanicAction::SetFuelTemperature { .. } => Ok(()),
            RecipeMechanicAction::Module(action) => validate_module(store, action),
        },
        MechanicAction::Mining(action) => match action {
            MiningMechanicAction::SetResource { resource } => {
                require(store, PrototypeGroup::Entity, "资源", resource)
            }
            MiningMechanicAction::SetMachine { machine } => {
                require_id(store, PrototypeGroup::Entity, "采矿机", machine)
            }
            MiningMechanicAction::SetFuel { fuel } => require_fuel(store, fuel),
            MiningMechanicAction::SetFuelTemperature { .. } => Ok(()),
            MiningMechanicAction::Module(action) => validate_module(store, action),
        },
        MechanicAction::Spoil(action) => match action {
            crate::message::SpoilMechanicAction::SetItem { item } => {
                require_id(store, PrototypeGroup::Item, "物品", item)
            }
        },
        MechanicAction::TileExtract(action) => match action {
            crate::message::TileExtractMechanicAction::SetTile { tile } => {
                require_tile(store, tile)?;
                if metatorio_core::planet::tile_capabilities(store, tile)
                    .is_some_and(|tile| tile.fluid.is_some())
                {
                    Ok(())
                } else {
                    Err(RuntimeError::InvalidValue(format!(
                        "地格 {tile} 不能抽取流体（原型没有有效 fluid）"
                    )))
                }
            }
            crate::message::TileExtractMechanicAction::SetMachine { machine } => {
                require_id(store, PrototypeGroup::Entity, "抽取机械", machine)
            }
        },
        MechanicAction::TileDispose(action) => match action {
            crate::message::TileDisposeMechanicAction::SetTile { tile } => {
                require_disposal_tile(store, tile)
            }
            crate::message::TileDisposeMechanicAction::SetItem { item } => {
                require_id(store, PrototypeGroup::Item, "物品", item)
            }
        },
        MechanicAction::Plant(action) => match action {
            crate::message::PlantMechanicAction::SetSeed { seed } => {
                require_id(store, PrototypeGroup::Item, "种子", seed)
            }
        },
        MechanicAction::ItemFuel(action) => match action {
            crate::message::ItemFuelMechanicAction::SetItem { item } => {
                require_id(store, PrototypeGroup::Item, "物品", item)
            }
        },
        MechanicAction::VirtualScience(action) => match action {
            crate::message::ItemFuelMechanicAction::SetItem { item } => {
                require_science_pack(store, &item.id)?;
                require_quality(store, &item.quality)
            }
        },
        MechanicAction::ItemLaunch(action) => match action {
            crate::message::ItemLaunchMechanicAction::SetItem { item } => {
                require_id(store, PrototypeGroup::Item, "物品", item)
            }
            crate::message::ItemLaunchMechanicAction::SetWeightMode { .. } => Ok(()),
        },
        MechanicAction::Generator(action) => match action {
            crate::message::GeneratorMechanicAction::SetGenerator { generator } => {
                require_id(store, PrototypeGroup::Entity, "发电机", generator)?;
                category::generator(store, &generator.id).map(|_| ())
            }
            crate::message::GeneratorMechanicAction::SetFluid { fluid } => {
                require(store, PrototypeGroup::Fluid, "流体", fluid)
            }
            crate::message::GeneratorMechanicAction::SetTemperature { .. } => Ok(()),
        },
        MechanicAction::Boiler(action) => match action {
            crate::message::BoilerMechanicAction::SetBoiler { boiler } => {
                require_id(store, PrototypeGroup::Entity, "锅炉", boiler)
            }
            crate::message::BoilerMechanicAction::SetFluid { fluid } => {
                require(store, PrototypeGroup::Fluid, "流体", fluid)
            }
            crate::message::BoilerMechanicAction::SetTemperature { .. } => Ok(()),
            crate::message::BoilerMechanicAction::SetOutputTemperature { .. } => Ok(()),
            crate::message::BoilerMechanicAction::SetHeatTemperature { temperature } => {
                validate_heat_temperature(*temperature, 15.)
            }
            crate::message::BoilerMechanicAction::SetFuel { fuel } => require_fuel(store, fuel),
            crate::message::BoilerMechanicAction::SetFuelTemperature { .. } => Ok(()),
        },
        MechanicAction::Reactor(action) => match action {
            crate::message::ReactorMechanicAction::SetReactor { reactor } => {
                require_id(store, PrototypeGroup::Entity, "反应堆", reactor)
            }
            crate::message::ReactorMechanicAction::SetFuel { fuel } => require_fuel(store, fuel),
            crate::message::ReactorMechanicAction::SetNeighbours { .. } => Ok(()),
        },
        MechanicAction::FusionReactor(action) => match action {
            crate::message::ReactorMechanicAction::SetReactor { reactor } => {
                require_component(store, reactor, "FusionReactorComponent")
            }
            crate::message::ReactorMechanicAction::SetFuel { fuel } => require_fuel(store, fuel),
            crate::message::ReactorMechanicAction::SetNeighbours { .. } => Ok(()),
        },
        MechanicAction::FusionGenerator(action) => match action {
            crate::message::FusionGeneratorMechanicAction::SetGenerator { generator } => {
                require_component(store, generator, "FusionGeneratorComponent")
            }
            crate::message::FusionGeneratorMechanicAction::SetTemperature { .. } => Ok(()),
        },
        MechanicAction::Solar(action) => match action {
            crate::message::SolarMechanicAction::SetSolarPanel { solar_panel } => {
                require_id(store, PrototypeGroup::Entity, "太阳能板", solar_panel)
            }
            crate::message::SolarMechanicAction::SetAccumulator { accumulator } => {
                require_id(store, PrototypeGroup::Entity, "蓄电器", accumulator)
            }
        },
        MechanicAction::FluidFuel(action) => match action {
            crate::message::FluidFuelMechanicAction::SetFluid { fluid } => {
                require(store, PrototypeGroup::Fluid, "流体", fluid)
            }
        },
        MechanicAction::FluidHeat(action) => match action {
            crate::message::FluidHeatMechanicAction::SetFluid { fluid } => {
                require(store, PrototypeGroup::Fluid, "流体", fluid)
            }
            crate::message::FluidHeatMechanicAction::SetTemperature { .. } => Ok(()),
        },
    }
}

pub(crate) enum ModuleSite<'a> {
    Recipe(&'a IdWithQuality, &'a IdWithQuality),
    Mining(&'a IdWithQuality),
    Plan(crate::BeaconLayoutStrategy),
}

impl ModuleSite<'_> {
    pub(crate) fn automatic(&self) -> bool {
        matches!(self, Self::Plan(strategy) if *strategy != crate::BeaconLayoutStrategy::Custom)
    }
}

fn module<'a>(
    store: &'a PrototypeStore,
    id: &IdWithQuality,
) -> Result<&'a metatorio_data::ModuleComponent, RuntimeError> {
    require_quality(store, &id.quality)?;
    store
        .item(&id.id)
        .and_then(|record| record.component())
        .ok_or_else(|| missing("插件", &id.id))
}

/// Validate the complete replacement against the actual recipient before
/// writing anything. Clearing a stale config also works without game data.
pub(crate) fn module_config(
    store: Option<&PrototypeStore>,
    site: ModuleSite<'_>,
    config: &metatorio_core::ModuleConfig,
) -> Result<(), RuntimeError> {
    use metatorio_core::modules::ModuleHost;

    if config.modules.is_empty() && config.beacons.is_empty() {
        return Ok(());
    }
    let store = store.ok_or(RuntimeError::InvalidOperation(
        "游戏数据不可用，无法校验整套插件配置",
    ))?;
    let (machine, recipe) = match site {
        ModuleSite::Recipe(machine, recipe) => (machine, Some(recipe)),
        ModuleSite::Mining(machine) => (machine, None),
        ModuleSite::Plan(strategy) => {
            // resolve_auto_beacon_plan reads only towers. Automatic layouts
            // use the first row as one tower and infer its count and share.
            if !config.modules.is_empty() {
                return Err(RuntimeError::InvalidOperation(
                    "插件塔规划模板没有机器插件槽",
                ));
            }
            if strategy != crate::BeaconLayoutStrategy::Custom {
                automatic_layout(store, config.beacons.iter())?;
            }
            return validate_towers(store, &config.beacons);
        }
    };
    require_quality(store, &machine.quality)?;
    let device = store
        .entity(&machine.id)
        .ok_or_else(|| missing("设备", &machine.id))?;
    let host = if let Some(r) = recipe {
        let m = device
            .component()
            .ok_or_else(|| missing("制造机", &machine.id))?;
        let recipe = if r.id.is_empty() || config.modules.is_empty() {
            None
        } else {
            Some(
                store
                    .get(PrototypeGroup::Recipe, &r.id)
                    .and_then(|record| record.component())
                    .ok_or_else(|| missing("配方", &r.id))?,
            )
        };
        ModuleHost::Crafting(m, recipe)
    } else {
        ModuleHost::Drill(
            device
                .component()
                .ok_or_else(|| missing("采矿机", &machine.id))?,
        )
    };
    let receiver = host.receiver();
    if !config.beacons.is_empty() && receiver.is_some_and(|r| !r.uses_beacon_effects) {
        return Err(RuntimeError::InvalidOperation("该设备不接收插件塔效果"));
    }
    if !config.modules.is_empty() {
        if receiver.is_some_and(|r| !r.uses_module_effects) {
            return Err(RuntimeError::InvalidOperation("该设备不接收机器插件效果"));
        }
        let slots = host.slots(store, &machine.quality);
        if config.modules.len() > slots {
            return Err(RuntimeError::InvalidValue(format!(
                "{} 只有 {slots} 个插件槽",
                machine.id
            )));
        }
        for id in &config.modules {
            if !host.accepts(module(store, id)?) {
                return Err(RuntimeError::InvalidValue(format!(
                    "设备或配方不支持插件 {}",
                    id.id
                )));
            }
        }
    }
    // Machine edits have always treated a tower id + quality as unique.
    // Custom plans, in contrast, can supply distinct module mixes in separate
    // rows for the same tower. The resolver consumes each of those rows.
    let mut seen = std::collections::HashSet::new();
    for tower in &config.beacons {
        let id = &tower.beacon;
        if !seen.insert(id) {
            return Err(RuntimeError::InvalidValue(format!(
                "插件塔 {}（{}）重复",
                id.id, id.quality
            )));
        }
    }
    validate_towers(store, &config.beacons)
}

fn tower_limit(b: &BeaconConfig, limit: usize) -> Result<(), RuntimeError> {
    let used = b
        .modules
        .iter()
        .try_fold(0usize, |n, (_, count)| n.checked_add(*count));
    if used.is_none_or(|n| n > limit) {
        return Err(RuntimeError::InvalidValue(format!(
            "插件塔 {} 的插件总数超过 {limit} 槽",
            b.beacon.id
        )));
    }
    Ok(())
}

fn known_slots(store: &PrototypeStore, tower: &BeaconConfig) -> Option<usize> {
    let id = &tower.beacon;
    store
        .entity(&id.id)?
        .component::<metatorio_data::BeaconComponent>()?;
    require_quality(store, &id.quality).ok()?;
    Some(crate::beacon_strategy::effective_beacon_module_slots(
        store, id,
    ))
}

/// Effect aggregation also computes each tower's slots × all affecting towers.
pub(crate) fn effect_count<'a>(
    store: &PrototypeStore,
    towers: impl Iterator<Item = &'a BeaconConfig>,
) -> Result<(), RuntimeError> {
    let overflow = || RuntimeError::InvalidValue("插件塔或塔内插件总数溢出".into());
    let mut total = 0usize;
    let mut max_slots = 0;
    for tower in towers {
        total = total.checked_add(tower.count).ok_or_else(overflow)?;
        max_slots = max_slots.max(known_slots(store, tower).unwrap_or(0));
    }
    max_slots.checked_mul(total).ok_or_else(overflow)?;
    Ok(())
}

/// A scalar edit may repair a legacy overload in stages. Only a reduction
/// in available slots or an increase in modules must fit immediately.
pub(crate) fn tower_edit(
    store: &PrototypeStore,
    site: ModuleSite<'_>,
    towers: &[BeaconConfig],
    index: usize,
    next: &BeaconConfig,
) -> Result<(), RuntimeError> {
    let old = &towers[index];
    effect_count(
        store,
        towers
            .iter()
            .enumerate()
            .map(|(i, b)| if i == index { next } else { b }),
    )?;
    let Some(slots) = known_slots(store, next) else {
        return Ok(());
    };
    if next.count > old.count
        || next
            .modules
            .iter()
            .zip(&old.modules)
            .any(|(a, b)| a.1 < b.1)
        || (next.beacon != old.beacon
            && known_slots(store, old).is_some_and(|before| before < slots))
    {
        return Ok(());
    }
    tower_limit(
        next,
        if site.automatic() {
            slots
        } else {
            slots * next.count
        },
    )
}

/// Switching a legacy custom plan must not hide rows or truncate modules.
/// Without a known tower and quality there is no proven single-tower limit.
pub(crate) fn automatic_layout<'a>(
    store: &PrototypeStore,
    mut towers: impl Iterator<Item = &'a BeaconConfig>,
) -> Result<(), RuntimeError> {
    let Some(b) = towers.next() else {
        return Ok(());
    };
    if towers.next().is_some() {
        return Err(RuntimeError::InvalidOperation("自动布局只支持一行单塔配置"));
    }
    if let Some(slots) = known_slots(store, b) {
        tower_limit(b, slots)?;
    }
    Ok(())
}

fn validate_towers(store: &PrototypeStore, towers: &[BeaconConfig]) -> Result<(), RuntimeError> {
    effect_count(store, towers.iter())?;
    for b in towers {
        let id = &b.beacon;
        if b.count == 0 || !b.share.is_finite() || b.share <= 0.0 {
            return Err(RuntimeError::InvalidValue(
                "插件塔数量与共享比例必须为有限正数".into(),
            ));
        }
        require_quality(store, &id.quality)?;
        let tower = store
            .entity(&id.id)
            .and_then(|record| record.component::<metatorio_data::BeaconComponent>())
            .ok_or_else(|| missing("插件塔", &id.id))?;
        let host = metatorio_core::modules::ModuleHost::Beacon(tower);
        tower_limit(b, host.slots(store, &id.quality) * b.count)?;
        for (item, _) in &b.modules {
            if !host.accepts(module(store, item)?) {
                return Err(RuntimeError::InvalidValue(format!(
                    "插件塔 {} 不支持插件 {}",
                    id.id, item.id
                )));
            }
        }
    }
    Ok(())
}

fn validate_module(store: &PrototypeStore, action: &ModuleAction) -> Result<(), RuntimeError> {
    match action {
        // Whole replacements need the recipient and a no-op comparison.
        // apply_module_action validates them together with the target.
        ModuleAction::ReplaceConfig { .. } => Ok(()),
        ModuleAction::SetModuleSlot {
            module: Some(module),
            ..
        } => require_id(store, PrototypeGroup::Item, "插件", module),
        ModuleAction::AddBeacon { beacon } | ModuleAction::SetBeacon { value: beacon, .. } => {
            require_id(store, PrototypeGroup::Entity, "插件塔", beacon)
        }
        ModuleAction::AddBeaconModule { module, .. }
        | ModuleAction::SetBeaconModule { value: module, .. } => {
            require_id(store, PrototypeGroup::Item, "插件", module)
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_flows_preserve_complete_identity_in_diagnostics() {
        for flow in [
            DualVar::Item(IdWithQuality::new("missing-item", "normal")),
            DualVar::Fluid {
                name: "missing-fluid".into(),
                temperature: [165, 500],
            },
            DualVar::VirtualScience("coal".into()),
            DualVar::HeatAt {
                temperature: metatorio_core::dual_var::HeatTemperature(15.0),
            },
            DualVar::Unknown,
        ] {
            let error = require_flow(&store(), &flow).unwrap_err();
            let diagnostic = crate::Diagnostic::from(error);
            assert_eq!(diagnostic.code, "invalid-flow");
            assert_eq!(diagnostic.flows, vec![flow]);
            assert!(!diagnostic.message.contains("DualVar::"));
            let json = serde_json::to_value(&diagnostic).unwrap();
            assert_eq!(
                serde_json::from_value::<crate::Diagnostic>(json).unwrap(),
                diagnostic
            );
        }
    }
    use serde_json::json;

    fn store() -> PrototypeStore {
        PrototypeStore::load(&json!({
            "item": {
                "coal": { "type": "item", "name": "coal" },
                "speed-module-3": { "type": "module", "name": "speed-module-3", "category": "speed" }
            },
            "fluid": { "water": { "type": "fluid", "name": "water" } },
            "recipe": {
                "gear": { "type": "recipe", "name": "gear", "energy_required": 1.0,
                          "ingredients": [], "results": [], "enabled": true }
            },
            "assembling-machine": {
                "assembler": { "type": "assembling-machine", "name": "assembler",
                               "crafting_categories": ["crafting"], "crafting_speed": 1.0 }
            },
            "beacon": {
                "beacon": { "type": "beacon", "name": "beacon", "module_slots": 2,
                            "distribution_effectivity": 1.0 }
            },
            "quality": { "normal": { "name": "normal", "level": 0 } },
            "technology": { "tech": { "type": "technology", "name": "tech" } },
            "planet": { "nauvis": { "type": "planet", "name": "nauvis" } }
        }))
        .expect("dump 加载失败")
    }

    fn mechanic_action(action: MechanicAction) -> AppMessage {
        AppMessage::Factory {
            project: crate::id::ProjectId(1),
            factory: crate::id::FactoryId(1),
            action: FactoryAction::Mechanic {
                mechanic: crate::id::MechanicId(1),
                action,
            },
        }
    }

    #[test]
    fn unknown_recipe_and_machine_are_rejected() {
        let store = store();
        let bad_recipe = mechanic_action(MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
            recipe: IdWithQuality::new("not-a-real-recipe", "normal"),
        }));
        assert!(validate_message(&store, &bad_recipe).is_err());

        let bad_machine =
            mechanic_action(MechanicAction::Recipe(RecipeMechanicAction::SetMachine {
                machine: IdWithQuality::new("not-a-real-machine", "normal"),
            }));
        assert!(validate_message(&store, &bad_machine).is_err());
    }

    #[test]
    fn known_names_and_qualities_pass() {
        let store = store();
        let ok = mechanic_action(MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
            recipe: IdWithQuality::new("gear", "normal"),
        }));
        assert!(validate_message(&store, &ok).is_ok());

        let bad_quality =
            mechanic_action(MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
                recipe: IdWithQuality::new("gear", "legendary"),
            }));
        assert!(validate_message(&store, &bad_quality).is_err());

        let fuel = mechanic_action(MechanicAction::Recipe(RecipeMechanicAction::SetFuel {
            fuel: Some(Fuel::Item {
                item: IdWithQuality::new("coal", "normal"),
            }),
        }));
        assert!(validate_message(&store, &fuel).is_ok());

        let bad_fuel = mechanic_action(MechanicAction::Recipe(RecipeMechanicAction::SetFuel {
            fuel: Some(Fuel::Fluid {
                fluid: "not-a-real-fluid".to_string(),
                temperature: None,
            }),
        }));
        assert!(validate_message(&store, &bad_fuel).is_err());
    }

    #[test]
    fn unknown_module_and_beacon_are_rejected() {
        let store = store();
        let bad_module = mechanic_action(MechanicAction::Recipe(RecipeMechanicAction::Module(
            ModuleAction::SetModuleSlot {
                slot: 0,
                module: Some(IdWithQuality::new("not-a-real-module", "normal")),
            },
        )));
        assert!(validate_message(&store, &bad_module).is_err());

        let bad_beacon = mechanic_action(MechanicAction::Recipe(RecipeMechanicAction::Module(
            ModuleAction::AddBeacon {
                beacon: IdWithQuality::new("not-a-real-beacon", "normal"),
            },
        )));
        assert!(validate_message(&store, &bad_beacon).is_err());

        let ok = mechanic_action(MechanicAction::Recipe(RecipeMechanicAction::Module(
            ModuleAction::AddBeacon {
                beacon: IdWithQuality::new("beacon", "normal"),
            },
        )));
        assert!(validate_message(&store, &ok).is_ok());
    }

    #[test]
    fn project_settings_are_validated() {
        let store = store();
        let bad_tech = AppMessage::Project {
            project: crate::id::ProjectId(1),
            action: ProjectAction::SetInfiniteTechLevel {
                level: crate::document::InfiniteTechLevel {
                    tech: "not-a-real-tech".to_string(),
                    level: 1,
                },
            },
        };
        assert!(validate_message(&store, &bad_tech).is_err());

        let bad_recipe = AppMessage::Project {
            project: crate::id::ProjectId(1),
            action: ProjectAction::SetRecipeProductivity {
                productivity: crate::document::RecipeProductivity {
                    recipe: "not-a-real-recipe".to_string(),
                    productivity: 0.1,
                },
            },
        };
        assert!(validate_message(&store, &bad_recipe).is_err());

        let bad_planet = AppMessage::Factory {
            project: crate::id::ProjectId(1),
            factory: crate::id::FactoryId(1),
            action: FactoryAction::Context(FactoryContextAction::SetPlanet {
                planet: Some("not-a-real-planet".to_string()),
            }),
        };
        assert!(validate_message(&store, &bad_planet).is_err());
    }

    /// 删除枚举插件：名字不存在要报错（否则是静默 no-op，调用方以为「已排除」），
    /// 但名字存在、只是**不在列表里**必须照旧放行——重复删除是 GUI 的正常幂等，
    /// 不能因为加了校验就把「删一个本来就没有的东西」变成错误。
    #[test]
    fn removing_enumerated_module_checks_existence_only() {
        let store = store();
        let remove = |name: &str| AppMessage::Project {
            project: crate::id::ProjectId(1),
            action: ProjectAction::Planning(PlanningAction::RemoveEnumeratedModule {
                module: IdWithQuality::new(name, "normal"),
            }),
        };

        // 存在的插件：不管在不在枚举列表里（校验拿不到列表），都必须放行。
        assert!(validate_message(&store, &remove("speed-module-3")).is_ok());
        // 不存在的插件：报错，并说清是哪个名字。
        let error = validate_message(&store, &remove("speed-module-99")).unwrap_err();
        assert!(error.to_string().contains("speed-module-99"), "{error}");
    }

    /// 另外三个「按名字删」的动作同一口径：名字必须在当前上下文里存在。
    /// 它们的 reducer 分支也都是 `retain` —— 名字写错就是静默 no-op。
    #[test]
    fn removing_settings_checks_existence_only() {
        let store = store();
        let project = |action: ProjectAction| AppMessage::Project {
            project: crate::id::ProjectId(1),
            action,
        };

        // 配了配方产能 / 无限科技等级 / 机器偏好之后，再删掉它们。
        let ok_recipe = project(ProjectAction::RemoveRecipeProductivity {
            recipe: "gear".to_string(),
        });
        assert!(validate_message(&store, &ok_recipe).is_ok());
        let bad_recipe = project(ProjectAction::RemoveRecipeProductivity {
            recipe: "not-a-real-recipe".to_string(),
        });
        assert!(validate_message(&store, &bad_recipe).is_err());

        let ok_tech = project(ProjectAction::RemoveInfiniteTechLevel {
            tech: "tech".to_string(),
        });
        assert!(validate_message(&store, &ok_tech).is_ok());
        let bad_tech = project(ProjectAction::RemoveInfiniteTechLevel {
            tech: "not-a-real-tech".to_string(),
        });
        assert!(validate_message(&store, &bad_tech).is_err());

        let ok_machine = project(ProjectAction::Planning(
            PlanningAction::RemoveMachinePreference {
                machine: IdWithQuality::new("assembler", "normal"),
            },
        ));
        assert!(validate_message(&store, &ok_machine).is_ok());
        let bad_machine = project(ProjectAction::Planning(
            PlanningAction::RemoveMachinePreference {
                machine: IdWithQuality::new("not-a-real-machine", "normal"),
            },
        ));
        assert!(validate_message(&store, &bad_machine).is_err());

        // 排序同族：名字写错时按「不存在于当前上下文」报错，而不是等 reducer 报
        // 「machine preference was not found」（那会被读成「不在列表里」）。
        let ok_reorder = project(ProjectAction::Planning(
            PlanningAction::ReorderMachinePreference {
                machine: IdWithQuality::new("assembler", "normal"),
                position: 0,
            },
        ));
        assert!(validate_message(&store, &ok_reorder).is_ok());
        let bad_reorder = project(ProjectAction::Planning(
            PlanningAction::ReorderMachinePreference {
                machine: IdWithQuality::new("not-a-real-machine", "normal"),
                position: 0,
            },
        ));
        let error = validate_message(&store, &bad_reorder).unwrap_err();
        assert!(error.to_string().contains("not-a-real-machine"), "{error}");
    }

    /// 目标 / 外部输入 / 目标表达式里带的 `DualVar` 也要校验：物品与流体必须在当前
    /// 上下文里存在，虚拟流放行，`Unknown`（`#[serde(default)]` 漏填 `flow` 时的占位）
    /// 必须报错。以前这些名字会被**原样写进文档**：实测 `add-to-external-input` 传
    /// `not-a-real-item`，那条外部输入确实进了文档，自动规划还照常报成功。
    #[test]
    fn flows_reference_existing_prototypes() {
        let store = store();
        let factory = |action: FactoryAction| AppMessage::Factory {
            project: crate::id::ProjectId(1),
            factory: crate::id::FactoryId(1),
            action,
        };
        let item = |id: &str| DualVar::Item(IdWithQuality::new(id, "normal"));
        let fluid = |name: &str| DualVar::Fluid {
            name: name.to_string(),
            temperature: [15, 15],
        };
        let target = |flow: DualVar| FlowTarget {
            id: crate::id::TargetId(1),
            flow,
            amount: 1.0,
        };

        // add-to-target：存在的物品放行，写错报错。
        let ok = factory(FactoryAction::Flow(FlowAction::AddToTarget {
            flow: item("coal"),
            amount: 1.0,
        }));
        assert!(validate_message(&store, &ok).is_ok());
        let bad = factory(FactoryAction::Flow(FlowAction::AddToTarget {
            flow: item("not-a-real-item"),
            amount: 1.0,
        }));
        assert!(validate_message(&store, &bad).is_err());

        // add-to-external-input：流体同理。
        let ok = factory(FactoryAction::Flow(FlowAction::AddToExternalInput {
            flow: fluid("water"),
            penalty: 1.0,
        }));
        assert!(validate_message(&store, &ok).is_ok());
        let bad = factory(FactoryAction::Flow(FlowAction::AddToExternalInput {
            flow: fluid("not-a-real-fluid"),
            penalty: 1.0,
        }));
        assert!(validate_message(&store, &bad).is_err());

        // 虚拟流没有对应原型，一律放行。
        for flow in [
            DualVar::Electricity,
            DualVar::Heat,
            DualVar::heat_at(5000.),
            DualVar::Pollution {
                name: "pollution".to_string(),
            },
            DualVar::ItemFuel {
                category: vec!["chemical".to_string()],
                has_burnt_result: false,
            },
        ] {
            let message = factory(FactoryAction::Flow(FlowAction::AddToTarget {
                flow: flow.clone(),
                amount: 1.0,
            }));
            assert!(validate_message(&store, &message).is_ok(), "{flow:?}");
        }

        // Unknown 是占位：任何位置出现都要报错，而不是写进文档。
        let unknown = factory(FactoryAction::Flow(FlowAction::AddToTarget {
            flow: DualVar::Unknown,
            amount: 1.0,
        }));
        let error = validate_message(&store, &unknown).unwrap_err();
        assert!(error.to_string().contains("流未指定"), "{error}");
        assert_eq!(crate::Diagnostic::from(error).flows, vec![DualVar::Unknown]);

        // Target::Add / SetFlow。
        let ok = factory(FactoryAction::Target(TargetAction::Add {
            target: target(item("coal")),
        }));
        assert!(validate_message(&store, &ok).is_ok());
        let bad = factory(FactoryAction::Target(TargetAction::Add {
            target: target(item("not-a-real-item")),
        }));
        assert!(validate_message(&store, &bad).is_err());
        let bad = factory(FactoryAction::Target(TargetAction::SetFlow {
            target: crate::id::TargetId(1),
            flow: item("not-a-real-item"),
        }));
        assert!(validate_message(&store, &bad).is_err());

        // ExternalInput::Add / SetFlow。
        let external_input = |flow: DualVar| ExternalInput {
            id: crate::id::ExternalInputId(1),
            flow,
            penalty: 1.0,
        };
        let bad = factory(FactoryAction::ExternalInput(ExternalInputAction::Add {
            input: external_input(item("not-a-real-item")),
        }));
        assert!(validate_message(&store, &bad).is_err());
        let bad = factory(FactoryAction::ExternalInput(ExternalInputAction::SetFlow {
            input: crate::id::ExternalInputId(1),
            flow: item("not-a-real-item"),
        }));
        assert!(validate_message(&store, &bad).is_err());

        // 目标表达式：**每一个 term** 的流都要查（表达式的项就是目标的一部分）。
        let expression = |flow: DualVar| TargetExpression {
            id: crate::id::TargetExpressionId(1),
            constant: 0.0,
            terms: vec![crate::document::TargetTerm {
                id: crate::id::TargetTermId(1),
                flow,
                coefficient: 1.0,
            }],
        };
        let ok = factory(FactoryAction::TargetExpression(
            TargetExpressionAction::Add {
                expression: expression(item("coal")),
            },
        ));
        assert!(validate_message(&store, &ok).is_ok());
        let bad = factory(FactoryAction::TargetExpression(
            TargetExpressionAction::Add {
                expression: expression(item("not-a-real-item")),
            },
        ));
        assert!(validate_message(&store, &bad).is_err());
        let bad = factory(FactoryAction::TargetExpression(
            TargetExpressionAction::SetTermFlow {
                expression: crate::id::TargetExpressionId(1),
                term: crate::id::TargetTermId(1),
                flow: fluid("not-a-real-fluid"),
            },
        ));
        assert!(validate_message(&store, &bad).is_err());
    }

    #[test]
    fn tile_mechanic_selection_rejects_physically_invalid_capabilities() {
        let store = PrototypeStore::load(&serde_json::json!({
            "tile":{"water":{"fluid":"water"},"land":{},"lava":{"destroys_dropped_items":true},"bad":{"fluid":"missing"}},
            "fluid":{"water":{}}
        })).unwrap();
        for (tile, extract, dispose) in [
            ("water", true, false),
            ("land", false, false),
            ("lava", false, true),
            ("bad", false, false),
            ("missing", false, false),
        ] {
            let message = |action| AppMessage::Factory {
                project: crate::id::ProjectId(1),
                factory: crate::id::FactoryId(1),
                action: FactoryAction::Mechanic {
                    mechanic: crate::id::MechanicId(1),
                    action,
                },
            };
            let extract_message = message(MechanicAction::TileExtract(
                crate::message::TileExtractMechanicAction::SetTile { tile: tile.into() },
            ));
            let dispose_message = message(MechanicAction::TileDispose(
                crate::message::TileDisposeMechanicAction::SetTile { tile: tile.into() },
            ));
            assert_eq!(
                validate_message(&store, &extract_message).is_ok(),
                extract,
                "extract {tile}"
            );
            assert_eq!(
                validate_message(&store, &dispose_message).is_ok(),
                dispose,
                "dispose {tile}"
            );
        }
    }
}

fn require_component(
    store: &PrototypeStore,
    id: &IdWithQuality,
    component: &str,
) -> Result<(), RuntimeError> {
    require_id(store, PrototypeGroup::Entity, "聚变设备", id)?;
    if store.entity(&id.id).is_some_and(|r| r.has(component)) {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!(
            "{} 不支持 {component}",
            id.id
        )))
    }
}
