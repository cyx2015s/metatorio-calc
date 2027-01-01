//! 编辑消息的原型名校验。
//!
//! `select { role: "recipe", value: { id: "not-a-real-recipe", quality: "normal" } }` 这类输入应在查找编辑目标前拒绝。旧行为是**静默写入
//! 垃圾**并返回 `changed: true`。对 LLM agent 尤其危险：它会把幻觉出的名字
//! 当成成功。
//!
//! [`crate::RuntimeState::dispatch_in`] 用项目当前
//! 上下文校验消息里引用的原型名（配方 / 机器 / 资源 / 物品 / 流体 / 科技 /
//! 星球 / 品质）。未绑定游戏时仍检查本次编辑的键与作用域，允许先填写 Mod 名称。
//!
//! 按名删除设置时，World 中当前生效的完整键优先。更换 Mod 后仍可清理旧条目。
//! 未命中时再查目录，已知键允许重复删除，拼错名称或品质则报错。

use metatorio_core::dual_var::role;
use metatorio_core::{
    BeaconConfig, DualVar, Fuel, IdWithQuality, LocalActivity, Location, Processes, ResourceId,
};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_factorio_catalog::preset::SelectionEdit;

use crate::ScopeAction;
use crate::document::AutoBeaconPlan;
use crate::id::MechanicId;
use crate::message::{
    AppMessage, ExternalInputAction, FactoryContextAction, PlanningAction, SettingAction,
    TargetAction, TargetExpressionAction,
};
use crate::state::RuntimeError;
use metatorio_core::resource::Resource;
use metatorio_factorio_catalog::preset::{MechanicAction, ModuleAction, TemperatureEdit};

mod category;
pub use category::allowed_machines;
pub(crate) use category::machine_pair;
mod module_edit;
mod picker;
pub use picker::{MechanicOptions, MechanicPicker, ModuleOptions, beacon_options, module_options};
mod profile;
pub use profile::check_profile_row;
pub use profile::frame_profile;
pub(crate) use profile::{check_profile_content, scope_profile};

/// 校验一条消息里引用的原型名。只校验**本次要写入的字段**——文档里已有的
/// 其它引用（可能来自别的上下文/旧 modpack）不受影响。
/// 本函数只有目录，按名删除设置时按未命中处理。实际编辑请调用 `Runtime::dispatch`。
pub fn validate_message(store: &PrototypeStore, message: &AppMessage) -> Result<(), RuntimeError> {
    match message {
        // 撤销/重做不改写任何带原型名的字段，无需校验。
        AppMessage::Application(_) | AppMessage::History { .. } => Ok(()),
        AppMessage::Settings { action, .. } => validate_setting(store, action, false, None),
        AppMessage::Project { .. }
        | AppMessage::Inspection { .. }
        | AppMessage::DisableIncompatible { .. } => Ok(()),
        AppMessage::Edit { action, .. } => validate_edit(Some(store), action),
    }
}

/// Check exactly the same coordinates when editing offline. Installing a
/// catalog additionally resolves names. Existing placeholders can be removed.
pub(crate) fn offline(message: &AppMessage) -> Result<(), RuntimeError> {
    match message {
        AppMessage::Edit { action, .. } => validate_edit(None, action),
        _ => Ok(()),
    }
}

fn validate_edit(store: Option<&PrototypeStore>, action: &ScopeAction) -> Result<(), RuntimeError> {
    use ScopeAction::*;
    let resource = |r: &Resource| validate_resource(store, r);
    match action {
        Target(edit) => check_target(edit, resource),
        TargetExpression(edit) => check_expression(edit, resource),
        ExternalInput(edit) => check_input(edit, resource),
        SetBudgets(edit) => check_indicators(store, edit.budgets.iter().map(|b| &b.metric)),
        SetDiscoverSites(_) => Ok(()),
        Context(context) => {
            let Some(store) = store else { return Ok(()) };
            match context {
                FactoryContextAction::SetPlanet {
                    planet: Some(planet),
                } => require(store, PrototypeGroup::Planet, "星球", planet),
                FactoryContextAction::SetSurface {
                    surface: Some(surface),
                } => require(store, PrototypeGroup::Surface, "地表", surface),
                _ => Ok(()),
            }
        }
        SetMechanicLocation { location, .. } => check_site(store, location.as_ref()),
        AddMechanic { location, mechanic } => validate_initial(store, location.as_ref(), mechanic),
        Mechanic {
            action: MechanicAction::SetPeer(peer),
            ..
        } => validate_location(store, peer),
        Mechanic { action, .. } => store.map_or(Ok(()), |s| validate_mechanic(s, action)),
        ReplaceMechanic(row) => {
            check_site(store, row.location.as_ref())?;
            validate_preset(store, &row.with)
        }
        InheritSettings { .. }
        | LocalizeSettings { .. }
        | MechanicList(_)
        | Solve(_)
        | Cleanup(_)
        | SetStrictSource { .. }
        | SetStrictSink { .. }
        | SetName { .. } => Ok(()),
    }
}

fn check_site(store: Option<&PrototypeStore>, site: Option<&Location>) -> Result<(), RuntimeError> {
    site.map_or(Ok(()), |l| validate_location(store, l))
}

/// A change to the default can join previously separate price lists.
/// Compare by resolved coordinates without changing either authoring row.
pub(crate) fn unique_prices<'a>(
    default: Option<&'a Location>,
    prices: impl IntoIterator<Item = &'a Resource>,
) -> Result<(), RuntimeError> {
    let mut seen = metatorio_solver::AIndexSet::default();
    for key in prices {
        if !seen.insert(key.supply_key_at(default)) {
            return Err(crate::supply::duplicate_price(
                "同一地点和结算维度下的资源只能有一条外供价格。".into(),
            ));
        }
    }
    Ok(())
}
pub(crate) fn unique_terms<'a>(
    default: Option<&'a Location>,
    terms: impl IntoIterator<Item = &'a Resource>,
) -> Result<(), RuntimeError> {
    let mut seen = metatorio_solver::AIndexSet::default();
    for key in terms {
        if !seen.insert(key.balance_key_at(default)) {
            return Err(RuntimeError::DuplicateExpressionFlow);
        }
    }
    Ok(())
}

fn check_dimensions(
    store: Option<&PrototypeStore>,
    dimensions: &metatorio_core::dimensions::Dimensions,
) -> Result<(), RuntimeError> {
    if let Some(store) = store {
        for assignment in dimensions.iter() {
            if !metatorio_core::Processes::active(store).knows_dimension(assignment) {
                return Err(RuntimeError::InvalidValue(format!(
                    "目录未声明结算维度 {} 的成员 {}",
                    assignment.axis, assignment.member
                )));
            }
        }
    }
    Ok(())
}

pub fn validate_resource(
    store: Option<&PrototypeStore>,
    resource: &Resource,
) -> Result<(), RuntimeError> {
    if resource.flow.internal() {
        return persisted_flow(&resource.flow);
    }
    check_site(store, resource.location.as_ref())
        .and_then(|_| check_dimensions(store, &resource.dimensions))
        .and_then(|_| valid_reference(store, &resource.flow))
        .map_err(|error| invalid_flow(resource, error.to_string()))
}
/// Empty names are invalid even without a catalog. A nonempty name
/// may be an unavailable mod planet and is preserved offline.
pub fn validate_location(
    store: Option<&PrototypeStore>,
    location: &metatorio_core::Location,
) -> Result<(), RuntimeError> {
    match store {
        Some(store) => location.access_node(store).map(|_| ()),
        None => location.check(),
    }
    .map_err(RuntimeError::InvalidValue)
}

pub fn validate_budgets(
    store: &PrototypeStore,
    budgets: &[crate::budget::Budget],
) -> Result<(), RuntimeError> {
    indicators(store, budgets.iter().map(|b| &b.metric))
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
pub fn indicators<'a>(
    store: &PrototypeStore,
    metrics: impl IntoIterator<Item = &'a crate::budget::Indicator>,
) -> Result<(), RuntimeError> {
    check_indicators(Some(store), metrics)
}

fn check_indicators<'a>(
    store: Option<&PrototypeStore>,
    metrics: impl IntoIterator<Item = &'a crate::budget::Indicator>,
) -> Result<(), RuntimeError> {
    use crate::budget::{Indicator, Measure};

    let check_id = |group, kind, id: &IdWithQuality| {
        if id.id.is_empty() || id.quality.is_empty() {
            return Err(RuntimeError::InvalidValue(format!(
                "{kind}的名称和品质不能为空"
            )));
        }
        if let Some(store) = store {
            require_id(store, group, kind, id)?;
        }
        Ok(())
    };
    for metric in metrics {
        let definition = match metric {
            Indicator::Linear(definition) => definition,
            Indicator::Machine(machine) => {
                check_id(PrototypeGroup::Entity, "机器", machine)?;
                continue;
            }
            Indicator::Pollution(name) => {
                if let Some(store) = store {
                    require_pollutant(store, name)?;
                }
                continue;
            }
            Indicator::Supply(resource) => {
                validate_resource(store, resource)?;
                continue;
            }
            Indicator::Cost | Indicator::ExternalCost | Indicator::Power | Indicator::Machines => {
                continue;
            }
        };
        definition.validate()?;
        let check = |group, kind, id| {
            check_id(group, kind, id).map_err(|error| {
                RuntimeError::InvalidValue(format!(
                    "线性指标“{}”（{}）：{error}",
                    definition.label, definition.id
                ))
            })
        };
        for term in &definition.terms {
            if let Some(location) = &term.location {
                validate_location(store, location)?;
            }
            match &term.measure {
                Measure::Machine(id) => check(PrototypeGroup::Entity, "机器", id)?,
                Measure::Recipe(id) => check(PrototypeGroup::Recipe, "配方", id)?,
                Measure::Mode(key) => {
                    let Some(store) = store else { continue };
                    key.get(store).map_err(|reason| {
                        RuntimeError::InvalidValue(format!(
                            "线性指标“{}”（{}）：{reason}",
                            definition.label, definition.id
                        ))
                    })?;
                }
                Measure::Process { machine, recipe } => {
                    check(PrototypeGroup::Entity, "机器", machine)?;
                    check(PrototypeGroup::Recipe, "配方", recipe)?;
                }
                Measure::NetInput(flow) | Measure::NetOutput(flow) | Measure::Supply(flow) => {
                    validate_resource(
                        store,
                        &Resource {
                            location: term.location.clone(),
                            flow: flow.clone(),
                            dimensions: term.dimensions.clone(),
                        },
                    )?;
                    let Some(store) = store else { continue };
                    // Legacy virtual flows use open names. New indicator
                    // definitions also check their prototype-backed filters.
                    // A typo here otherwise turns a binding limit into 0 <= cap.
                    if let Some(filter) = flow.fluid_filter() {
                        require(store, PrototypeGroup::Fluid, "流体", filter)?;
                    }
                    if let Some(pollution) = flow.get::<role::Pollution>() {
                        require_pollutant(store, &pollution.name)?;
                    }
                    if let Some(categories) = flow.fuel_categories() {
                        for name in categories {
                            if !store.knows_fuel_category(name) {
                                return Err(missing("燃料类别", name));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn missing(kind: &str, name: &str) -> RuntimeError {
    RuntimeError::InvalidValue(format!("{kind} {name} 不存在于当前游戏上下文"))
}

fn require(
    store: &PrototypeStore,
    group: PrototypeGroup,
    kind: &str,
    name: &str,
) -> Result<(), RuntimeError> {
    if let Some(issue) = profile::retired(store, group, name) {
        Err(RuntimeError::InvalidValue(issue))
    } else if store.get(group, name).is_some() {
        Ok(())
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

/// 手工行允许假想地点，但仍需具备物理销毁能力。
fn can_dispose(store: &PrototypeStore, tile: &str) -> bool {
    metatorio_core::planet::tile_capabilities(store, tile)
        .is_some_and(|tile| tile.destroys_dropped_items)
}

fn require_disposal_tile(store: &PrototypeStore, tile: &str) -> Result<(), RuntimeError> {
    require_tile(store, tile)?;
    if can_dispose(store, tile) {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!(
            "地格 {tile} 不能销毁物品，请选择可销毁落物的地格或太空平台背景"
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
pub fn configured_machine(
    store: &PrototypeStore,
    id: MechanicId,
    row: &LocalActivity,
) -> Result<(), RuntimeError> {
    configured_components(store, id, row.components())
}

fn conversion_selection(
    row: metatorio_core::mechanic::MechanicComponents<'_>,
) -> Option<(PrototypeGroup, &'static str, &str)> {
    if let Some(item) = row.item.filter(|item| !item.id.is_empty()) {
        return Some((PrototypeGroup::Item, "物品", &item.id));
    }
    if row.kind.conversion().is_some()
        && let Some(name) = row.fluid.filter(|s| !s.is_empty())
    {
        return Some((PrototypeGroup::Fluid, "流体", name));
    }
    None
}

/// Publishing a new selection also requires the selected name to exist.
/// Old, unrelated rows may still refer to missing mods.
pub(crate) fn proposed_components(
    store: &PrototypeStore,
    id: MechanicId,
    row: metatorio_core::mechanic::MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    if let Some((group, label, name)) = conversion_selection(row) {
        require(store, group, label, name)?;
    }
    configured_components(store, id, row)
}

fn launch_silo<'a>(
    store: &'a PrototypeStore,
    name: &str,
) -> Result<&'a metatorio_data::RocketSiloComponent, RuntimeError> {
    require(store, PrototypeGroup::Entity, "火箭发射井", name)?;
    store
        .entity(name)
        .and_then(|r| r.component())
        .ok_or_else(|| RuntimeError::InvalidValue(format!("找不到火箭发射井 {name}")))
}

pub(crate) fn check_launch(
    store: &PrototypeStore,
    launch: &metatorio_core::LaunchChoice,
    item: &IdWithQuality,
) -> Result<(), RuntimeError> {
    let Some(name) = launch.silo() else {
        return Ok(());
    };
    let silo = launch_silo(store, name)?;
    if !item.id.is_empty() && metatorio_core::expand::launch_batch(store, &item.id, silo).is_none()
    {
        return Err(RuntimeError::InvalidValue(format!(
            "发射井 {name} 无法整件发射物品 {} 或该物品没有发射产物",
            item.id
        )));
    }
    Ok(())
}

pub fn configured_components(
    store: &PrototypeStore,
    id: MechanicId,
    row: metatorio_core::mechanic::MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    bindings(store, id, row)?;
    working_grade(store, id, row, false)
}

/// An explicit choice must be attainable. A fresh machine whose default
/// lies outside its inlet may still be completed with the next field.
pub(crate) fn draft_components(
    store: &PrototypeStore,
    id: MechanicId,
    row: metatorio_core::mechanic::MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    bindings(store, id, row)?;
    working_grade(store, id, row, true)
}

fn bindings(
    store: &PrototypeStore,
    id: MechanicId,
    row: metatorio_core::mechanic::MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    // A caller validating a layout alone has no host environment. Check
    // all declared roles here, including a missing device on a powered
    // process. The materialized instance also checks both physical sites.
    if let Some(key) = row.process {
        let mode = key
            .get(store)
            .map_err(|e| RuntimeError::InvalidValue(format!("机制 {}，{e}", id.0)))?;
        mode.check_input(row.input)
            .map_err(|e| RuntimeError::InvalidValue(format!("机制 {}，{e}", id.0)))?;
        if !mode.matches_roles(row.machine, row.item, row.peer) {
            return Err(RuntimeError::InvalidValue(format!(
                "机制 {} 的设备、物品或对端与生产方式 {key} 不符",
                id.0
            )));
        }
    }
    profile::check_refs(store, id, row.references())?;
    category::check(store, id, row)?;
    if let (Some(launch), Some(item)) = (row.launch, row.item) {
        check_launch(store, launch, item)?;
    }
    if let Some((group, label, name)) = conversion_selection(row)
        && let Some(record) = store.get(group, name)
        && let Some(input) = row.kind.conversion()
        && let Err(reason) = input.check(record)
    {
        return Err(RuntimeError::InvalidValue(format!(
            "机制 {} 的{label} {name} {reason}",
            id.0
        )));
    }
    if let Some(fluid) = row.fluid {
        check_inlet(store, id, row, fluid)?;
    }

    // Stored rows and whole-row imports do not go through the individual
    // quality pickers. Never silently interpret a quality lost in a context
    // switch as the first tier. Empty references are still editable drafts.
    let refs = row.references();
    for selected in refs.quality_ids().filter(|q| !q.id.is_empty()) {
        if let Err(error) = require_quality(store, &selected.quality) {
            return Err(RuntimeError::InvalidValue(format!(
                "机制 {}（{}）的{error}",
                id.0, selected.id
            )));
        }
    }
    let Some(fuel) = refs.fuel else {
        return Ok(());
    };
    if row.recipe.is_some_and(|recipe| recipe.id.is_empty())
        || row.resource.is_some_and(String::is_empty)
    {
        return Ok(());
    }
    if row.fluid.is_some_and(String::is_empty) && row.inlet_filter(store).is_none() {
        return Ok(());
    }
    fuel_choice(store, id, row, fuel)
}

/// Test the current *working* inlet independently from the machine's
/// fuel port. The lower endpoint proves existence for an empty field
/// during construction only. It is never installed as a new default.
pub(crate) fn working_grade(
    store: &PrototypeStore,
    id: MechanicId,
    row: metatorio_core::mechanic::MechanicComponents<'_>,
    allow_unset: bool,
) -> Result<(), RuntimeError> {
    let (Some(&input), Some(device)) = (row.input, row.machine) else {
        return Ok(());
    };
    let problem = |reason: &str| {
        RuntimeError::InvalidValue(format!("机制 {}（{}）的工作流体{reason}", id.0, device.id))
    };
    let window = match row.working_window(store) {
        Ok(Some(w)) => w,
        // Match the semantics of an automatic fuel inlet after a catalog
        // change. No grade has been asserted. Expansion still needs a
        // nonempty physical interval before it can produce a column.
        Ok(None) => return Ok(()),
        Err(e) if e.unpinned => return Ok(()),
        Err(e) => return Err(problem(e.reason)),
    };
    let [lo, hi] = window.grades;
    let sample = if allow_unset && input.is_none() {
        Some(lo)
    } else {
        input
    };
    let Some([from, _]) = window.input(sample) else {
        let grade = input
            .or(window.default_input)
            .expect("an unpinned range is valid");
        let name = if input.is_some() {
            "输入温度"
        } else {
            "默认温度"
        };
        return Err(problem(&format!(
            "{name} {grade} ℃ 不在入口温区 {lo}–{hi} ℃ 内，请指定有效的输入温度"
        )));
    };
    if let Some(&output) = row.output
        && window.heating_step(sample, output).is_none()
    {
        let reason = if let Some(target) = window.separate {
            format!("输入温度 {from} ℃ 需要低于固定出口 {target} ℃")
        } else {
            let to = output.unwrap_or(hi);
            format!("加热区间 {from} → {to} ℃ 无效，出口温度需要高于入口且不超过 {hi} ℃")
        };
        return Err(problem(&reason));
    }
    Ok(())
}

pub(crate) fn check_heat_grade(
    store: &PrototypeStore,
    id: MechanicId,
    name: &str,
    temperature: Option<metatorio_core::Temperature>,
) -> Result<(), RuntimeError> {
    if let Some(t) = temperature {
        heat_grade(store, name, t)
            .map_err(|e| RuntimeError::InvalidValue(format!("机制 {} 的流体 {name} {e}", id.0)))?;
    }
    Ok(())
}

fn heat_grade(
    store: &PrototypeStore,
    name: &str,
    t: metatorio_core::Temperature,
) -> Result<(), String> {
    let Some(fluid) = store
        .get(PrototypeGroup::Fluid, name)
        .and_then(|p| p.component::<metatorio_data::FluidComponent>())
    else {
        return Ok(());
    };
    let [lo, hi] = metatorio_core::energy::fluid_heat_grades(fluid).map_err(|e| e.to_string())?;
    if t <= lo || t > hi {
        return Err(format!(
            "不能在 {t}℃ 提热，温度必须高于 {lo}℃ 且不超过 {hi}℃"
        ));
    }
    Ok(())
}

// Expansion uses the device's fixed inlet before the row's chosen fluid.
// A machine-only edit may leave a repairable draft. Do not overwrite it.
pub(crate) fn check_inlet(
    store: &PrototypeStore,
    id: MechanicId,
    row: metatorio_core::mechanic::MechanicComponents<'_>,
    fluid: &str,
) -> Result<(), RuntimeError> {
    if row.kind.conversion().is_some() && row.input.is_some() {
        return check_heat_grade(store, id, fluid, row.input.copied().flatten());
    }
    if !fluid.is_empty()
        && let Some(required) = row.inlet_filter(store)
        && required != fluid
    {
        return Err(RuntimeError::InvalidValue(format!(
            "机制 {} 的流体入口只接受 {required}，不能使用 {fluid}，请更换流体或设备",
            id.0
        )));
    }
    Ok(())
}

/// Check the prospective fuel before a typed edit mutates the card. An empty
/// machine or missing prototype stays editable. Setting a fluid without a
/// temperature remains possible before selecting a specific hot grade.
pub(crate) fn fuel_choice(
    store: &PrototypeStore,
    id: MechanicId,
    fields: metatorio_core::mechanic::MechanicComponents<'_>,
    fuel: &Fuel,
) -> Result<(), RuntimeError> {
    use metatorio_core::{energy::fluid_energy_inlet, mechanic::FuelSource};
    let Some(machine) = fields.machine else {
        return Ok(());
    };
    let Some(inlet) = fields.kind.fuel_source(store, &machine.id) else {
        if fields.excludes_fuel(store) {
            return Err(RuntimeError::InvalidValue(format!(
                "机制 #{} 的 {} 没有可指定的燃料入口，请清除燃料选择",
                id.0, machine.id
            )));
        }
        return Ok(());
    };
    let (name, result) = match (inlet, fuel) {
        (FuelSource::Item(burner), Fuel::Item { item }) => (
            &item.id,
            metatorio_core::energy::burner_item(store, burner, &item.id).map(|_| ()),
        ),
        (FuelSource::Item(_), Fuel::Fluid { fluid, .. }) => (fluid, Err("燃烧室只接受物品燃料")),
        (FuelSource::Fluid(_), Fuel::Item { item }) => (&item.id, Err("入口只接受流体燃料")),
        (FuelSource::Fluid(source), Fuel::Fluid { fluid, temperature }) => {
            let Some(f) = store
                .get(PrototypeGroup::Fluid, fluid)
                .and_then(|r| r.component::<metatorio_data::FluidComponent>())
            else {
                return Ok(());
            };
            if let Some(t) = *temperature {
                if fluid_energy_inlet(source, fluid, f, Some(t)).is_some() {
                    return Ok(());
                }
                return Err(RuntimeError::InvalidValue(format!(
                    "机制 #{} 的 {} 无法使用 {t} ℃ 的流体燃料 {fluid}，请核对燃料类型和入口温度",
                    id.0, machine.id
                )));
            }
            // A blank temperature is a carrier choice. Its available
            // grades are a physical constraint at solve time, including
            // an empty intersection after a catalog change.
            (
                fluid,
                metatorio_core::energy::fluid_energy_carrier(source, fluid, f)
                    .then_some(())
                    .ok_or("燃料与流体入口不匹配"),
            )
        }
    };
    result.map_err(|reason| {
        RuntimeError::InvalidValue(format!(
            "机制 #{} 的 {} 不能使用燃料 {name}，{reason}。请改选兼容燃料或恢复自动供给。",
            id.0, machine.id
        ))
    })
}

pub(crate) fn validate_setting(
    store: &PrototypeStore,
    action: &SettingAction,
    changed: bool,
    previous: Option<&crate::SettingValue>,
) -> Result<(), RuntimeError> {
    match action {
        SettingAction::SetValue(value) => {
            use crate::settings::fields;
            // Standalone checks have neither a registry write nor old data.
            if previous.is_none() {
                value.direct()?;
            }
            // Full replacements must allow incremental repair after a mod
            // switch. Search still requires *all* applicable restrictions.
            if let Some(edges) = value.get::<fields::Connections>() {
                let existing: std::collections::HashSet<_> = previous
                    .and_then(|v| v.get::<fields::Connections>())
                    .into_iter()
                    .flatten()
                    .collect();
                for edge in edges.iter().filter(|edge| !existing.contains(edge)) {
                    edge.validate(store).map_err(RuntimeError::InvalidValue)?;
                }
            }
            if let Some(Some(links)) = value.get::<fields::OrbitalLinks>() {
                let existing = previous
                    .and_then(|v| v.get::<fields::OrbitalLinks>())
                    .and_then(Option::as_ref);
                for link in links
                    .iter()
                    .filter(|link| existing.is_none_or(|all| !all.contains(link)))
                {
                    validate_location(Some(store), &link.ground)?;
                    validate_location(Some(store), &link.platform)?;
                }
            }
            if let Some(filters) = value.get::<fields::ProcessFilters>() {
                let existing = previous.and_then(|v| v.get::<fields::ProcessFilters>());
                crate::settings::process_filters::resolve(
                    store,
                    filters
                        .iter()
                        .filter(|f| existing.is_none_or(|prior| !prior.contains(f))),
                )?;
            }
            if let Some(milestones) = value.get::<fields::Milestones>() {
                let existing = previous.and_then(|v| v.get::<fields::Milestones>());
                for m in milestones {
                    if !existing.is_some_and(|prior| prior.contains(m)) {
                        profile::check_milestone(store, &m.node)?;
                    }
                }
            }
            if let Some(estimates) = value.get::<fields::ReactorNeighbours>() {
                let existing = previous.and_then(|v| v.get::<fields::ReactorNeighbours>());
                for (name, amount) in estimates {
                    if existing.and_then(|prior| prior.get(name)) == Some(amount) {
                        continue;
                    }
                    require(store, PrototypeGroup::Entity, "反应堆", name)?;
                    let entity = store.entity(name).unwrap();
                    if !metatorio_factorio_catalog::prototype::supports_reactor_neighbours(entity) {
                        return Err(RuntimeError::InvalidValue(format!("{name} 不是反应堆")));
                    }
                }
            }
            if let Some(quality) = value
                .get::<fields::MajorQuality>()
                .or_else(|| value.get::<fields::QualityLimit>()?.as_ref())
            {
                require_quality(store, quality)?;
            }
            if let Some(solver) = value.get::<fields::Solver>()
                && !solver.is_available()
            {
                return Err(RuntimeError::InvalidValue(solver.unavailable_reason()));
            }
            Ok(())
        }
        SettingAction::AddMilestone { node, .. }
        | SettingAction::SetMilestoneUnlocked { node, .. } => profile::check_milestone(store, node),
        SettingAction::SetRecipeProductivity { productivity } => {
            require(store, PrototypeGroup::Recipe, "配方", &productivity.recipe)
        }
        SettingAction::SetInfiniteTechLevel { level } => {
            require(store, PrototypeGroup::Technology, "科技", &level.tech)
        }
        // 退役配方仍是已知名称，允许清理旧存档的手工覆盖。
        SettingAction::RemoveRecipeProductivity { recipe } => {
            if changed || store.recipe_retired(recipe) {
                return Ok(());
            }
            require(store, PrototypeGroup::Recipe, "配方", recipe)
        }
        SettingAction::RemoveInfiniteTechLevel { tech } if !changed => {
            require(store, PrototypeGroup::Technology, "科技", tech)
        }
        SettingAction::RemoveInfiniteTechLevel { .. } => Ok(()),
        SettingAction::Planning(planning) => validate_planning(store, planning, changed),
        SettingAction::RemoveMilestone { .. } | SettingAction::SetDefaultMilestones => Ok(()),
    }
}

fn validate_planning(
    store: &PrototypeStore,
    action: &PlanningAction,
    changed: bool,
) -> Result<(), RuntimeError> {
    match action {
        PlanningAction::AddMachinePreference { machine } => {
            require_id(store, PrototypeGroup::Entity, "机器", machine)
        }
        PlanningAction::AddEnumeratedModule { module: item } => module(store, item).map(|_| ()),
        PlanningAction::AddEnumeratedBeaconWithPrototype { beacon } => {
            module_edit::tower(store, beacon).map(|_| ())
        }
        // 未命中列表时，退役原型仍是已知名称，品质也必须能识别。
        PlanningAction::RemoveMachinePreference { machine } if !changed => {
            if profile::retired(store, PrototypeGroup::Entity, &machine.id).is_some() {
                return require_quality(store, &machine.quality);
            }
            require_id(store, PrototypeGroup::Entity, "机器", machine)
        }
        // 同族的「排序」也带机器名。它本来就不是静默失败（reducer 会报
        // `machine preference was not found`），但那个措辞会被读成「不在列表里」——
        // 名字写错与条目真的不在列表里是两件事，先按存在性报错才分得清。
        PlanningAction::ReorderMachinePreference { machine, .. } => {
            require_id(store, PrototypeGroup::Entity, "机器", machine)
        }
        // Real removals clean up old settings, even after a mod change.
        // For a miss only a known module can be "already excluded".
        PlanningAction::RemoveEnumeratedModule { module: item } if !changed => {
            if profile::retired(store, PrototypeGroup::Item, &item.id).is_some() {
                return require_quality(store, &item.quality);
            }
            module(store, item).map(|_| ())
        }
        PlanningAction::SetEnumeratedBeacon { plan, .. } => validate_beacon_plan(store, plan),
        PlanningAction::EnumeratedBeaconModule { action, .. } => validate_module(store, action),
        // 「使用最佳插件」的品质由调用方显式给出（运行时不做推断），必须存在于
        // 当前上下文——品质解锁 ≠ 可量产，所以既不默认也不放宽。
        PlanningAction::UseBestModules { quality } => require_quality(store, quality),
        _ => Ok(()),
    }
}

/// Template references must exist before the geometry picks a tower count.
/// Count and share can still be placeholders in saved automatic layouts.
pub fn validate_beacon_plan(
    store: &PrototypeStore,
    plan: &AutoBeaconPlan,
) -> Result<(), RuntimeError> {
    if let Some(issue) = profile::retired_config(store, &plan.module_config) {
        return Err(RuntimeError::InvalidValue(issue));
    }
    if !plan.module_config.modules.is_empty() {
        return Err(RuntimeError::InvalidOperation(
            "插件塔规划模板没有机器插件槽",
        ));
    }
    for beacon in &plan.module_config.beacons {
        require_id(store, PrototypeGroup::Entity, "插件塔", &beacon.beacon)?;
        for (module, _) in &beacon.modules {
            require_id(store, PrototypeGroup::Item, "插件", module)?;
        }
    }
    Ok(())
}

/// Check one new game flow against the active catalog. IPC hosts doing
/// preflight validation must use the same rules as a World transaction.
pub fn require_flow(store: &PrototypeStore, flow: &DualVar) -> Result<(), RuntimeError> {
    validate_resource(Some(store), &Resource::from(flow.clone()))
}

/// Even a draft that cannot currently be solved must round-trip its key.
/// Solver-only variables have no file representation. JSON maps NaN to null.
pub(crate) fn persisted_flow(flow: &DualVar) -> Result<(), RuntimeError> {
    if flow.internal() {
        return Err(RuntimeError::InvalidValue(
            "工程不能引用求解器的内部平衡行".into(),
        ));
    }
    if flow
        .get::<role::HeatAt>()
        .is_some_and(|heat| !heat.temperature.0.is_finite())
    {
        return Err(RuntimeError::InvalidValue("供热温度必须是有限数".into()));
    }
    Ok(())
}

/// Preserve an explicit interval as a key. It can deliberately be wider
/// than the catalog, for instance a legacy wildcard or a generic meter.
/// With no overlap, even an external order would describe an impossible
/// fluid. A sub-zero or fractional boundary is compared exactly.
fn fluid_issue(
    store: &PrototypeStore,
    name: &str,
    [lo, hi]: [metatorio_core::Temperature; 2],
) -> Option<String> {
    if lo > hi {
        return Some(format!("{name} 的温度下限 {lo}℃ 高于上限 {hi}℃"));
    }
    let fluid = store
        .get(PrototypeGroup::Fluid, name)?
        .component::<metatorio_data::FluidComponent>()?;
    let [min, max] = fluid.input_bounds(None, None);
    if min <= max && lo.degrees() <= max && hi.degrees() >= min {
        return None;
    }
    Some(format!(
        "流体 {name} 的温度区间 [{lo}, {hi}] ℃ 与原型的 [{min}, {max}] ℃ 没有交集，请核对游戏数据和温度"
    ))
}

fn resource_issue(store: &PrototypeStore, id: &ResourceId) -> Option<String> {
    (!Processes::active(store).knows_resource(id))
        .then(|| format!("当前生产方式未声明资源 {id}，请核对已启用的扩展和资源契约版本"))
}

fn invalid_flow(key: &Resource, message: String) -> RuntimeError {
    let mut diagnostic = crate::Diagnostic::new("invalid-flow", message);
    diagnostic.flows.push(key.clone());
    RuntimeError::Diagnostic(Box::new(diagnostic))
}

// A name can remain unresolved while no catalog is selected. Bounds and
// non-empty identity fields are already meaningful on the detached document.
fn valid_reference(store: Option<&PrototypeStore>, flow: &DualVar) -> Result<(), RuntimeError> {
    let invalid = |reason: &str| RuntimeError::InvalidValue(reason.into());
    if flow.is::<role::Unknown>() {
        return Err(invalid(
            "流未指定：目标 / 外部输入必须给出具体的物品、流体或实体",
        ));
    }
    if let Some(heat) = flow.get::<role::HeatAt>()
        && (!heat.temperature.0.is_finite() || heat.temperature.0 <= 15.)
    {
        return Err(invalid("供热温度必须高于 15 ℃；未指定温度请使用普通热量"));
    }
    if let Some(id) = flow.graded()
        && (id.id.is_empty() || id.quality.is_empty())
    {
        return Err(invalid("物品或实体的名称和品质不能为空"));
    }
    if let Some(fluid) = flow.get::<role::Fluid>()
        && fluid.temperature[0] > fluid.temperature[1]
    {
        return Err(invalid("流体温度下限高于上限"));
    }
    if flow.get::<role::Fluid>().is_some_and(|f| f.name.is_empty())
        || flow
            .get::<role::VirtualScience>()
            .is_some_and(|s| s.0.is_empty())
        || flow
            .get::<role::Pollution>()
            .is_some_and(|p| p.name.is_empty())
        || flow
            .get::<role::Custom>()
            .is_some_and(|c| c.name.is_empty())
    {
        return Err(invalid("流名称不能为空"));
    }
    let Some(store) = store else { return Ok(()) };
    if let Some(id) = flow.item_id() {
        require_id(store, PrototypeGroup::Item, "物品", id)?;
    } else if let Some(id) = flow.entity_id() {
        require_id(store, PrototypeGroup::Entity, "实体", id)?;
    } else if let Some(pack) = flow.get::<role::VirtualScience>() {
        require_science_pack(store, &pack.0)?;
    } else if let Some(fluid) = flow.get::<role::Fluid>() {
        require(store, PrototypeGroup::Fluid, "流体", &fluid.name)?;
    }
    if let Some(reason) = profile::balance_issue(store, flow) {
        return Err(RuntimeError::InvalidValue(reason));
    }
    Ok(())
}

fn check_target(
    action: &TargetAction,
    check: impl Fn(&Resource) -> Result<(), RuntimeError>,
) -> Result<(), RuntimeError> {
    match action {
        TargetAction::Add { resource, .. } | TargetAction::SetFlow { resource, .. } => {
            check(resource)
        }
        TargetAction::AddMany { targets } => targets.iter().try_for_each(|t| check(&t.resource)),
        TargetAction::Remove { .. }
        | TargetAction::Reorder { .. }
        | TargetAction::SetAmount { .. } => Ok(()),
    }
}

fn check_expression(
    action: &TargetExpressionAction,
    check: impl Fn(&Resource) -> Result<(), RuntimeError>,
) -> Result<(), RuntimeError> {
    use TargetExpressionAction::*;
    match action {
        Add { terms, .. } => terms.iter().try_for_each(|term| check(&term.resource)),
        AddTerm { resource, .. } | SetTermFlow { resource, .. } => check(resource),
        Remove { .. }
        | RemoveTerm { .. }
        | Reorder { .. }
        | ReorderTerm { .. }
        | SetConstant { .. }
        | SetTermCoefficient { .. } => Ok(()),
    }
}

fn check_input(
    action: &ExternalInputAction,
    check: impl Fn(&Resource) -> Result<(), RuntimeError>,
) -> Result<(), RuntimeError> {
    use ExternalInputAction::*;
    match action {
        Add { resource, .. } | SetFlow { resource, .. } => check(resource),
        SetPrices { prices } => prices.iter().try_for_each(|price| check(&price.resource)),
        Remove { .. } | Reorder { .. } | SetOrder { .. } | SetPenalty { .. } => Ok(()),
    }
}

fn require_science_pack(store: &PrototypeStore, name: &str) -> Result<(), RuntimeError> {
    require(store, PrototypeGroup::Item, "科研包", name)?;
    if store.is_science_pack(name) {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!(
            "物品 {name} 不是实验室或科技使用的科研包"
        )))
    }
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

/// Check the initial selection before reserving a World ID.
pub(crate) fn validate_initial(
    store: Option<&PrototypeStore>,
    location: Option<&metatorio_core::Location>,
    new: &metatorio_factorio_catalog::preset::NewMechanic,
) -> Result<(), RuntimeError> {
    validate_destination(store, location, new.kind)?;
    validate_preset(store, new)
}

/// The first picker already knows whether the destination can accept
/// this layout, even when its required payload has not been selected.
pub(crate) fn validate_destination(
    store: Option<&PrototypeStore>,
    location: Option<&metatorio_core::Location>,
    kind: crate::MechanicKind,
) -> Result<(), RuntimeError> {
    check_site(store, location)?;
    if let (Some(catalog), Some(site)) = (store, location)
        && kind != crate::MechanicKind::Process
    {
        metatorio_core::expand::installation(catalog, None, Some(site))
            .map_err(RuntimeError::InvalidValue)?;
    }
    Ok(())
}

// A route and a machine-bound mode start with the same selection.
// The chosen declaration decides which additional fields exist.
fn validate_preset(
    store: Option<&PrototypeStore>,
    new: &metatorio_factorio_catalog::preset::NewMechanic,
) -> Result<(), RuntimeError> {
    if crate::editor::required_selection(new.kind).is_some() {
        let (mut selected, mut item, mut peer) = (false, false, false);
        for field in &new.fields {
            match field {
                MechanicAction::Select(SelectionEdit::Process(_)) if !selected => selected = true,
                MechanicAction::Select(SelectionEdit::Item(_)) if !item => item = true,
                MechanicAction::SetPeer(_) if !peer => peer = true,
                _ => {
                    return Err(RuntimeError::InvalidOperation(
                        "生产方式、物品和对端各只能选择一次",
                    ));
                }
            }
        }
        if !selected {
            return Err(RuntimeError::InvalidOperation("需要选择生产方式"));
        }
    }
    if let Some(store) = store {
        for field in &new.fields {
            validate_mechanic(store, field)?;
        }
    }
    Ok(())
}

/// Name and scalar validation is also available to callers without a row.
/// The transaction checks the target roles against the same catalog below.
pub(crate) fn validate_mechanic(
    store: &PrototypeStore,
    action: &MechanicAction,
) -> Result<(), RuntimeError> {
    use MechanicAction::*;
    match action {
        SetTemperature(TemperatureEdit::Heat(t)) => validate_heat_temperature(*t, 15.),
        Select(SelectionEdit::Machine(machine)) => {
            require_id(store, PrototypeGroup::Entity, "机器", machine)
        }
        Select(SelectionEdit::Recipe(recipe)) => {
            require_id(store, PrototypeGroup::Recipe, "配方", recipe)
        }
        Select(SelectionEdit::Process(key)) => {
            key.get(store).map(drop).map_err(RuntimeError::InvalidValue)
        }
        Select(SelectionEdit::Resource(resource)) => {
            require(store, PrototypeGroup::Entity, "资源", resource)?;
            category::resource(store, resource).map(|_| ())
        }
        SetFuel(fuel) => require_fuel(store, fuel),
        Module(action) => validate_module(store, action),
        Select(SelectionEdit::Item(item)) => require_id(store, PrototypeGroup::Item, "物品", item),
        Select(SelectionEdit::Fluid(fluid)) => require(store, PrototypeGroup::Fluid, "流体", fluid),
        Select(SelectionEdit::Tile(tile)) => require_tile(store, tile),
        Select(SelectionEdit::Accumulator(value)) => {
            require_id(store, PrototypeGroup::Entity, "蓄电器", value)
        }
        SetPeer(peer) => validate_location(Some(store), peer),
        SetLaunch(metatorio_core::LaunchChoice::Silo(name)) => launch_silo(store, name).map(drop),
        Inherit(_) | SetTemperature(_) | SetLaunch(_) | SetNeighbours(_) => Ok(()),
    }
}

pub(crate) fn validate_mechanic_site(
    store: &PrototypeStore,
    row: metatorio_core::mechanic::MechanicComponents<'_>,
    action: &MechanicAction,
) -> Result<(), RuntimeError> {
    use MechanicAction::*;
    let conversion = |group, label, name: &str| {
        let record = store.get(group, name).ok_or_else(|| missing(label, name))?;
        if let Some(input) = row.kind.conversion() {
            input
                .check(record)
                .map_err(|e| RuntimeError::InvalidValue(format!("{label} {name} {e}")))?;
        }
        Ok(())
    };
    match action {
        Select(SelectionEdit::Machine(m)) => {
            let family = metatorio_factorio_catalog::prototype::equipment(row.kind)
                .ok_or(RuntimeError::InvalidOperation("该机制没有可单独更改的设备"))?;
            if row.recipe.is_some()
                && let Some(issue) = profile::retired_fixed_recipe(store, &m.id)
            {
                return Err(RuntimeError::InvalidValue(issue));
            }
            let record = store
                .entity(&m.id)
                .ok_or_else(|| missing(family.label, &m.id))?;
            family.check(record).map_err(RuntimeError::InvalidValue)
        }
        Select(SelectionEdit::Accumulator(m)) => {
            require_component::<metatorio_data::AccumulatorComponent>(store, m, "蓄电器")
        }
        Select(SelectionEdit::Item(item)) => conversion(PrototypeGroup::Item, "物品", &item.id),
        Select(SelectionEdit::Fluid(fluid)) if row.kind.conversion().is_some() => {
            conversion(PrototypeGroup::Fluid, "流体", fluid)
        }
        Select(SelectionEdit::Tile(tile)) => require_disposal_tile(store, tile),
        _ => Ok(()),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ModuleSite<'a> {
    Device(&'a IdWithQuality, Option<&'a IdWithQuality>),
    Plan(crate::BeaconLayoutStrategy),
}

impl ModuleSite<'_> {
    pub(crate) fn automatic(&self) -> bool {
        matches!(self, Self::Plan(strategy) if *strategy != crate::BeaconLayoutStrategy::Custom)
    }

    /// Test only interference introduced by this row. Existing conflicts
    /// between other towers must not prevent a staged repair of a legacy row.
    pub(crate) fn adding_beacon<'a>(
        &self,
        store: &PrototypeStore,
        next: &BeaconConfig,
        others: impl Iterator<Item = &'a BeaconConfig>,
    ) -> Result<(), RuntimeError> {
        self.accepts_towers(store)?;
        let machine = match self {
            Self::Device(m, _) => m.id.as_str(),
            Self::Plan(_) => return Ok(()),
        };
        let Some(rules) = metatorio_core::modules::beacon_channel_rules(store, machine) else {
            return Ok(());
        };
        let name = next.beacon.id.as_str();
        if next.count == 0 || !rules.has_channel_beacon(name) {
            return Ok(());
        }
        if next.count > 1 {
            // Self-interference in every applicable non-exempt policy.
            return rules
                .check_beacon_channels(machine, [(name, next.count)])
                .map_err(RuntimeError::InvalidValue);
        }
        for other in others.filter(|b| b.count > 0) {
            rules
                .check_beacon_channels(machine, [(name, 1), (other.beacon.id.as_str(), 1)])
                .map_err(RuntimeError::InvalidValue)?;
        }
        Ok(())
    }
}

fn module<'a>(
    store: &'a PrototypeStore,
    id: &IdWithQuality,
) -> Result<&'a metatorio_data::ModuleComponent, RuntimeError> {
    require_id(store, PrototypeGroup::Item, "插件", id)?;
    store
        .item(&id.id)
        .and_then(|record| record.component())
        .ok_or_else(|| RuntimeError::InvalidValue(format!("{} 不是插件", id.id)))
}

/// Validate the complete replacement against the actual recipient before
/// writing anything. Clearing a stale config also works without game data.
pub(crate) fn module_config(
    store: Option<&PrototypeStore>,
    site: ModuleSite<'_>,
    config: &metatorio_core::ModuleConfig,
) -> Result<(), RuntimeError> {
    if config.modules.is_empty() && config.beacons.is_empty() {
        return Ok(());
    }
    let store = store.ok_or(RuntimeError::InvalidOperation(
        "游戏数据不可用，无法校验整套插件配置",
    ))?;
    if let Some(issue) = profile::retired_config(store, config) {
        return Err(RuntimeError::InvalidValue(issue));
    }
    if let ModuleSite::Plan(strategy) = site {
        // Automatic layouts receive one tower before geometry chooses its count.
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
    let (machine, host) = site.device(store, !config.modules.is_empty())?;
    if !config.beacons.is_empty() {
        module_edit::receiver(host)?;
    }
    if !config.modules.is_empty() {
        module_edit::machine_modules(store, machine, host, 0, &config.modules)?;
    }
    // Distinct groups can use the very same tower with different modules
    // or sharing. Channel occupancy is checked across ALL groups below.
    validate_towers(store, &config.beacons)?;
    metatorio_core::modules::check_beacon_channels(store, &machine.id, &config.beacons)
        .map_err(RuntimeError::InvalidValue)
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
    // Re-check only newly effective placements. Other invalid modules in
    // a legacy row must not prevent the user from decreasing quantities.
    let activated = old.count == 0 && next.count > 0;
    if activated || next.beacon.id != old.beacon.id {
        let host = module_edit::tower(store, &next.beacon)?;
        for (item, count) in &next.modules {
            if *count > 0 {
                module_edit::tower_module(store, &next.beacon, host, item)?;
            }
        }
    } else if let Some(((item, _), _)) = next
        .modules
        .iter()
        .zip(&old.modules)
        .find(|(a, b)| a.1 > b.1)
    {
        site.insert_tower_module(store, &next.beacon, item)?;
    }
    if next.count > old.count || next.beacon.id != old.beacon.id {
        site.adding_beacon(
            store,
            next,
            towers
                .iter()
                .enumerate()
                .filter_map(|(i, b)| (i != index).then_some(b)),
        )?;
    }
    let Some(slots) = known_slots(store, next) else {
        return Ok(());
    };
    if (next.count > old.count && !activated)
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
        let host = module_edit::tower(store, id)?;
        tower_limit(b, host.slots(store, &id.quality) * b.count)?;
        for (item, _) in &b.modules {
            module_edit::tower_module(store, id, host, item)?;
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
        }
        | ModuleAction::AddBeaconModule { module, .. }
        | ModuleAction::SetBeaconModule { value: module, .. } => {
            self::module(store, module).map(|_| ())
        }
        ModuleAction::AddBeacon { beacon } | ModuleAction::SetBeacon { value: beacon, .. } => {
            module_edit::tower(store, beacon).map(|_| ())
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
            DualVar::item(IdWithQuality::new("missing-item", "normal")),
            DualVar::fluid("missing-fluid".into(), [165, 500].map(Into::into)),
            DualVar::virtual_science("coal".into()),
            DualVar::heat_grade(metatorio_core::dual_var::HeatTemperature(15.0)),
            DualVar::default(),
        ] {
            let error = require_flow(&store(), &flow).unwrap_err();
            let diagnostic = crate::Diagnostic::from(error);
            assert_eq!(diagnostic.code, "invalid-flow");
            assert_eq!(diagnostic.flows, [Resource::from(flow)]);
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
            "item": { "coal": { "type": "item", "name": "coal" } },
            "module": {
                "speed-module-3": { "type": "module", "name": "speed-module-3", "category": "speed" }
            },
            "fluid": { "water": { "type": "fluid", "name": "water", "default_temperature":15 } },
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
        AppMessage::edit(
            crate::id::ProjectId(1),
            crate::id::FactoryId(1),
            crate::ScopeAction::Mechanic {
                mechanic: crate::id::MechanicId(1),
                action,
            },
        )
    }

    #[test]
    fn unknown_recipe_and_machine_are_rejected() {
        let store = store();
        let bad_recipe = mechanic_action(MechanicAction::Select(SelectionEdit::Recipe(
            IdWithQuality::new("not-a-real-recipe", "normal"),
        )));
        assert!(validate_message(&store, &bad_recipe).is_err());

        let bad_machine = mechanic_action(MechanicAction::Select(SelectionEdit::Machine(
            IdWithQuality::new("not-a-real-machine", "normal"),
        )));
        assert!(validate_message(&store, &bad_machine).is_err());
    }

    #[test]
    fn known_names_and_qualities_pass() {
        let store = store();
        let ok = mechanic_action(MechanicAction::Select(SelectionEdit::Recipe(
            IdWithQuality::new("gear", "normal"),
        )));
        assert!(validate_message(&store, &ok).is_ok());

        let bad_quality = mechanic_action(MechanicAction::Select(SelectionEdit::Recipe(
            IdWithQuality::new("gear", "legendary"),
        )));
        assert!(validate_message(&store, &bad_quality).is_err());

        let fuel = mechanic_action(MechanicAction::SetFuel(Some(Fuel::Item {
            item: IdWithQuality::new("coal", "normal"),
        })));
        assert!(validate_message(&store, &fuel).is_ok());

        let bad_fuel = mechanic_action(MechanicAction::SetFuel(Some(Fuel::Fluid {
            fluid: "not-a-real-fluid".to_string(),
            temperature: None,
        })));
        assert!(validate_message(&store, &bad_fuel).is_err());
    }

    #[test]
    fn unknown_module_and_beacon_are_rejected() {
        let store = store();
        let bad_module = mechanic_action(MechanicAction::Module(ModuleAction::SetModuleSlot {
            slot: 0,
            module: Some(IdWithQuality::new("not-a-real-module", "normal")),
        }));
        assert!(validate_message(&store, &bad_module).is_err());

        let bad_beacon = mechanic_action(MechanicAction::Module(ModuleAction::AddBeacon {
            beacon: IdWithQuality::new("not-a-real-beacon", "normal"),
        }));
        assert!(validate_message(&store, &bad_beacon).is_err());

        let ok = mechanic_action(MechanicAction::Module(ModuleAction::AddBeacon {
            beacon: IdWithQuality::new("beacon", "normal"),
        }));
        assert!(validate_message(&store, &ok).is_ok());
    }

    #[test]
    fn project_settings_are_validated() {
        let store = store();
        let bad_tech = AppMessage::Settings {
            target: None,
            project: crate::id::ProjectId(1),
            action: SettingAction::SetInfiniteTechLevel {
                level: crate::document::InfiniteTechLevel {
                    tech: "not-a-real-tech".to_string(),
                    level: 1,
                },
            },
        };
        assert!(validate_message(&store, &bad_tech).is_err());

        let bad_recipe = AppMessage::Settings {
            target: None,
            project: crate::id::ProjectId(1),
            action: SettingAction::SetRecipeProductivity {
                productivity: crate::document::RecipeProductivity {
                    recipe: "not-a-real-recipe".to_string(),
                    productivity: 0.1,
                },
            },
        };
        assert!(validate_message(&store, &bad_recipe).is_err());

        let bad_planet = AppMessage::edit(
            crate::id::ProjectId(1),
            crate::id::FactoryId(1),
            ScopeAction::Context(FactoryContextAction::SetPlanet {
                planet: Some("not-a-real-planet".to_string()),
            }),
        );
        assert!(validate_message(&store, &bad_planet).is_err());
    }

    #[test]
    fn removing_an_absent_module_requires_a_real_module() {
        let store = store();
        let remove = |name: &str| AppMessage::Settings {
            target: None,
            project: crate::id::ProjectId(1),
            action: SettingAction::Planning(PlanningAction::RemoveEnumeratedModule {
                module: IdWithQuality::new(name, "normal"),
            }),
        };

        // 存在的插件：不管在不在枚举列表里（校验拿不到列表），都必须放行。
        assert!(validate_message(&store, &remove("speed-module-3")).is_ok());
        assert!(validate_message(&store, &remove("coal")).is_err());
        // 不存在的插件：报错，并说清是哪个名字。
        let error = validate_message(&store, &remove("speed-module-99")).unwrap_err();
        assert!(error.to_string().contains("speed-module-99"), "{error}");
    }

    /// 另外三个「按名字删」的动作同一口径：名字必须在当前上下文里存在。
    /// 它们的 reducer 分支也都是 `retain` —— 名字写错就是静默 no-op。
    #[test]
    fn removing_settings_checks_existence_only() {
        let store = store();
        let project = |action: SettingAction| AppMessage::Settings {
            target: None,
            project: crate::id::ProjectId(1),
            action,
        };

        // 配了配方产能 / 无限科技等级 / 机器偏好之后，再删掉它们。
        let ok_recipe = project(SettingAction::RemoveRecipeProductivity {
            recipe: "gear".to_string(),
        });
        assert!(validate_message(&store, &ok_recipe).is_ok());
        let bad_recipe = project(SettingAction::RemoveRecipeProductivity {
            recipe: "not-a-real-recipe".to_string(),
        });
        assert!(validate_message(&store, &bad_recipe).is_err());

        let ok_tech = project(SettingAction::RemoveInfiniteTechLevel {
            tech: "tech".to_string(),
        });
        assert!(validate_message(&store, &ok_tech).is_ok());
        let bad_tech = project(SettingAction::RemoveInfiniteTechLevel {
            tech: "not-a-real-tech".to_string(),
        });
        assert!(validate_message(&store, &bad_tech).is_err());

        let ok_machine = project(SettingAction::Planning(
            PlanningAction::RemoveMachinePreference {
                machine: IdWithQuality::new("assembler", "normal"),
            },
        ));
        assert!(validate_message(&store, &ok_machine).is_ok());
        let bad_machine = project(SettingAction::Planning(
            PlanningAction::RemoveMachinePreference {
                machine: IdWithQuality::new("not-a-real-machine", "normal"),
            },
        ));
        assert!(validate_message(&store, &bad_machine).is_err());

        // 排序同族：名字写错时按「不存在于当前上下文」报错，而不是等 reducer 报
        // 「machine preference was not found」（那会被读成「不在列表里」）。
        let ok_reorder = project(SettingAction::Planning(
            PlanningAction::ReorderMachinePreference {
                machine: IdWithQuality::new("assembler", "normal"),
                position: 0,
            },
        ));
        assert!(validate_message(&store, &ok_reorder).is_ok());
        let bad_reorder = project(SettingAction::Planning(
            PlanningAction::ReorderMachinePreference {
                machine: IdWithQuality::new("not-a-real-machine", "normal"),
                position: 0,
            },
        ));
        let error = validate_message(&store, &bad_reorder).unwrap_err();
        assert!(error.to_string().contains("not-a-real-machine"), "{error}");
    }

    /// 校验所有新增或修改的流，包括复合表达式中的每一项。
    #[test]
    fn flows_reference_existing_prototypes() {
        let store = store();
        let factory = |action: ScopeAction| {
            AppMessage::edit(crate::id::ProjectId(1), crate::id::FactoryId(1), action)
        };
        let item = |id: &str| DualVar::item(IdWithQuality::new(id, "normal"));
        let fluid = |name: &str| DualVar::fluid(name.to_string(), [15.into(); 2]);
        let target = |flow| factory(ScopeAction::Target(TargetAction::add(flow, 1.0)));
        let input = |flow| {
            factory(ScopeAction::ExternalInput(ExternalInputAction::add(
                flow, 1.0,
            )))
        };
        assert!(validate_message(&store, &target(item("coal"))).is_ok());
        assert!(validate_message(&store, &target(item("not-a-real-item"))).is_err());
        assert!(validate_message(&store, &input(fluid("water"))).is_ok());
        assert!(validate_message(&store, &input(fluid("not-a-real-fluid"))).is_err());
        // 虚拟流没有对应原型，一律放行。
        for flow in [
            DualVar::electricity(),
            DualVar::heat(),
            DualVar::heat_at(5000.),
            DualVar::pollution("pollution".to_string()),
            DualVar::item_fuel(["chemical"].into(), false),
        ] {
            let message = target(flow.clone());
            assert!(validate_message(&store, &message).is_ok(), "{flow:?}");
        }

        // Unknown 是占位：任何位置出现都要报错，而不是写进文档。
        let unknown = target(DualVar::default());
        let error = validate_message(&store, &unknown).unwrap_err();
        let diagnostic = crate::Diagnostic::from(error);
        assert_eq!(diagnostic.code, "invalid-flow");
        assert_eq!(diagnostic.flows, [Resource::from(DualVar::default())]);

        // A reserved document key does not change validation.
        for (name, ok) in [("coal", true), ("not-a-real-item", false)] {
            let reserved = factory(ScopeAction::Target(TargetAction::Add {
                id: Some(crate::TargetId(1)),
                resource: item(name).into(),
                amount: 1.,
            }));
            assert_eq!(validate_message(&store, &reserved).is_ok(), ok);
        }
        let bad = factory(ScopeAction::Target(TargetAction::SetFlow {
            target: crate::id::TargetId(1),
            resource: item("not-a-real-item").into(),
        }));
        assert!(validate_message(&store, &bad).is_err());

        // ExternalInput::Add / SetFlow。
        assert!(validate_message(&store, &input(item("not-a-real-item"))).is_err());
        let bad = factory(ScopeAction::ExternalInput(ExternalInputAction::SetFlow {
            input: crate::id::ExternalInputId(1),
            resource: item("not-a-real-item").into(),
        }));
        assert!(validate_message(&store, &bad).is_err());

        // 目标表达式：**每一个 term** 的流都要查（表达式的项就是目标的一部分）。
        let expression = |flow: DualVar| {
            factory(ScopeAction::TargetExpression(TargetExpressionAction::Add {
                id: None,
                constant: 0.,
                terms: vec![
                    crate::ExpressionTerm {
                        id: None,
                        resource: item("coal").into(),
                        coefficient: -1.,
                    },
                    crate::ExpressionTerm {
                        id: None,
                        resource: flow.into(),
                        coefficient: 1.,
                    },
                ],
            }))
        };
        assert!(validate_message(&store, &expression(item("coal"))).is_ok());
        assert!(validate_message(&store, &expression(item("not-a-real-item"))).is_err());
        let bad = factory(ScopeAction::TargetExpression(
            TargetExpressionAction::SetTermFlow {
                expression: crate::id::TargetExpressionId(1),
                term: crate::id::TargetTermId(1),
                resource: fluid("not-a-real-fluid").into(),
            },
        ));
        assert!(validate_message(&store, &bad).is_err());
    }

    #[test]
    fn a_generic_machine_edit_checks_the_actual_device_role() {
        let store = PrototypeStore::load(&serde_json::json!({
            "solar-panel":{"panel":{"production":"60kW"}},
            "accumulator":{"cell":{}},
            "reactor":{
                "nuclear-reactor":{"heat_buffer":{"connections":[{"position":[1,0],"direction":"east"}]}},
            },
            "boiler":{"steam-boiler":{}},
            "offshore-pump":{"intake":{}},
            "mining-drill":{"drill":{}},
        }))
        .unwrap();
        use crate::MechanicKind as Kind;
        for (kind, name) in [
            (Kind::Solar, "panel"),
            (Kind::Reactor, "nuclear-reactor"),
            (Kind::Boiler, "steam-boiler"),
            (Kind::Mining, "drill"),
        ] {
            let select = |name| {
                MechanicAction::Select(SelectionEdit::Machine(IdWithQuality::new(name, "normal")))
            };
            validate_mechanic_site(&store, kind.defaults().unwrap(), &select(name)).unwrap();
            let other = if kind == Kind::Reactor {
                "panel"
            } else {
                "nuclear-reactor"
            };
            assert!(
                validate_mechanic_site(&store, kind.defaults().unwrap(), &select(other)).is_err(),
                "{kind:?} accepted {other}"
            );
        }
        let cell = |name| {
            MechanicAction::Select(SelectionEdit::Accumulator(IdWithQuality::new(
                name, "normal",
            )))
        };
        validate_mechanic_site(&store, Kind::Solar.defaults().unwrap(), &cell("cell")).unwrap();
        assert!(
            validate_mechanic_site(
                &store,
                Kind::Solar.defaults().unwrap(),
                &cell("nuclear-reactor")
            )
            .is_err()
        );
    }

    fn process_catalog() -> PrototypeStore {
        PrototypeStore::load(&json!({
            "planet":{"nauvis":{}, "vulcanus":{}},
            "item":{"gear":{"stack_size":25,"weight":1000}},
            "offshore-pump":{"pump":{"pumping_speed":20,"energy_source":{"type":"void"}}},
            "tile":{"water":{"fluid":"water"},"land":{},"lava":{"destroys_dropped_items":true},"empty-space":{},"bad":{"fluid":"missing"}},
            "fluid":{"water":{}}
        })).unwrap()
    }

    #[test]
    fn switching_processes_keeps_compatible_ports_and_checks_the_resolved_host() {
        use crate::{FactoryId, MechanicKind, ProjectId, editor::PreviewRows};
        use metatorio_core::process::{offshore, orbital_drop, orbital_export};
        use metatorio_factorio_catalog::preset::NewMechanic;
        let store = process_catalog();
        let mut state = crate::RuntimeState::new(
            serde_json::from_value(json!({
                "projects":[{"id":1,"context_id":"game","factories":[
                    {"id":2,"settings":{"planet":"nauvis"}}
                ]}]
            }))
            .unwrap(),
        )
        .unwrap();
        let edit_world = |state: &mut crate::RuntimeState, msg| {
            state.dispatch_in(msg, Some(&store), Some("game"))
        };
        let edit = |action| AppMessage::edit(ProjectId(1), FactoryId(2), action);
        let process = |key| MechanicAction::Select(SelectionEdit::Process(key));
        let route = NewMechanic::new(MechanicKind::Process).with(process(orbital_drop()));
        assert!(
            edit_world(
                &mut state,
                edit(crate::ScopeAction::place(route.clone(), None))
            )
            .is_err()
        );
        let item = IdWithQuality::from("gear");
        let add = route.with(MechanicAction::Select(SelectionEdit::Item(item.clone())));
        let id = edit_world(&mut state, edit(crate::ScopeAction::place(add, None)))
            .unwrap()
            .created
            .mechanics[0];
        let field = |action| {
            edit(ScopeAction::Mechanic {
                mechanic: id,
                action,
            })
        };
        let peer = Location::orbit("nauvis").named("north");
        edit_world(&mut state, field(MechanicAction::SetPeer(peer.clone()))).unwrap();
        let export = NewMechanic::new(MechanicKind::Process).with(process(orbital_export()));
        edit_world(&mut state, edit(crate::ScopeAction::replace(id, export))).unwrap();

        let before = state.read_snapshot();
        assert!(
            edit_world(
                &mut state,
                edit(ScopeAction::Context(FactoryContextAction::SetPlanet {
                    planet: Some("vulcanus".into()),
                }))
            )
            .is_err()
        );
        assert!(before.is_current(&state));
        let table = state.read_scope(ProjectId(1), FactoryId(2)).unwrap();
        let row = table.row(0);
        assert_eq!(row.id, id);
        assert!(row.location.is_none());
        let ports = PreviewRows::new(&store, &Default::default())
            .with_home(table.factory_environment().default_location())
            .row(row)
            .expansion
            .flows
            .unwrap();
        let product = DualVar::item(item);
        assert!(ports.contains(&(
            Resource::new(Location::planet("nauvis"), product.clone()),
            -1.
        )));
        assert!(ports.contains(&(Resource::new(peer, product), 1.)));

        let pump = offshore::Choice {
            tile: "water".into(),
            machine: "pump".into(),
        };
        let switch = process(pump.key());
        let preview = table
            .preview_local_edit(&store, id, switch.clone())
            .unwrap();
        assert!(!preview.cleared_fields.is_empty());
        assert_eq!(preview.machine.as_ref(), Some(&pump.machine));
        edit_world(&mut state, field(switch)).unwrap();
        let before = state.read_snapshot();
        assert!(edit_world(&mut state, field(process(orbital_drop()))).is_err());
        assert!(before.is_current(&state));
        let table = state.read_scope(ProjectId(1), FactoryId(2)).unwrap();
        let fields = table.row(0).content;
        assert_eq!(fields.machine, Some(&pump.machine));
        assert!(fields.item.is_none() && fields.peer.is_none());
    }

    #[test]
    fn tile_mechanic_selection_rejects_physically_invalid_capabilities() {
        let store = process_catalog();
        for (tile, extract, dispose) in [
            ("water", true, false),
            ("land", false, false),
            ("lava", false, true),
            ("empty-space", false, true),
            ("bad", false, false),
            ("missing", false, false),
        ] {
            let mut state = crate::RuntimeState::new(
                serde_json::from_value(serde_json::json!({
                    "projects":[{"id":1,"context_id":"game","factories":[{"id":2,"mechanics":[
                        {"id":3,"mechanic":{"type":"tile-extract"}},
                        {"id":4,"mechanic":{"type":"tile-dispose"}}
                    ]}]}]
                }))
                .unwrap(),
            )
            .unwrap();
            let edit_world = |state: &mut crate::RuntimeState, msg| {
                state.dispatch_in(msg, Some(&store), Some("game"))
            };
            for (id, allowed) in [(3, extract), (4, dispose)] {
                let before = state.read_snapshot();
                let result = edit_world(
                    &mut state,
                    AppMessage::edit(
                        crate::ProjectId(1),
                        crate::FactoryId(2),
                        crate::ScopeAction::Mechanic {
                            mechanic: crate::MechanicId(id),
                            action: if id == 3 {
                                MechanicAction::Select(SelectionEdit::Process(
                                    metatorio_core::process::offshore::Choice {
                                        tile: tile.into(),
                                        machine: "pump".into(),
                                    }
                                    .key(),
                                ))
                            } else {
                                MechanicAction::Select(SelectionEdit::Tile(tile.into()))
                            },
                        },
                    ),
                );
                assert_eq!(result.is_ok(), allowed, "{tile} at row {id}: {result:?}");
                if allowed {
                    let rows = state
                        .read_scope(crate::ProjectId(1), crate::FactoryId(2))
                        .unwrap();
                    let row = rows.row((id - 3) as usize).content;
                    if id == 3 {
                        let key = row.process.unwrap();
                        assert_eq!(row.machine.unwrap().id, "pump");
                        assert_eq!(
                            metatorio_core::process::offshore::Choice::from_key(key)
                                .unwrap()
                                .tile,
                            tile
                        );
                    } else {
                        assert_eq!(row.tile.unwrap(), tile);
                    }
                } else {
                    assert!(before.is_current(&state));
                }
            }
        }
    }
}

fn require_component<T: Send + Sync + 'static>(
    store: &PrototypeStore,
    id: &IdWithQuality,
    component: &str,
) -> Result<(), RuntimeError> {
    if store
        .entity(&id.id)
        .and_then(|r| r.component::<T>())
        .is_some()
    {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!(
            "{} 不支持 {component}",
            id.id
        )))
    }
}
