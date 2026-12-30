//! Two replaceable layouts for non-recipe installations. These policies
//! choose rows and whole-device counts; the solve specifies neither.

use metatorio_factorio_output::MechanicId;
use std::collections::{HashMap, HashSet};

use metatorio_core::{NORMAL_QUALITY, mechanic::MechanicKind};
use metatorio_data::{ContainerComponent, ElectricPoleComponent, store::PrototypeStore};

use super::{DevicePlacement, Planner, Proposal};
use crate::{
    Blueprint, DeviceLoad, FactoryPlan, FluidPortRegistry, InputSide, LayoutOptions,
    ProductionDemand, dense, layout::GridBuilder, topology::Geometry,
};

pub struct SolarArray;

impl Planner for SolarArray {
    fn id(&self) -> &str {
        "factorio.solar-array"
    }
    fn label(&self) -> &str {
        "独立太阳能阵列"
    }
    fn propose<'a>(
        &self,
        demand: &'a ProductionDemand<'_>,
        options: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        pack(demand, options, MechanicKind::Solar)
    }
}

pub struct AgingBank;

impl Planner for AgingBank {
    fn id(&self) -> &str {
        "factorio.aging-bank"
    }
    fn label(&self) -> &str {
        "独立待腐库存区 · 手动装卸"
    }
    fn propose<'a>(
        &self,
        demand: &'a ProductionDemand<'_>,
        options: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        pack(demand, options, MechanicKind::Spoil)
    }
}

impl DeviceLoad {
    /// A bank dedicated to just this job, without sharing unused capacity.
    pub fn dedicated_count(&self) -> Result<usize, String> {
        let count = self.equivalents.ceil();
        if !count.is_finite() || !(1.0..=f64::from(u32::MAX)).contains(&count) {
            return Err(format!(
                "设备「{}」的数量超出蓝图实体编号范围。",
                self.entity.id
            ));
        }
        Ok(count as usize)
    }
}

pub(super) fn constraints(options: &LayoutOptions) -> Result<(), String> {
    if options.roboport.is_some()
        || options.input_side != InputSide::Any
        || options.output_side != InputSide::Any
        || !options.boxed_outputs.is_empty()
        || options.include_sandbox_io
    {
        return Err(
            "独立设备区没有物流接驳，不支持指定接驳边、成品装箱、机器人指令平台或沙盒供需设备。"
                .into(),
        );
    }
    Ok(())
}

fn fits(bounds: (i32, i32, i32, i32), options: &LayoutOptions) -> bool {
    let (x, y, right, bottom) = bounds;
    options
        .search
        .max_width
        .is_none_or(|w| right.abs_diff(x) < w)
        && options
            .search
            .max_height
            .is_none_or(|h| bottom.abs_diff(y) < h)
}

fn pack<'a>(
    source: &'a ProductionDemand<'_>,
    options: &LayoutOptions,
    kind: MechanicKind,
) -> Result<Option<Proposal<'a>>, String> {
    let mut tasks = source
        .activities()
        .filter(|r| r.mechanic.kind == kind)
        .map(|r| r.sol.mechanic)
        .peekable();
    if tasks.peek().is_none() {
        return Ok(None);
    }
    constraints(options)?;
    let electric = kind == MechanicKind::Solar;
    let mut plan = source
        .equipment_plan_for(source.registry.output_container(), tasks)
        .map_err(|e| e.to_string())?;
    // Limits on this strip search, not on the demand, on another planner,
    // or on Factorio's inventory and electricity equations.
    let mut area = 0u64;
    let mut widest = 1i32;
    let mut linear = 0i32;
    for load in plan.installations.iter().flat_map(|a| &a.devices) {
        let n = load.dedicated_count()?;
        let Some((w @ 1..=64, h @ 1..=64)) = load.footprint else {
            return Err(format!(
                "「{}」的尺寸超出当前阵列搜索范围。",
                load.entity.id
            ));
        };
        area += n as u64 * w as u64 * h as u64;
        if area > 750_000 {
            return Err("设备占地超出当前阵列搜索预算。".into());
        }
        widest = widest.max(w);
        linear += w * n as i32;
    }
    let max = options
        .search
        .max_width
        .map_or(linear, |w| w.min(linear as u32) as i32);
    if widest > max {
        return Err("单台设备的宽度已超过场地限制。".into());
    }
    let side = (area as f64).sqrt().ceil() as i32;
    let mut widths = vec![side, side + widest, side - widest];
    if options.search.max_width.is_some() {
        widths.push(max);
    }
    if let Some(height) = options.search.max_height {
        let min = area.div_ceil(u64::from(height.max(1))) as i32;
        widths.extend([min, min + widest, min * 2, max]);
    }
    for w in &mut widths {
        *w = (*w).clamp(widest, max);
    }
    widths.sort_unstable();
    widths.dedup();
    let mut winning = None;
    let mut best = (i64::MAX, usize::MAX);
    let mut failure = "当前阵列搜索未找到满足场地限制的布局。".to_string();
    for span in widths {
        let candidate = strip(source, &plan, options, span, electric);
        let (blueprint, origins) = match candidate {
            Ok(bp) => bp,
            Err(e) => {
                failure = e;
                continue;
            }
        };
        let bbox = bounds(&blueprint, &plan, options)?;
        if !fits(bbox, options) {
            continue;
        }
        let (l, t, r, b) = bbox;
        let score = (
            i64::from(r - l + 1) * i64::from(b - t + 1),
            blueprint.entities.len(),
        );
        if score < best {
            winning = Some((blueprint, origins));
            best = score;
        }
    }
    let (blueprint, origins) = winning.ok_or(failure)?;
    bind(&mut plan, &blueprint, origins)?;
    Ok(Some(Proposal::installation(source, blueprint, plan)))
}

fn strip(
    source: &ProductionDemand<'_>,
    plan: &FactoryPlan,
    options: &LayoutOptions,
    span: i32,
    electric: bool,
) -> Result<(Blueprint, Vec<(MechanicId, u32)>), String> {
    let mut placements = Vec::new();
    let mut grid = GridBuilder::new();
    let (mut x, mut y, mut height, mut row) = (0, 0, 0, 0);
    for (origin, device) in plan
        .installations
        .iter()
        .flat_map(|a| a.devices.iter().map(|d| (a.mechanic, d)))
    {
        let (w, h) = device.footprint.ok_or("缺少设备尺寸")?;
        for _ in 0..device.dedicated_count()? {
            if x + w > span {
                row += 1;
                x = 0;
                y += height;
                height = 0;
                if electric && row % 2 == 0 {
                    y += options.pole_size().1;
                }
                if i64::from(span) * i64::from(y + h) > 750_000 {
                    return Err("电网占地超出当前阵列搜索预算。".into());
                }
            }
            let id = grid
                .place_rect(&device.entity.id, x, y, w, h, None, |e| {
                    if !matches!(device.entity.quality.as_str(), "" | NORMAL_QUALITY) {
                        e.quality = Some(device.entity.quality.clone());
                    }
                })
                .map_err(|e| e.to_string())?;
            placements.push((origin, id));
            x += w;
            height = height.max(h);
        }
    }
    let mut blueprint = Blueprint::new(&plan.name, None, vec![]);
    blueprint.entities = grid.entities;
    if electric {
        wire(&mut blueprint, plan, options, source.delivery.store, vec![])?;
    }
    Ok((blueprint, placements))
}

/// A material router can only extend its top/bottom edges without
/// interrupting lanes. Equipment blocks can also use side strips. Keep
/// the electrical cover primitive independent of this placement choice.
pub(super) fn wire(
    bp: &mut Blueprint,
    plan: &FactoryPlan,
    opt: &LayoutOptions,
    store: &PrototypeStore,
    mut obstacles: Vec<(i32, i32, i32, i32)>,
) -> Result<(), String> {
    let geometry = Geometry::new(plan, opt);
    let mut loads = Vec::new();
    let mut first = 1;
    for e in &bp.entities {
        first = first.max(e.entity_number + 1);
        let rect = geometry.rect(e);
        obstacles.push(rect);
        if crate::catalog::is_electric_entity(store, &e.name) == Some(true) {
            loads.push(rect);
        }
    }
    if loads.is_empty() {
        return Ok(());
    }
    let post = check_pole(store, opt)?;
    let (l, t, r, b) = bounds(bp, plan, opt)?;
    let (w, h) = (r - l + 1, b - t + 1);
    let (pw, ph) = opt.pole_size();
    for rect in [
        (l, t, w, h),
        (l - pw, t, w + pw, h),
        (l, t, w + pw, h),
        (l, t - ph, w, h + ph),
        (l, t, w, h + ph),
        (l - pw, t - ph, w + 2 * pw, h + 2 * ph),
    ] {
        if i64::from(rect.2) * i64::from(rect.3) > 750_000 {
            continue;
        }
        let Some(power) = dense::power::cover(rect, &obstacles, &loads, first, opt) else {
            continue;
        };
        for (id, x, y) in power.poles {
            let mut pole = crate::schema::BlueprintEntity::new(
                id,
                &post.name,
                f64::from(x) + f64::from(pw) / 2.,
                f64::from(y) + f64::from(ph) / 2.,
            );
            pole.quality = opt.pole_quality.as_ref().map(|q| q.name.clone());
            bp.entities.push(pole);
        }
        bp.wires = power.wires;
        return Ok(());
    }
    Err("当前设备布局找不到兼容且连通的供电位置。".into())
}

/// Tie every entity to one stable source. Equal prototypes do not make
/// different temperature loops, fuels or operating points interchangeable.
pub(super) fn bind(
    plan: &mut FactoryPlan,
    bp: &Blueprint,
    placements: impl IntoIterator<Item = (MechanicId, u32)>,
) -> Result<(), String> {
    assign(
        plan,
        bp,
        placements
            .into_iter()
            .map(|(id, entity)| (id, DevicePlacement { entity, load: 0. })),
    )?;
    for device in plan.installations.iter_mut().flat_map(|a| &mut a.devices) {
        let count = device.placements.len();
        if count != 0 {
            for placement in &mut device.placements {
                placement.load = device.equivalents / count as f64;
            }
        }
    }
    Ok(())
}

pub(super) fn assign(
    plan: &mut FactoryPlan,
    bp: &Blueprint,
    placements: impl IntoIterator<Item = (MechanicId, DevicePlacement)>,
) -> Result<(), String> {
    let mut by_id = bp
        .entities
        .iter()
        .map(|e| (e.entity_number, e))
        .collect::<HashMap<_, _>>();
    let mut owners = plan
        .installations
        .iter_mut()
        .map(|a| (a.mechanic, a))
        .collect::<HashMap<_, _>>();
    for (owner, assignment) in placements {
        let entity = assignment.entity;
        let e = by_id
            .remove(&entity)
            .ok_or_else(|| format!("实体 #{entity} 缺失或重复分配"))?;
        let d = owners
            .get_mut(&owner)
            .and_then(|a| a.devices.iter_mut().find(|d| d.entity.id == e.name))
            .ok_or_else(|| format!("实体 #{entity} 与机制 #{} 不对应", owner.0))?;
        d.placements.push(assignment);
    }
    Ok(())
}

impl DeviceLoad {
    /// A count alone cannot certify an allocation. For example, 1.6 engines
    /// cannot run at 1.1 and 0.5. A third engine at 0.2 may be entirely valid.
    pub(crate) fn check_loads(&self) -> Result<(), String> {
        let mut total = metatorio_solver::CompensatedSum::default();
        for assignment in &self.placements {
            let fraction = assignment.load;
            if !fraction.is_finite() || fraction <= 0. || fraction > 1. {
                return Err(format!(
                    "实体 #{} 负荷 {fraction} 无效，缺少容量或分配超限。",
                    assignment.entity
                ));
            }
            total.add(fraction);
        }
        let expected = self.equivalents;
        if !expected.is_finite()
            || expected <= 0.
            || self.placements.is_empty()
            || (total.value() - expected).abs() > 1e-10 * expected
        {
            return Err(format!(
                "「{}」缺少或多算负荷，已分配 {}，应为 {expected}。",
                self.entity.id,
                total.value()
            ));
        }
        Ok(())
    }
}

pub(super) fn bounds(
    bp: &Blueprint,
    plan: &FactoryPlan,
    options: &LayoutOptions,
) -> Result<(i32, i32, i32, i32), String> {
    let geometry = Geometry::new(plan, options);
    let mut bounds = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for e in &bp.entities {
        let p = &e.position;
        if !p.x.is_finite() || !p.y.is_finite() || p.x.abs() > 1e9 || p.y.abs() > 1e9 {
            return Err(format!("实体 #{} 的坐标无效", e.entity_number));
        }
        let (x, y, w, h) = geometry.rect(e);
        if p.x != f64::from(x) + f64::from(w) / 2. || p.y != f64::from(y) + f64::from(h) / 2. {
            return Err(format!("实体 #{} 不在原型网格上", e.entity_number));
        }
        bounds.0 = bounds.0.min(x);
        bounds.1 = bounds.1.min(y);
        bounds.2 = bounds.2.max(x + w - 1);
        bounds.3 = bounds.3.max(y + h - 1);
    }
    Ok(bounds)
}

pub(super) fn measure(c: &mut Proposal<'_>, opts: &LayoutOptions) -> Result<(), String> {
    constraints(opts)?;
    let l = &mut c.layout;
    l.bounding_box = bounds(&c.blueprint, &c.plan, opts)?;
    l.total_entities = c.blueprint.entities.len();
    l.total_poles = c
        .blueprint
        .entities
        .iter()
        .filter(|e| opts.is_pole(&e.name))
        .count();
    l.total_machines = l.total_entities - l.total_poles;
    l.total_wires = c.blueprint.wires.len();
    for device in c.plan.installations.iter().flat_map(|a| &a.devices) {
        device.check_loads()?;
        l.additional_machines += device
            .placements
            .len()
            .saturating_sub(device.dedicated_count()?);
    }
    Ok(())
}

/// A continuous load proves a capacity inequality, not that Factorio
/// will dispatch independent generators at the requested different rates.
pub(super) fn assess(demand: &ProductionDemand<'_>, c: &mut Proposal<'_>) -> Result<(), String> {
    use metatorio_data::{AccumulatorComponent, GeneratorComponent, SolarPanelComponent};
    let rows = demand
        .activities()
        .map(|a| (a.sol.mechanic, a))
        .collect::<HashMap<_, _>>();
    let notes = &mut c.plan.unverified_production;
    let mut dispatch = None;
    let mut controlled = false;
    for a in &c.plan.installations {
        let row = rows.get(&a.mechanic).ok_or("缺少原始活动")?;
        let name = &a.devices.first().ok_or("缺少主体设备")?.entity.id;
        let rec = demand.delivery.store.entity(name).ok_or("缺少设备原型")?;
        let drain = |s: &metatorio_data::types::ElectricEnergySource| {
            s.drain.is_some_and(|d| d.amount != 0.)
        };
        match row.mechanic.kind {
            MechanicKind::Solar => {
                let balance = metatorio_core::expand::solar_balance_components(
                    &demand.context(),
                    row.mechanic,
                )
                .ok_or("无法还原光照")?;
                let panel = rec
                    .component::<SolarPanelComponent>()
                    .ok_or("缺少面板原型")?;
                let day = panel.performance_at_day * balance.peak_power;
                let night = if balance.continuous_daylight {
                    day
                } else {
                    panel.performance_at_night * balance.peak_power
                };
                if drain(&panel.energy_source)
                    || panel
                        .energy_source
                        .output_flow_limit
                        .is_some_and(|limit| limit.amount * 60. < day.max(night))
                {
                    notes.push(format!(
                        "「{name}」有待机耗电或输出限流，面板有效出力尚未确认。"
                    ));
                }
                if let Some(battery) = a.devices.get(1) {
                    let storage = demand
                        .delivery
                        .store
                        .entity(&battery.entity.id)
                        .and_then(|r| r.component::<AccumulatorComponent>())
                        .ok_or("缺少储能原型")?;
                    // Conservative rate test at the solved average using
                    // installed storage. Extra panels need not run at peak.
                    let charge = (day.max(night) - balance.average_power) * a.amount;
                    let release = (balance.average_power - day.min(night)) * a.amount;
                    let n = battery.placements.len() as f64;
                    let source = &storage.energy_source;
                    if drain(source)
                        || source
                            .input_flow_limit
                            .is_some_and(|limit| limit.amount * 60. * n < charge)
                        || source
                            .output_flow_limit
                            .is_some_and(|limit| limit.amount * 60. * n < release)
                    {
                        notes.push(format!(
                            "「{}」按库存容量配置，尚无法按原型限流和待机耗电保证昼夜供电。",
                            battery.entity.id
                        ));
                    }
                }
            }
            MechanicKind::Generator => {
                if rec
                    .component::<GeneratorComponent>()
                    .is_some_and(|g| drain(&g.energy_source))
                    || rec
                        .component::<metatorio_data::BurnerGeneratorComponent>()
                        .is_some_and(|g| drain(&g.energy_source))
                {
                    notes.push(format!("「{name}」有额外的待机耗电，净出力尚未确认。"));
                }
                for placement in &a.devices[0].placements {
                    let previous: f64 = *dispatch.get_or_insert(placement.load);
                    controlled |= (placement.load - previous).abs() > 1e-10;
                }
            }
            MechanicKind::Boiler
                if a.ports.iter().any(|p| {
                    matches!(
                        p.flow,
                        metatorio_core::DualVar::Heat | metatorio_core::DualVar::HeatAt { .. }
                    )
                }) =>
            {
                notes.push(format!("「{name}」需要独立热网，未验证传热量与温级。"));
            }
            _ => {}
        }
    }
    if controlled {
        notes.push("发电机需要不同负载率，尚未验证电网调度和分流可实现该分配。".into());
    }
    Ok(())
}

pub(crate) fn check_pole<'a>(
    store: &PrototypeStore,
    options: &'a LayoutOptions,
) -> Result<&'a crate::PoleSpec, String> {
    let post = options.pole.as_ref().ok_or("没有可用电线杆。")?;
    let name = &post.name;
    let Some(pole) = store
        .entity(name)
        .and_then(|p| p.component::<ElectricPoleComponent>())
    else {
        return Err(format!("无法确认电线杆原型「{name}」。"));
    };
    let bonus = options
        .pole_quality
        .as_ref()
        .map_or(0., |q| q.supply_distance_bonus);
    if crate::catalog::entity_footprint_from_store(store, name) != Some(options.pole_size())
        || options.supply_distance() > pole.supply_area_distance + bonus
        || post.wire_reach > pole.maximum_wire_distance
    {
        return Err(format!("电线杆「{name}」的覆盖参数与原型不符。"));
    }
    Ok(post)
}

/// Independent recheck, also used on decoded blueprints. A missing
/// accumulator must not be hidden by an extra panel of the same size.
pub(crate) fn check(
    bp: &Blueprint,
    plan: &FactoryPlan,
    store: &PrototypeStore,
    registry: &FluidPortRegistry,
    options: &LayoutOptions,
    tiles: &HashMap<(i32, i32), usize>,
    rect: impl Fn(&crate::schema::BlueprintEntity) -> (i32, i32, i32, i32),
) -> Result<(), String> {
    if plan.installations.is_empty() {
        return Ok(());
    }
    bounds(bp, plan, options)?;
    let mut entities = bp
        .entities
        .iter()
        .map(|e| (e.entity_number, e))
        .collect::<HashMap<_, _>>();
    if entities.len() != bp.entities.len() || entities.contains_key(&0) {
        return Err("设备编号重复或为零".into());
    }
    let mut owners = HashSet::new();
    for task in &plan.installations {
        if !owners.insert(task.mechanic) || task.devices.is_empty() {
            return Err(format!("设备没有唯一的原始机制 #{}", task.mechanic.0));
        }
        let contract = task.required_check(store)?;
        if task.contract.as_deref() != contract.map(|c| c.id) {
            return Err(format!(
                "机制 #{} 的设备契约与当前原型不符。",
                task.mechanic.0
            ));
        }
        for device in &task.devices {
            let name = device.entity.id.as_str();
            let grade = device.entity.quality.as_str();
            let grade = if grade.is_empty() {
                NORMAL_QUALITY
            } else {
                grade
            };
            crate::extract::check_quality(store, grade)?;
            let prototype = store
                .entity(name)
                .ok_or_else(|| format!("缺少设备原型「{name}」"))?;
            if device.footprint.is_none()
                || device.footprint != crate::catalog::entity_footprint_from_store(store, name)
                || (prototype.is_exact::<ContainerComponent>()
                    && !registry.available_container(name))
                || (task.kind == MechanicKind::Spoil && registry.storage_slots(name).is_none())
            {
                return Err(format!("当前原型或可达性无法实现「{name}」。"));
            }
            device.check_loads()?;
            for placement in &device.placements {
                let id = &placement.entity;
                let Some(entity) = entities.remove(id) else {
                    return Err(format!("缺少 {name}@{grade} 实体 #{id} 或重复分配"));
                };
                if entity.name != name
                    || entity.quality.as_deref().unwrap_or(NORMAL_QUALITY) != grade
                    || entity.recipe.is_some()
                    || entity.recipe_quality.is_some()
                    || !entity.items.is_empty()
                    // Capacity was proved for empty, unrestricted slots.
                    || entity.filter.is_some()
                    || entity.use_filters == Some(true)
                    || !entity.filters.is_empty()
                    || entity.infinity_settings.is_some()
                    || entity.control_behavior.is_some()
                    || entity.mirror == Some(true)
                    || crate::schema::Direction::from_u8(entity.direction.unwrap_or(0)).is_none()
                {
                    return Err(format!("独立设备 #{id} 的配置与原型不符"));
                }
                if let Some(rule) = contract {
                    let placed = super::InstalledDevice {
                        activity: task,
                        entity,
                        prototype,
                        load: placement.load,
                        rect: rect(entity),
                        blueprint: bp,
                        tiles,
                    };
                    rule.check.placement(&placed).map_err(|e| {
                        format!("{}，机制 #{}，实体 #{id}：{e}", rule.id, task.mechanic.0)
                    })?;
                }
            }
        }
    }
    if !entities.is_empty() {
        check_pole(store, options)?;
        if let Some(e) = entities.values().find(|e| !options.is_pole(&e.name)) {
            return Err(format!("独立设备区出现未分配的设备 #{}", e.entity_number));
        }
    }
    if super::utility::circuits(bp, plan, options, registry, store)? != plan.circuits {
        return Err("独立设备区的流体接点或负载与导出时不同。".into());
    }
    Ok(())
}
