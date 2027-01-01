//! Catalog checks shared by committed edits, detached frames and search providers.
use crate::{AutoBeaconPlan, MechanicId, RuntimeError};
use metatorio_core::{
    DualVar, Fuel, IdWithQuality, LocalActivity, Location, Processes, Resource, ResourceId,
    dual_var::role,
};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
pub mod profile;
pub fn check_dimensions(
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

pub fn missing(kind: &str, name: &str) -> RuntimeError {
    RuntimeError::InvalidValue(format!("{kind} {name} 不存在于当前游戏上下文"))
}

pub fn require(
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

pub fn require_id(
    store: &PrototypeStore,
    group: PrototypeGroup,
    kind: &str,
    id: &IdWithQuality,
) -> Result<(), RuntimeError> {
    require(store, group, kind, &id.id)?;
    require_quality(store, &id.quality)
}

pub fn require_quality(store: &PrototypeStore, quality: &str) -> Result<(), RuntimeError> {
    let order = store.quality_order();
    if order.is_empty() || order.iter().any(|candidate| candidate == quality) {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!(
            "品质 {quality} 不存在于当前游戏上下文"
        )))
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

/// Even a draft that cannot currently be solved must round-trip its key.
/// Solver-only variables have no file representation. JSON maps NaN to null.
pub fn persisted_flow(flow: &DualVar) -> Result<(), RuntimeError> {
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
pub fn fluid_issue(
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

pub fn resource_issue(store: &PrototypeStore, id: &ResourceId) -> Option<String> {
    (!Processes::active(store).knows_resource(id))
        .then(|| format!("当前生产方式未声明资源 {id}，请核对已启用的扩展和资源契约版本"))
}

pub fn invalid_flow(key: &Resource, message: String) -> RuntimeError {
    let mut diagnostic = crate::Diagnostic::new("invalid-flow", message);
    diagnostic.flows.push(key.clone());
    RuntimeError::Diagnostic(Box::new(diagnostic))
}

pub mod category;
pub fn check_site(
    store: Option<&PrototypeStore>,
    site: Option<&Location>,
) -> Result<(), RuntimeError> {
    site.map_or(Ok(()), |l| validate_location(store, l))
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

pub fn check_indicators<'a>(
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
pub fn proposed_components(
    store: &PrototypeStore,
    id: MechanicId,
    row: metatorio_core::mechanic::MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    if let Some((group, label, name)) = conversion_selection(row) {
        require(store, group, label, name)?;
    }
    configured_components(store, id, row)
}

pub fn launch_silo<'a>(
    store: &'a PrototypeStore,
    name: &str,
) -> Result<&'a metatorio_data::RocketSiloComponent, RuntimeError> {
    require(store, PrototypeGroup::Entity, "火箭发射井", name)?;
    store
        .entity(name)
        .and_then(|r| r.component())
        .ok_or_else(|| RuntimeError::InvalidValue(format!("找不到火箭发射井 {name}")))
}

pub fn check_launch(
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
pub fn draft_components(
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
        mode.bind_tile(store, row.tile.map(String::as_str))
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
pub fn working_grade(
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

pub fn check_heat_grade(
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

pub fn heat_grade(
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
pub fn check_inlet(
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
pub fn fuel_choice(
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

/// Check one new game flow against the active catalog. IPC hosts doing
/// preflight validation must use the same rules as a World transaction.
pub fn require_flow(store: &PrototypeStore, flow: &DualVar) -> Result<(), RuntimeError> {
    validate_resource(Some(store), &Resource::from(flow.clone()))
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

/// A change to the default can join previously separate price lists.
/// Compare by resolved coordinates without changing either authoring row.
pub fn unique_prices<'a>(
    default: Option<&'a Location>,
    prices: impl IntoIterator<Item = &'a Resource>,
) -> Result<(), RuntimeError> {
    let mut seen = metatorio_sparse::AIndexSet::default();
    for key in prices {
        if !seen.insert(key.supply_key_at(default)) {
            return Err(crate::supply::duplicate_price(
                "同一地点和结算维度下的资源只能有一条外供价格。".into(),
            ));
        }
    }
    Ok(())
}
pub fn unique_terms<'a>(
    default: Option<&'a Location>,
    terms: impl IntoIterator<Item = &'a Resource>,
) -> Result<(), RuntimeError> {
    let mut seen = metatorio_sparse::AIndexSet::default();
    for key in terms {
        if !seen.insert(key.balance_key_at(default)) {
            return Err(RuntimeError::DuplicateExpressionFlow);
        }
    }
    Ok(())
}

pub fn validate_finite(name: &str, value: f64) -> Result<(), RuntimeError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!("{name}必须是有限数")))
    }
}

pub fn check_numbers(
    parts: metatorio_core::mechanic::MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    if let Some(&Some(heat)) = parts.heat {
        validate_finite("heat_temperature", heat)?;
    }
    if let Some(config) = parts.modules {
        for (i, tower) in config.beacons.iter().enumerate() {
            validate_finite("share", tower.share)
                .map_err(|e| RuntimeError::InvalidValue(format!("beacons[{i}]：{e}")))?;
        }
    }
    Ok(())
}
