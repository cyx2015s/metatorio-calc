//! Catalog checks shared by committed edits, detached frames and search providers.
use crate::{AutoBeaconPlan, MechanicId, RuntimeError};
use metatorio_core::{
    DualVar, Fuel, IdWithQuality, LocalActivity, Processes, Resource, ResourceId, dual_var::role,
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
