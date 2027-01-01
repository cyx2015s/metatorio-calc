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

#[cfg(test)]
use metatorio_core::DualVar;
use metatorio_core::{BeaconConfig, Fuel, IdWithQuality, Location};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_factorio_catalog::preset::SelectionEdit;

use crate::ScopeAction;
use crate::message::{
    AppMessage, ExternalInputAction, FactoryContextAction, PlanningAction, SettingAction,
    TargetAction, TargetExpressionAction,
};
use metatorio_core::resource::Resource;
use metatorio_factorio_catalog::preset::{MechanicAction, ModuleAction, TemperatureEdit};
use metatorio_factorio_model::RuntimeError;

#[cfg(test)]
use metatorio_factorio_model::validate::require_flow;
use metatorio_factorio_model::validate::{
    category, check_indicators, check_site, launch_silo, validate_resource,
};
mod module_edit;
mod picker;
use metatorio_factorio_model::validate::{
    missing, profile, require, require_id, require_quality, validate_beacon_plan, validate_location,
};
pub use picker::{MechanicOptions, MechanicPicker, ModuleOptions, beacon_options, module_options};
pub(crate) fn check_profile_content(
    store: &PrototypeStore,
    row: crate::state::read::ReadRow<'_>,
) -> Result<(), RuntimeError> {
    profile::check_refs(store, row.id, row.content.references())
}

/// Validate the original World before a plan can discard rows or
/// replace their IDs. Scope restrictions also apply to cancelling terms.
pub(crate) fn scope_profile(
    store: &PrototypeStore,
    scope: crate::state::read::ReadScope<'_>,
    preserve: bool,
) -> Result<(), RuntimeError> {
    for key in scope.balance_keys() {
        profile::check_balance(store, key)?;
    }
    if preserve && store.restrictions().is_some() {
        for row in scope.rows().filter(|r| r.enabled) {
            check_profile_content(store, row)?;
        }
    }
    Ok(())
}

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

/// A change to the default can join previously separate price lists.
/// Compare by resolved coordinates without changing either authoring row.
pub(crate) fn unique_prices<'a>(
    default: Option<&'a Location>,
    prices: impl IntoIterator<Item = &'a Resource>,
) -> Result<(), RuntimeError> {
    let mut seen = metatorio_solver::AIndexSet::default();
    for key in prices {
        if !seen.insert(key.supply_key_at(default)) {
            return Err(metatorio_factorio_model::supply::duplicate_price(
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
fn require_fuel(store: &PrototypeStore, fuel: &Option<Fuel>) -> Result<(), RuntimeError> {
    match fuel {
        None => Ok(()),
        Some(Fuel::Item { item }) => require_id(store, PrototypeGroup::Item, "物品", item),
        Some(Fuel::Fluid { fluid, .. }) => require(store, PrototypeGroup::Fluid, "流体", fluid),
    }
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
                metatorio_factorio_model::process_filters::resolve(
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
    kind: metatorio_core::mechanic::MechanicKind,
) -> Result<(), RuntimeError> {
    check_site(store, location)?;
    if let (Some(catalog), Some(site)) = (store, location)
        && kind != metatorio_core::mechanic::MechanicKind::Process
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
    Plan(metatorio_core::beacon::BeaconLayoutStrategy),
}

impl ModuleSite<'_> {
    pub(crate) fn automatic(&self) -> bool {
        matches!(self, Self::Plan(strategy) if *strategy != metatorio_core::beacon::BeaconLayoutStrategy::Custom)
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
        if strategy != metatorio_core::beacon::BeaconLayoutStrategy::Custom {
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
    Some(metatorio_factorio_model::beacon_strategy::effective_beacon_module_slots(store, id))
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
            let diagnostic = metatorio_factorio_model::Diagnostic::from(error);
            assert_eq!(diagnostic.code, "invalid-flow");
            assert_eq!(diagnostic.flows, [Resource::from(flow)]);
            let json = serde_json::to_value(&diagnostic).unwrap();
            assert_eq!(
                serde_json::from_value::<metatorio_factorio_model::Diagnostic>(json).unwrap(),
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
            metatorio_factorio_model::id::ProjectId(1),
            metatorio_factorio_model::id::FactoryId(1),
            crate::ScopeAction::Mechanic {
                mechanic: metatorio_factorio_model::id::MechanicId(1),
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
            project: metatorio_factorio_model::id::ProjectId(1),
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
            project: metatorio_factorio_model::id::ProjectId(1),
            action: SettingAction::SetRecipeProductivity {
                productivity: crate::document::RecipeProductivity {
                    recipe: "not-a-real-recipe".to_string(),
                    productivity: 0.1,
                },
            },
        };
        assert!(validate_message(&store, &bad_recipe).is_err());

        let bad_planet = AppMessage::edit(
            metatorio_factorio_model::id::ProjectId(1),
            metatorio_factorio_model::id::FactoryId(1),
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
            project: metatorio_factorio_model::id::ProjectId(1),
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
            project: metatorio_factorio_model::id::ProjectId(1),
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
            AppMessage::edit(
                metatorio_factorio_model::id::ProjectId(1),
                metatorio_factorio_model::id::FactoryId(1),
                action,
            )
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
        let diagnostic = metatorio_factorio_model::Diagnostic::from(error);
        assert_eq!(diagnostic.code, "invalid-flow");
        assert_eq!(diagnostic.flows, [Resource::from(DualVar::default())]);

        // A reserved document key does not change validation.
        for (name, ok) in [("coal", true), ("not-a-real-item", false)] {
            let reserved = factory(ScopeAction::Target(TargetAction::Add {
                id: Some(metatorio_factorio_model::TargetId(1)),
                resource: item(name).into(),
                amount: 1.,
            }));
            assert_eq!(validate_message(&store, &reserved).is_ok(), ok);
        }
        let bad = factory(ScopeAction::Target(TargetAction::SetFlow {
            target: metatorio_factorio_model::id::TargetId(1),
            resource: item("not-a-real-item").into(),
        }));
        assert!(validate_message(&store, &bad).is_err());

        // ExternalInput::Add / SetFlow。
        assert!(validate_message(&store, &input(item("not-a-real-item"))).is_err());
        let bad = factory(ScopeAction::ExternalInput(ExternalInputAction::SetFlow {
            input: metatorio_factorio_model::id::ExternalInputId(1),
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
                expression: metatorio_factorio_model::id::TargetExpressionId(1),
                term: metatorio_factorio_model::id::TargetTermId(1),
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
        use metatorio_core::mechanic::MechanicKind as Kind;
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
        use crate::editor::PreviewRows;
        use metatorio_core::mechanic::MechanicKind;
        use metatorio_core::process::{offshore, orbital_drop, orbital_export};
        use metatorio_factorio_catalog::preset::NewMechanic;
        use metatorio_factorio_model::{FactoryId, ProjectId};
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
                        metatorio_factorio_model::ProjectId(1),
                        metatorio_factorio_model::FactoryId(2),
                        crate::ScopeAction::Mechanic {
                            mechanic: metatorio_factorio_model::MechanicId(id),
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
                        .read_scope(
                            metatorio_factorio_model::ProjectId(1),
                            metatorio_factorio_model::FactoryId(2),
                        )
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
