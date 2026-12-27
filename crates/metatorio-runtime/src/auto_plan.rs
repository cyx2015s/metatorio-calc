//! 自动规划：按规划偏好生成候选，完整模型与延迟定价共用同一组生产族。
//!
//! 为每种机制枚举候选实例（配方 × 机器 × 插件组合 × 信塔配置 × 品质），
//! 在这些候选内优化。按实际槽位枚举全部允许的插件多重集，包括部分填充。

use crate::solve::ExpandedVarId;
use metatorio_core::{
    Accessibility, Accessible, Context, IdWithQuality, Mechanic, ModuleConfig, NORMAL_QUALITY,
    energy::{fluid_input_bounds, integer_temperature_range, pump_load},
};
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};
use metatorio_data::types::{EnergySource, Modifier};
use metatorio_data::{
    AccumulatorComponent, AssemblingMachineComponent, BoilerComponent, BurnerGeneratorComponent,
    CraftingMachineComponent, EntityComponent, FluidComponent, GeneratorComponent, ItemComponent,
    MiningDrillComponent, ModuleComponent, OffshorePumpComponent, ReactorComponent,
    RecipeComponent, ResourceEntityComponent, RocketSiloComponent, SolarPanelComponent,
    TechnologyComponent, TileComponent,
};

thread_local! {
    static PHYSICAL_REFERENCE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Run a synchronous reference calculation on the calling thread. This
/// disables both column generation and compression of physically distinct
/// but equivalent candidates. Other workers keep their own strategy.
///
/// This is intended for small differential checks. It does not propagate
/// to tasks spawned inside `run`.
pub fn with_full_enumeration<T>(run: impl FnOnce() -> T) -> T {
    with_physical_reference(true, run)
}

/// Run the other half of a synchronous differential check, ignoring
/// `METATORIO_FULL_ENUM_AUTOPLAN` on this thread for the duration of `run`.
/// Normal backend selection and constraints still apply. For example,
/// a soft budget needs the complete LP even when HiGHS is available.
pub fn with_default_planner<T>(run: impl FnOnce() -> T) -> T {
    with_physical_reference(false, run)
}

fn with_physical_reference<T>(physical: bool, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<bool>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PHYSICAL_REFERENCE.set(self.0);
        }
    }
    let _restore = Restore(PHYSICAL_REFERENCE.replace(Some(physical)));
    run()
}

pub(crate) fn full_enumeration_requested() -> bool {
    PHYSICAL_REFERENCE
        .get()
        .unwrap_or_else(|| std::env::var_os("METATORIO_FULL_ENUM_AUTOPLAN").is_some())
}

/// 回写候选的过滤结果（含决策记录，见 [`crate::solve::SolveDiagnostics`]）。
pub struct UsedCandidates<T> {
    /// 判定为「实际使用」的候选（保持原顺序）。
    pub used: Vec<T>,
    /// 本次使用的过滤阈值。
    pub cutoff: f64,
    /// 参与判定的真实机制数量（不含辅助变量）。
    pub considered: usize,
}

/// 诊断中保留的历史截断阈值系数；绝不用于丢弃有效支撑集。
const TAIL_RATIO: f64 = 1e-9;
const ABSOLUTE_FLOOR: f64 = 1e-9;

/// 保留全部非零真实候选（含任意微小的上游流）。
/// 上述阈值仅用于诊断显示；辅助转换变量不计入候选。
pub fn used_candidates<T: Clone>(
    candidates: &[T],
    prim: impl IntoIterator<Item = (ExpandedVarId, f64)>,
) -> UsedCandidates<T> {
    let mut considered = 0;
    let mut max_amount = 0.0f64;
    let mut used = Vec::new();
    for (id, amount) in prim {
        let ExpandedVarId::Mechanic(mechanic) = id else {
            continue;
        };
        considered += 1;
        max_amount = max_amount.max(amount.abs());
        if amount != 0.0 {
            used.push(candidates[mechanic.0 as usize].clone());
        }
    }
    UsedCandidates {
        used,
        cutoff: (max_amount * TAIL_RATIO).max(ABSOLUTE_FLOOR),
        considered,
    }
}

/// 每个插件类别中「最好」的插件：`ModuleComponent.tier` 最大者。
///
/// 供「使用最佳插件」（[`crate::message::PlanningAction::UseBestModules`]）填充
/// 枚举插件列表。规则刻意保持简单且确定：
///
/// - **按当前可达性过滤**：不可达插件不进入枚举列表（否则自动规划会为实现
///   不了的组合白白枚举）；
/// - 每个 `module.category` 只取一个（tier 最大）；tier 并列时取名字最小者，
///   保证同一仓库上重复调用结果完全一致（配合 `replace` 的等价判断即可幂等）；
/// - `quality` 统一作用于所有条目——品质是「用哪一档插件」的选择，不是排序键。
pub fn best_modules(
    store: &PrototypeStore,
    accessibility: &Accessibility,
    quality: &str,
) -> Vec<IdWithQuality> {
    let mut best: std::collections::BTreeMap<String, (u32, String)> =
        std::collections::BTreeMap::new();
    for record in store.group(PrototypeGroup::Item) {
        let Some(module) = record.component::<ModuleComponent>() else {
            continue;
        };
        if !accessibility.is_accessible(&Accessible::Item(record.name.clone())) {
            continue;
        }
        best.entry(module.category.clone())
            .and_modify(|(tier, name)| {
                if module.tier > *tier || (module.tier == *tier && record.name < *name) {
                    *tier = module.tier;
                    *name = record.name.clone();
                }
            })
            .or_insert((module.tier, record.name.clone()));
    }
    best.into_values()
        .map(|(_, name)| IdWithQuality::new(name, quality))
        .collect()
}

/// 自动规划算出的机制与工厂现有机制是否等价（忽略顺序、忽略条目 id/enabled）。
///
/// 等价时不应回写文档：那会平白 bump revision、触发落盘并让求解缓存失效
/// （连续两次 auto-plan 会因此都重算）。
pub fn same_mechanics(existing: &[Mechanic], planned: &[Mechanic]) -> bool {
    existing.len() == planned.len()
        && existing::assignments(existing.iter().map(Some), planned)
            .iter()
            .all(Option::is_some)
}

/// 枚举候选配置所需的项目级参数。
pub struct EnumerateOptions {
    pub alternative_count: usize,
    pub machine_preferences: Vec<IdWithQuality>,
    pub enumerate_modules: Vec<IdWithQuality>,
    pub enumerate_beacons: Vec<crate::document::AutoBeaconPlan>,
    /// 项目品质上限（等级索引）。
    pub quality_limit: usize,
    /// 机器/设备使用的品质等级（工厂主品质）。
    pub major_quality: usize,
    /// 当前工厂的星球/地表（表面条件过滤；种子可用性）。
    pub planet: Option<String>,
    pub surface: Option<String>,
    /// 仅放宽候选枚举。保留所在星球、轨道和实际供需边界。
    pub ignore_surface_conditions: bool,
    /// Local heat grades offered by external inputs or target balances.
    pub heat_temperatures: Vec<f64>,
    /// 项目可达性（机器候选按此过滤：不可达机器不枚举）。
    /// `None` = 不做机器可达性过滤（测试/无项目可达性时）。
    pub accessibility: Option<metatorio_core::Accessibility>,
}

impl EnumerateOptions {
    // A signed target can supply the partial load of an exchanger at
    // exactly this grade. As in add_conversion_flows, only the LP decides
    // whether these balances actually allow any net heat consumption.
    pub(crate) fn set_heat_inputs<'a, F: 'a>(
        &mut self,
        sources: impl Iterator<Item = &'a F>,
        targets: &'a [crate::FlowTarget<F>],
        expressions: &'a [crate::TargetExpression<F>],
        local: impl Fn(&'a F) -> Option<&'a metatorio_core::DualVar>,
    ) {
        self.heat_temperatures.clear();
        self.heat_temperatures.extend(
            sources
                .chain(targets.iter().map(|t| &t.flow))
                .chain(
                    expressions
                        .iter()
                        .flat_map(|e| e.terms.iter().map(|t| &t.flow)),
                )
                .filter_map(local)
                .filter_map(|flow| match flow {
                    metatorio_core::DualVar::HeatAt { temperature } => Some(temperature.0),
                    _ => None,
                }),
        );
    }
}

#[derive(Clone, Copy)]
struct OmittedMachine<'a> {
    first: &'a str,
    selected: usize,
    available: usize,
}

/// 只留少量不同机型的实例。一次机型筛选可能覆盖数千种配方和多个地点。
#[derive(Default, Debug, Clone)]
pub struct MachineSearch {
    examples: Vec<(String, String)>,
}

impl MachineSearch {
    const MAX_EXAMPLES: usize = 3;

    fn record(&mut self, operation: &str, omitted: Option<OmittedMachine<'_>>) {
        let Some(OmittedMachine {
            first,
            selected,
            available,
        }) = omitted
        else {
            return;
        };
        if self.examples.len() < Self::MAX_EXAMPLES && !self.contains(first) {
            self.examples.push((
                first.to_owned(),
                format!("{operation} 选取 {selected}/{available}，未选 {first}"),
            ));
        }
    }

    fn contains(&self, first: &str) -> bool {
        self.examples.iter().any(|(name, _)| name == first)
    }

    pub(crate) fn merge(&mut self, other: Self) {
        for example in other.examples {
            if self.examples.len() < Self::MAX_EXAMPLES && !self.contains(&example.0) {
                self.examples.push(example);
            }
        }
    }

    /// 备选数量只限制自动补选，保留显式偏好。
    pub fn notices(&self) -> Vec<String> {
        if self.examples.is_empty() {
            return Vec::new();
        }
        let examples = self
            .examples
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("；");
        vec![format!(
            "机型候选已截断，可能遗漏可行或更优方案。例如 {examples}。可在规划偏好中增大替代数量，或将需要的制造机、采矿机或泵加入机器偏好。"
        )]
    }
}

pub(crate) fn with_planning_notices(mut message: String, notices: &[String]) -> String {
    for notice in notices {
        message.push('\n');
        message.push_str(notice);
    }
    message
}

#[derive(Default)]
pub struct CandidateSet {
    pub mechanics: Vec<Mechanic>,
    pub machine_search: MachineSearch,
    pub skipped_locked_recipes: usize,
}

/// Raw candidates, including locked recipes. Use [enumerate_with_coverage] to
/// inspect machine shortlists or select only unlocked recipes before materialization.
pub fn enumerate_all(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
) -> Vec<Mechanic> {
    enumerate_with_coverage(store, ctx, options, None, false).mechanics
}

pub fn enumerate_with_coverage(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    accessibility: Option<&Accessibility>,
    recipes_only: bool,
) -> CandidateSet {
    // Standalone callers may provide a default game plus an explicit orbit.
    // Give the physical checks the same environment as the surface filter.
    let mut orbital;
    let bound;
    let ctx = if options.surface.is_some() && !ctx.game.solar_continuous_daylight {
        orbital = ctx.game.clone();
        crate::solve::apply_environment_to_game_state(
            store,
            &mut orbital,
            options.planet.as_deref(),
            options.surface.as_deref(),
        );
        bound = Context::new(store, &orbital);
        &bound
    } else {
        ctx
    };
    enumerate_with_inputs(
        store,
        ctx,
        options,
        accessibility,
        &mut Enumeration::physical_rows(recipes_only),
        Default::default(),
        None,
    )
}

pub(crate) fn enumerate_with_inputs(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    accessibility: Option<&Accessibility>,
    enumeration: &mut Enumeration,
    inputs: fluids::LocalInputs<'_>,
    location: Option<&metatorio_core::Location>,
) -> CandidateSet {
    let recipes_only = enumeration.recipes_only();
    let (environment, fixed, mut local) =
        prepare_candidates(store, ctx, options, accessibility, enumeration, inputs);
    let mut set = CandidateSet::default();
    set.skipped_locked_recipes =
        families::visit_families(store, ctx, options, &environment, accessibility, |family| {
            if !recipes_only || matches!(family.operation, families::Operation::Recipe { .. }) {
                family.record_machines(&mut set.machine_search);
                if let Enumeration::Index(index) = enumeration {
                    index.collect(ctx, family, location);
                } else if !enumeration.defer(ctx, &family, &mut local, location) {
                    if !recipes_only {
                        local.observe(ctx, &family, |check| family.visit_candidates(ctx, check));
                    }
                    family.enumerate(ctx, &mut set.mechanics);
                }
            }
        });
    set.machine_search.merge(environment.fixed_search);
    set.mechanics.extend(fixed);
    if !recipes_only {
        local.add_converters(ctx, &mut set.mechanics);
    }
    set
}

/// Prepare the local fixed columns and each machine's admissible fuels once,
/// before either enumerating the full product or compiling delayed groups.
pub(crate) fn prepare_candidates<'a>(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    accessibility: Option<&Accessibility>,
    enumeration: &mut Enumeration,
    mut inputs: fluids::LocalInputs<'a>,
) -> (SurfaceEnvironment, Vec<Mechanic>, fluids::LocalInputs<'a>) {
    let mut environment = SurfaceEnvironment::new(store, options);
    let mut fixed = Vec::new();
    if !enumeration.recipes_only() {
        enumerate_simple(store, ctx, options, &environment, &mut fixed);
        environment.fixed_search =
            enumerate_energy(store, ctx, options, &environment, &inputs, &mut fixed);
        enumerate_tiles(store, ctx, options, &mut environment, &mut fixed);
    }
    fluids::bind(
        ctx,
        options,
        accessibility,
        &mut environment,
        &mut fixed,
        &mut inputs,
        enumeration,
    );
    (environment, fixed, inputs)
}

/// 地格抽取机制（抽水 / 抽岩浆 / 抽油…）。
///
/// 判据全部来自原型数据：**地格**必须有 `TileComponent.fluid`（决定产出哪种流体）、
/// 且必须是当前环境初始生成或递归铺设可达的（`surface_available_tiles`）；**机械**必须有
/// `OffshorePumpComponent`（决定速率 `pumping_speed`）。原版 offshore-pump 的
/// `fluid_box` 没有 filter——抽什么由地格决定——所以两者必须分开配。
///
/// 这也**取代**了原来 `planet_autoplaced_flows` 里那条「tile → 流体」的隐式免费流：
/// 水从此由机制显式产出、出现在机制面板上，并作为真实候选参与成本优化（mod 里可能
/// 有别的产同种流体的方式，显式更利于解读）。
///
/// **销毁**（`TileDispose`）也在同一趟里枚举：当前环境只取**一个**
/// `destroys_dropped_items` 的地格，再对每个物品及其各档品质展开——只需一个地格就能
/// 代表该环境的销毁途径，按地格展开只会让候选数乘上地格数。
pub(crate) fn enumerate_tiles(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    environment: &mut SurfaceEnvironment,
    out: &mut Vec<Mechanic>,
) {
    let major_quality = quality_name(ctx, options.major_quality);
    // None 表示显式忽略地格闭包，保留所有具有对应能力的原型。
    let generated = environment.available_tiles.as_ref();
    if generated.is_some_and(|tiles| tiles.is_empty()) {
        return;
    }
    // Rank unpinned alternatives at the quality that will actually be used.
    // An incompatible or unpowered pump must not consume an alternative slot.
    let multiplier = store
        .get(PrototypeGroup::Quality, &major_quality)
        .and_then(|r| r.component::<metatorio_data::QualityComponent>())
        .map_or(1., |q| q.default_multiplier());
    let rate = |r: PrototypeRecord<'_>| {
        pump_load(r.component::<OffshorePumpComponent>()?, multiplier)
            .ok()
            .map(|v| v.rate)
    };
    let mut disposal_tile: Option<String> = None;
    for record in store.group(PrototypeGroup::Tile) {
        if metatorio_solver::control::check_cancelled().is_err() {
            return;
        }
        if generated.is_some_and(|tiles| !tiles.contains(&record.name)) {
            continue;
        }
        let Some(tile) = record.component::<TileComponent>() else {
            continue;
        };
        // 平台优先使用真实存在的背景地格。精简原型可能只含启动包可铺出的销毁地格。
        if (environment.is_space_platform && record.name == "empty-space")
            || (tile.destroys_dropped_items && disposal_tile.is_none())
        {
            disposal_tile = Some(record.name.clone());
        }
        if tile.fluid.is_none() {
            continue;
        }
        let (machines, omitted) = pick_machines(
            store.group(PrototypeGroup::Entity),
            &environment.machine_preferences,
            options.alternative_count,
            &major_quality,
            |machine| {
                rate(machine).is_some() && entity_available(store, machine, options, environment)
            },
            |machine| rate(machine).unwrap_or_default(),
        );
        environment.fixed_search.record(&record.name, omitted);
        for machine in machines {
            out.push(Mechanic::TileExtract(metatorio_core::TileExtractMechanic {
                tile: record.name.clone(),
                machine,
            }));
        }
    }

    if let Some(tile) = disposal_tile {
        for record in store.group(PrototypeGroup::Item) {
            if metatorio_solver::control::check_cancelled().is_err() {
                return;
            }
            // 销毁消耗精确的物品品质。机器主品质不能代替配方或采矿产生的副产品品质。
            for quality in 0..=options.quality_limit {
                out.push(Mechanic::TileDispose(metatorio_core::TileDisposeMechanic {
                    tile: tile.clone(),
                    item: IdWithQuality::new(record.name.clone(), quality_name(ctx, quality)),
                }));
            }
        }
    }
}

/// 同一次枚举共享地形闭包，避免为每个机器/配方重复计算铺地可达性。
pub(crate) struct SurfaceEnvironment {
    fuels: fluids::FuelCatalog,
    machine_preferences: Vec<IdWithQuality>,
    pub(crate) fixed_search: MachineSearch,
    pub(crate) properties: Option<std::collections::BTreeMap<String, f64>>,
    tiles: Option<Vec<TileComponent>>,
    available_tiles: Option<std::collections::HashSet<String>>,
    is_space_platform: bool,
}

impl SurfaceEnvironment {
    pub(crate) fn new(store: &PrototypeStore, options: &EnumerateOptions) -> Self {
        let mut env = Self::at(
            store,
            options.planet.as_deref(),
            options.surface.as_deref(),
            options.ignore_surface_conditions,
        );
        // Check grades once per location. A legacy dump without a quality
        // table has only the implicit normal grade.
        let order = store.quality_order();
        let mut seen = std::collections::HashSet::new();
        for machine in &options.machine_preferences {
            let allowed = if order.is_empty() {
                machine.quality == NORMAL_QUALITY
            } else {
                order
                    .iter()
                    .position(|q| q == &machine.quality)
                    .is_some_and(|i| i <= options.quality_limit)
                    && options
                        .accessibility
                        .as_ref()
                        .is_none_or(|a| a.allows_preferred_quality(&machine.quality))
            };
            if allowed && seen.insert(machine) {
                env.machine_preferences.push(machine.clone());
            }
        }
        env
    }

    fn at(
        store: &PrototypeStore,
        planet: Option<&str>,
        surface: Option<&str>,
        ignore: bool,
    ) -> Self {
        let available_tiles =
            (!ignore).then(|| crate::planet::surface_available_tiles(store, planet, surface));
        let tiles = available_tiles
            .as_ref()
            .filter(|_| planet.is_some() || surface.is_some())
            .map(|names| {
                names
                    .iter()
                    .filter_map(|name| {
                        store
                            .get(PrototypeGroup::Tile, name)
                            .and_then(|record| record.component::<TileComponent>())
                            .cloned()
                    })
                    .collect()
            });
        Self {
            fuels: Default::default(),
            machine_preferences: Vec::new(),
            fixed_search: Default::default(),
            properties: if ignore {
                None
            } else {
                crate::planet::surface_properties_of(store, planet, surface)
            },
            tiles,
            available_tiles,
            is_space_platform: crate::planet::is_space_platform(surface),
        }
    }

    pub(crate) fn allows_ground(&self) -> bool {
        !self.is_space_platform || self.available_tiles.is_none()
    }
}

/// 表面属性与地格放置限制都是硬约束；在候选排名/截取之前检查。
pub(crate) fn buildable_on_surface(
    store: &PrototypeStore,
    record: PrototypeRecord<'_>,
    environment: &SurfaceEnvironment,
) -> bool {
    let Some(entity) = record.component::<EntityComponent>() else {
        return true;
    };
    if let Some(properties) = &environment.properties
        && !crate::planet::surface_condition_satisfied(
            store,
            &entity.surface_conditions,
            properties,
        )
    {
        return false;
    }
    let Some(tiles) = &environment.tiles else {
        return true;
    };
    // collision_mask 只作用于建筑本体；不同 buildability rule 的区域可以使用
    // 不同地格（如抽水机的岸边与取水区），不能要求同一地格满足所有区域。
    let has_layers =
        |tile: &TileComponent, layers: &std::collections::BTreeMap<String, serde_json::Value>| {
            layers
                .keys()
                .any(|layer| tile.collision_mask.layers.contains_key(layer))
        };
    entity.collision_mask.as_ref().is_none_or(|mask| {
        mask.layers.is_empty() || tiles.iter().any(|tile| !has_layers(tile, &mask.layers))
    }) && entity.tile_buildability_rules.iter().all(|rule| {
        tiles.iter().any(|tile| {
            rule.required_tiles.as_ref().is_none_or(|mask| {
                mask.layers
                    .keys()
                    .all(|layer| tile.collision_mask.layers.contains_key(layer))
            }) && rule
                .colliding_tiles
                .as_ref()
                .is_none_or(|mask| !has_layers(tile, &mask.layers))
        })
    })
}

/// 在排名/截取替代机器之前过滤，避免未解锁的高速机器占满候选名额。
pub(crate) fn entity_available(
    store: &PrototypeStore,
    record: PrototypeRecord<'_>,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
) -> bool {
    buildable_on_surface(store, record, environment)
        && options.accessibility.as_ref().is_none_or(|accessibility| {
            accessibility.is_accessible(&Accessible::Entity(record.name.clone()))
        })
}

/// A tower is a preference, not a hard constraint. Validate its own sockets
/// before expanding machine combinations. Receiver limits apply per family.
pub(crate) fn check_beacon_plan(
    store: &PrototypeStore,
    plan: &crate::document::AutoBeaconPlan,
    access: Option<&Accessibility>,
) -> Result<(), crate::RuntimeError> {
    let rows = &plan.module_config.beacons;
    if plan.strategy == crate::BeaconLayoutStrategy::Custom {
        metatorio_core::modules::check_beacons(store, rows)
    } else {
        // Old templates can carry placeholder counts/shares. Geometry
        // replaces these fields. Only one tower of modules is installed.
        match rows.as_slice() {
            [] => Ok(()),
            [tower] => tower.check_modules(store, 1),
            _ => Err("自动布局只支持一行单塔配置".into()),
        }
    }
    .map_err(crate::RuntimeError::InvalidValue)?;
    // Saved preferences may predate a mod or force switch. Installed rows
    // tolerate absent prototypes for repair, but a new candidate must be
    // buildable as a whole. Do not price a partially populated tower.
    crate::validate::validate_beacon_plan(store, plan)?;
    if let Some(access) = access
        && let Some((module, _)) = rows
            .iter()
            .filter(|b| b.count > 0 || plan.strategy != crate::BeaconLayoutStrategy::Custom)
            .flat_map(|b| &b.modules)
            .find(|(id, count)| *count > 0 && access.module_locked(&id.id))
    {
        return Err(crate::RuntimeError::InvalidValue(format!(
            "里程碑已锁定插件 {}",
            module.id
        )));
    }
    Ok(())
}

/// 当前表面可用的枚举插件塔方案：方案里**每个**插件塔实体都要能在此建造。
pub(crate) fn buildable_beacon_plans<'a>(
    store: &PrototypeStore,
    options: &'a EnumerateOptions,
    environment: &SurfaceEnvironment,
    access: Option<&Accessibility>,
) -> Vec<&'a crate::document::AutoBeaconPlan> {
    options
        .enumerate_beacons
        .iter()
        .filter(|plan| check_beacon_plan(store, plan, access).is_ok())
        .filter(|plan| {
            plan.module_config.beacons.iter().all(|bc| {
                store
                    .get(PrototypeGroup::Entity, &bc.beacon.id)
                    .is_some_and(|record| entity_available(store, record, options, environment))
            })
        })
        .collect()
}

// ── 通用工具 ──────────────────────────────────────────────────────

pub(crate) fn quality_name(ctx: &Context, level: usize) -> String {
    ctx.game
        .qualities
        .get(level)
        .cloned()
        .or_else(|| ctx.prototype.quality_order().get(level).cloned())
        .unwrap_or_else(|| NORMAL_QUALITY.to_string())
}

fn fluid_record<'a>(ctx: &'a Context, name: &str) -> Option<&'a FluidComponent> {
    ctx.prototype
        .get(PrototypeGroup::Fluid, name)
        .and_then(|record| record.component())
}

pub use metatorio_core::modules::module_allowed;

/// 保留兼容的显式偏好，再按分数补足到 alternative_count 种机型。
/// 分数复刻原版 measure_crafter（速度/碰撞箱面积 ×
/// (1+基础效果速度) × (1+基础效果产能×2) × 电动机器×8 × (1+插件槽)）。
/// 自动枚举出的机器品质 = 主品质；与用户偏好重复时优先用户的品质。
fn pick_machines<'a, F, S>(
    records: impl Iterator<Item = PrototypeRecord<'a>>,
    prefs: &[IdWithQuality],
    alternative_count: usize,
    major_quality: &str,
    matches: F,
    score: S,
) -> (Vec<IdWithQuality>, Option<OmittedMachine<'a>>)
where
    F: Fn(PrototypeRecord<'a>) -> bool,
    S: Fn(PrototypeRecord<'a>) -> f64,
{
    let mut candidates: Vec<_> = records
        .filter(|&record| matches(record))
        .map(|record| (record, score(record)))
        .collect();
    let mut out: Vec<IdWithQuality> = Vec::new();
    let available = candidates.len();
    // 同机型的不同偏好品质均保留，只占一个名额。实体表按名称唯一。
    for pref in prefs {
        if let Some(index) = candidates
            .iter()
            .position(|(record, _)| record.name == pref.id)
        {
            candidates.remove(index);
        } else if !out.iter().any(|m| m.id == pref.id) {
            continue;
        }
        out.push(pref.clone());
    }
    candidates.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.name.cmp(&b.0.name))
    });
    let preferred = available - candidates.len();
    for (i, (record, _)) in candidates.into_iter().enumerate() {
        let selected = preferred + i;
        if selected >= alternative_count.max(1) {
            let omitted = OmittedMachine {
                first: &record.identity().name,
                selected,
                available,
            };
            return (out, Some(omitted));
        }
        out.push(IdWithQuality::new(
            record.name.clone(),
            major_quality.to_string(),
        ));
    }
    (out, None)
}

/// 机器打分（复刻原版 recipe.rs::measure_crafter）：
/// 速度 / 碰撞箱面积 × (1+基础效果速度) × (1+基础效果产能×2) × 电动×8 × (1+插件槽)。
pub(crate) fn crafter_score(
    machine: &CraftingMachineComponent,
    entity: Option<&EntityComponent>,
    slots: usize,
    recipe: &RecipeComponent,
    scripted: Option<metatorio_data::types::Effect>,
) -> f64 {
    let area = entity
        .and_then(|e| e.collision_box.as_ref())
        .map_or(25.0, |bb| (bb.1.0 - bb.0.0).abs() * (bb.1.1 - bb.0.1).abs());
    let mut score = machine.crafting_speed / area;
    // Apply receiver limits even without a script tower. A raw speed of -1
    // otherwise gives all Py moss farms a zero score before the shortlist.
    let receiver = machine.effect_receiver.as_ref();
    let scripted = scripted.filter(|_| receiver.is_none_or(|r| r.uses_beacon_effects));
    if receiver.is_some() || scripted.is_some() {
        let base = metatorio_core::expand::recipe_effects(
            machine,
            recipe,
            0.,
            scripted.unwrap_or_default(),
        );
        score *= 1.0 + base.speed;
        score *= 1.0 + (base.productivity * 2.0);
    }
    if matches!(machine.energy_source, EnergySource::Electric(_)) {
        score *= 8.0;
    }
    score *= 1.0 + slots as f64;
    score
}

/// 采矿机打分（复刻原版 mining.rs::measure_miner）：mining_speed 同构。
pub(crate) fn miner_score(
    miner: &MiningDrillComponent,
    entity: Option<&EntityComponent>,
    slots: usize,
) -> f64 {
    let area = entity
        .and_then(|e| e.collision_box.as_ref())
        .map_or(25.0, |bb| (bb.1.0 - bb.0.0).abs() * (bb.1.1 - bb.0.1).abs());
    let mut score = miner.mining_speed / area;
    if miner.effect_receiver.is_some() {
        let base = metatorio_core::expand::mining_effects(miner, 0., Default::default());
        score *= 1.0 + base.speed;
        score *= 1.0 + (base.productivity * 2.0);
    }
    if matches!(miner.energy_source, EnergySource::Electric(_)) {
        score *= 8.0;
    }
    score *= 1.0 + slots as f64;
    score
}

/// Resolve geometry once per machine/recipe, before expanding quality and module combinations.
pub(crate) fn beacon_variants(
    store: &PrototypeStore,
    plans: &[&crate::document::AutoBeaconPlan],
    machine: &str,
    recipe: Option<&RecipeComponent>,
    uses_beacons: bool,
) -> Vec<Vec<metatorio_core::BeaconConfig>> {
    let mut variants = vec![Vec::new()];
    if uses_beacons {
        for plan in plans {
            if let Some(config) =
                crate::beacon_strategy::resolve_auto_beacon_plan(store, plan, machine, recipe)
                && !variants.contains(&config)
            {
                variants.push(config);
            }
        }
    }
    variants
}

pub(crate) mod existing;
pub(crate) mod families;
pub(crate) mod fluids;
mod for_solve;
mod quote_index;
pub(crate) use for_solve::Enumeration;
pub(crate) use quote_index::{RecipeIndex, RecipeValues};

// ── 简单机制（无机器/插件） ───────────────────────────────────────

pub(crate) fn enumerate_simple(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
    out: &mut Vec<Mechanic>,
) {
    let quality_range = options.quality_limit + 1;
    let ground = environment.allows_ground();
    // 发射产物依赖可用的发射井，不能仅凭物品存在 rocket_launch_products 就枚举。
    let can_launch = store.group(PrototypeGroup::Entity).any(|record| {
        record.component::<RocketSiloComponent>().is_some()
            && entity_available(store, record, options, environment)
    });
    // 变质 / 种植 / 物品燃料 / 火箭发射
    for record in store.group(PrototypeGroup::Item) {
        if metatorio_solver::control::check_cancelled().is_err() {
            return;
        }
        let Some(item) = record.component::<ItemComponent>() else {
            continue;
        };
        let has_spoil = item.spoil_result.as_deref().is_some_and(|r| !r.is_empty());
        let has_plant = item.plant_result.as_deref().is_some_and(|r| !r.is_empty());
        let has_fuel = item.fuel_value().amount > 0.0;
        let has_launch = !item.rocket_launch_products.is_empty();
        let has_science = record
            .component::<metatorio_data::store::SciencePack>()
            .is_some();
        if !has_spoil && !has_plant && !has_fuel && !has_launch && !has_science {
            continue;
        }
        for quality in 0..quality_range {
            let id = IdWithQuality::new(record.name.clone(), quality_name(ctx, quality));
            if has_science {
                out.push(Mechanic::VirtualScience(
                    metatorio_core::VirtualScienceMechanic { item: id.clone() },
                ));
            }
            if has_spoil {
                out.push(Mechanic::Spoil(metatorio_core::SpoilMechanic {
                    item: id.clone(),
                }));
            }
            // 种子可用性：种植物要求的 tile 与星球生成 tile 交集，回退 default_import_location
            if has_plant && ground {
                let plant_entity = item.plant_result.as_deref().unwrap_or("");
                let available = options.ignore_surface_conditions
                    || crate::planet::seed_available_on_planet(
                        store,
                        item,
                        plant_entity,
                        options.planet.as_deref(),
                    );
                if available
                    && store
                        .entity(plant_entity)
                        .is_some_and(|record| buildable_on_surface(store, record, environment))
                {
                    out.push(Mechanic::Plant(metatorio_core::PlantMechanic {
                        seed: id.clone(),
                    }));
                }
            }
            if has_fuel {
                out.push(Mechanic::ItemFuel(metatorio_core::ItemFuelMechanic {
                    item: id.clone(),
                }));
            }
            if has_launch && can_launch {
                out.push(Mechanic::ItemLaunch(metatorio_core::ItemLaunchMechanic {
                    item: id.clone(),
                    weight_mode: false,
                }));
            }
        }
    }
    // 流体燃料 / 流体热
    for record in store.group(PrototypeGroup::Fluid) {
        let Some(fluid) = record.component::<FluidComponent>() else {
            continue;
        };
        if fluid.fuel_value().amount > 0.0 {
            // 燃料只看热值、与温度无关 → 每个热值流体只需**一个**候选
            // （展开时用覆盖整个可行温度区间的变量，温度交给温度转换去挑）。
            out.push(Mechanic::FluidFuel(metatorio_core::FluidFuelMechanic {
                fluid: record.name.clone(),
            }));
        }
        // 保留最高温档。外供和当地可生产的其他档位由 fluids::bind 补齐。
        let temperature = fluid.max_temperature.unwrap_or(fluid.default_temperature);
        if temperature > fluid.default_temperature {
            out.push(Mechanic::FluidHeat(metatorio_core::FluidHeatMechanic {
                fluid: record.name.clone(),
                temperature: Some(temperature as i32),
            }));
        }
    }
}

// ── 能量机制（发电机/锅炉/反应堆） ───────────────────────────────

pub(crate) fn enumerate_energy(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
    inputs: &fluids::LocalInputs<'_>,
    out: &mut Vec<Mechanic>,
) -> MachineSearch {
    let energy_start = out.len();
    let mut heat_temperatures = options.heat_temperatures.clone();
    let fluid_temperatures = store.fluid_temperatures_with_reactors(&ctx.game.reactor_neighbours);
    let major_quality = quality_name(ctx, options.major_quality);
    let quality_range = options.quality_limit + 1;
    // 能量设备同样受表面条件约束（如只能建在特定星球的发电机/锅炉）。
    for record in store.group(PrototypeGroup::Entity) {
        if metatorio_solver::control::check_cancelled().is_err() {
            return MachineSearch::default();
        }
        // 能量机器（发电机/锅炉/反应堆）可达性过滤：当前项目科技未解锁的机器不枚举。
        if let Some(accessibility) = &options.accessibility
            && !accessibility
                .is_accessible(&metatorio_core::Accessible::Entity(record.name.clone()))
        {
            continue;
        }
        if !buildable_on_surface(store, record, environment) {
            continue;
        }
        if let Some(generator) = record.component::<GeneratorComponent>() {
            let Some(fluid_name) = generator.fluid_box.filter.clone() else {
                continue;
            };
            let Some(fluid) = fluid_record(ctx, &fluid_name) else {
                continue;
            };
            let Some([lo, hi]) = integer_temperature_range(fluid_input_bounds(
                fluid,
                generator.minimum_input_temperature,
                generator.maximum_input_temperature,
            )) else {
                continue;
            };
            // 燃料型发电机（burns_fluid = true）：出力来自 fluid.fuel_value，与温度
            // **无关**——加热不增加任何电量。所以不逐温度枚举，只出一个候选，由
            // expand_generator 展开成"覆盖整个可行温度区间"的流体温度变量；具体
            // 温度交给辅助的温度转换去挑（既少枚举，也不会逼求解器为无意义的温度
            // 去加热燃料）。
            if generator.burns_fluid {
                out.push(Mechanic::Generator(metatorio_core::GeneratorMechanic {
                    generator: IdWithQuality::new(record.name.clone(), major_quality.clone()),
                    fluid: fluid_name.clone(),
                    temperature: None,
                }));
            } else {
                // maximum_temperature 只封顶出力；输入硬上限是 maximum_input_temperature。
                // 保留低于额定温度的供应（如 SE 的 415°C 蒸汽）及更高温的副产物。
                let fallback = if generator.maximum_temperature > 0.0 {
                    generator.maximum_temperature
                } else {
                    fluid.default_temperature
                };
                let temperatures = inputs.generator_points(
                    &fluid_name,
                    fluid_temperatures
                        .get(&fluid_name)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                    [lo, hi],
                    fluid.default_temperature,
                    Some(fallback as i32),
                );
                for temperature in temperatures {
                    out.push(Mechanic::Generator(metatorio_core::GeneratorMechanic {
                        generator: IdWithQuality::new(record.name.clone(), major_quality.clone()),
                        fluid: fluid_name.clone(),
                        temperature: Some(temperature),
                    }));
                }
            }
        }
        if let Some(generator) = record.component::<BurnerGeneratorComponent>()
            && metatorio_core::energy::validate_burner_generator(generator).is_ok()
        {
            // 物品、品质和燃尽产物由 ItemFuel 候选结算。发电机仅购买兼容的焦耳。
            out.push(Mechanic::Generator(metatorio_core::GeneratorMechanic {
                generator: IdWithQuality::new(&record.name, &major_quality),
                ..Default::default()
            }));
        }
        if let Some(boiler) = record.component::<BoilerComponent>() {
            match boiler.mode() {
                metatorio_data::types::BoilerMode::OutputToSeparatePipe => {
                    // 换流体的锅炉（水→蒸汽）：输出温度由原型的
                    // `target_temperature` 决定，枚举一个候选即可。
                    let Some(fluid) = boiler.fluid_box.filter.clone() else {
                        continue;
                    };
                    out.push(Mechanic::Boiler(metatorio_core::BoilerMechanic {
                        boiler: IdWithQuality::new(record.name.clone(), major_quality.clone()),
                        fluid,
                        temperature: None,
                        output_temperature: None,
                        heat_temperature: None,
                        fuel: None,
                    }));
                }
                metatorio_data::types::BoilerMode::HeatFluidInside => {
                    // 连续加热（同一流体升温），输出温度可以任选：按流体温度表
                    // 枚举**相邻档** T_i → T_{i+1}（T1→T2、T2→T3、T3→T4…）。
                    // 原型有 filter 就只枚举那个流体；没有 filter 的通用加热器
                    // （如 fluid-heater）枚举表里所有可升温的流体，让求解器挑。
                    let fluids: Vec<String> = match boiler.fluid_box.filter.clone() {
                        Some(filter) => vec![filter],
                        None => fluid_temperatures
                            .iter()
                            .filter(|(_, temperatures)| temperatures.len() >= 2)
                            .map(|(name, _)| name.clone())
                            .collect(),
                    };
                    for fluid_name in fluids {
                        let temperatures = fluid_temperatures
                            .get(&fluid_name)
                            .cloned()
                            .unwrap_or_default();
                        for pair in temperatures.windows(2) {
                            let (lower, upper) = (pair[0], pair[1]);
                            if upper <= lower {
                                continue;
                            }
                            out.push(Mechanic::Boiler(metatorio_core::BoilerMechanic {
                                boiler: IdWithQuality::new(
                                    record.name.clone(),
                                    major_quality.clone(),
                                ),
                                fluid: fluid_name.clone(),
                                temperature: Some(lower),
                                output_temperature: Some(upper),
                                heat_temperature: None,
                                fuel: None,
                            }));
                        }
                    }
                }
            }
        }
        if record.has("FusionReactorComponent") {
            out.push(Mechanic::FusionReactor(
                metatorio_core::FusionReactorMechanic {
                    reactor: IdWithQuality::new(record.name.clone(), major_quality.clone()),
                    neighbours: None,
                    fuel: None,
                },
            ));
        }
        if let Some(generator) = record.component::<metatorio_data::FusionGeneratorComponent>()
            && let Some(name) = generator.input_fluid_box.filter.as_deref()
            && let Some(fluid) = fluid_record(ctx, name)
            && let Some([lo, hi]) = integer_temperature_range(fluid_input_bounds(
                fluid,
                generator.minimum_input_temperature,
                generator.maximum_input_temperature,
            ))
        {
            if generator.burns_fluid && fluid.fuel_value().amount > 0.0 {
                out.push(Mechanic::FusionGenerator(
                    metatorio_core::FusionGeneratorMechanic {
                        generator: IdWithQuality::new(record.name.clone(), major_quality.clone()),
                        temperature: None,
                    },
                ));
            } else if !generator.burns_fluid {
                // 聚变发电机按绝对温度计算能量，非燃烧蒸汽机按温差计算。
                for temperature in inputs.generator_points(
                    name,
                    fluid_temperatures
                        .get(name)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                    [lo, hi],
                    0.0,
                    None,
                ) {
                    out.push(Mechanic::FusionGenerator(
                        metatorio_core::FusionGeneratorMechanic {
                            generator: IdWithQuality::new(
                                record.name.clone(),
                                major_quality.clone(),
                            ),
                            temperature: Some(temperature),
                        },
                    ));
                }
            }
        }
        if let Some(reactor) = record.component::<ReactorComponent>()
            && reactor.can_supply_heat()
        {
            heat_temperatures.push(reactor.heat_buffer.max_temperature);
            out.push(Mechanic::Reactor(metatorio_core::ReactorMechanic {
                reactor: IdWithQuality::new(record.name.clone(), major_quality.clone()),
                fuel: None,
                neighbours: None,
            }));
        }
    }
    // Between the idle threshold and full load the attainable power is
    // linear in the temperature headroom. Only actual supply grades can
    // introduce useful breakpoints. Retain the rated column as well.
    heat_temperatures.sort_by(f64::total_cmp);
    heat_temperatures.dedup();
    for i in energy_start..out.len() {
        let Mechanic::Boiler(base) = &out[i] else {
            continue;
        };
        let Some(boiler) = store
            .entity(&base.boiler.id)
            .and_then(|r| r.component::<BoilerComponent>())
        else {
            continue;
        };
        let EnergySource::Heat(source) = &boiler.energy_source else {
            continue;
        };
        let Some(load) = metatorio_core::expand::boiler_heat_load(ctx, boiler, base) else {
            continue;
        };
        let base = base.clone();
        for &t in &heat_temperatures {
            if t > source.min_working_temperature && t < load.temperature {
                let mut partial = base.clone();
                partial.heat_temperature = Some(t);
                out.push(Mechanic::Boiler(partial));
            }
        }
    }
    // 轨道恒定发电只枚举面板；地面需要储能时才组合蓄电器。
    // 太阳能板按满日照功率排序、蓄电器按容量排序，限制候选数量避免组合爆炸。
    let mut panels: Vec<(String, f64)> = Vec::new();
    let mut accumulators: Vec<(String, f64)> = Vec::new();
    for record in store.group(PrototypeGroup::Entity) {
        // 太阳能板/蓄电器可达性过滤：当前项目科技未解锁的不枚举。
        let accessible = options.accessibility.as_ref().is_none_or(|acc| {
            acc.is_accessible(&metatorio_core::Accessible::Entity(record.name.clone()))
        });
        if !accessible {
            continue;
        }
        // 表面条件过滤（如某些星球不能建太阳能板）。
        if !buildable_on_surface(store, record, environment) {
            continue;
        }
        if let Some(panel) = record.component::<SolarPanelComponent>() {
            panels.push((record.name.clone(), panel.production.amount));
        }
        if let Some(accumulator) = record.component::<AccumulatorComponent>() {
            let capacity = accumulator
                .energy_source
                .buffer_capacity
                .map(|energy| energy.amount)
                .unwrap_or(0.0);
            if capacity > 0.0 {
                accumulators.push((record.name.clone(), capacity));
            }
        }
    }
    // 每种设备最多取 alternative_count 个（按功率/容量降序）。
    let pick_top = |list: &mut Vec<(String, f64)>, count: usize| {
        list.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        list.iter()
            .take(count.max(1))
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>()
    };
    let accumulator_names = pick_top(&mut accumulators, options.alternative_count.max(1));
    // Apply the requested top N to panels that can actually generate here.
    // E.g. without an accumulator a stronger day-only panel must not crowd
    // out a constant-output one. Use the same cycle and property as expansion.
    let mut needs_storage = std::collections::HashSet::new();
    let storage = IdWithQuality::new(
        accumulator_names.first().cloned().unwrap_or_default(),
        major_quality.clone(),
    );
    panels.retain(|(name, _)| {
        let Some(balance) = (0..quality_range)
            .filter_map(|q| {
                metatorio_core::solar_balance(
                    ctx,
                    &metatorio_core::SolarMechanic {
                        solar_panel: IdWithQuality::new(name.clone(), quality_name(ctx, q)),
                        accumulator: storage.clone(),
                    },
                )
            })
            .find(|b| b.average_power > 0.)
        else {
            return false;
        };
        if balance.surplus_per_cycle > 0. {
            needs_storage.insert(name.clone());
        }
        true
    });
    let panel_names = pick_top(&mut panels, options.alternative_count);
    let mut search = MachineSearch::default();
    let mut note = |label: &str, list: &[(String, f64)], selected: usize| {
        if let Some((first, _)) = list.get(selected) {
            search.record(
                label,
                Some(OmittedMachine {
                    first,
                    selected,
                    available: list.len(),
                }),
            );
        }
    };
    note("太阳能板", &panels, panel_names.len());
    for panel in &panel_names {
        let storage = if needs_storage.contains(panel) {
            note("蓄电器", &accumulators, accumulator_names.len());
            accumulator_names.clone()
        } else {
            vec![String::new()]
        };
        for accumulator in &storage {
            for quality in 0..quality_range {
                out.push(Mechanic::Solar(metatorio_core::SolarMechanic {
                    solar_panel: IdWithQuality::new(panel.clone(), quality_name(ctx, quality)),
                    accumulator: IdWithQuality::new(accumulator.clone(), major_quality.clone()),
                }));
            }
        }
    }
    search
}

/// 判定一个候选机制在当前项目可达性下是否可用。
/// 只有配方机制按其解锁科技过滤；其它机制（采矿/发电/太阳能等）的
/// 机器可达性已在 `enumerate_*` 里按机器实体过滤。
pub fn mechanic_accessible(
    store: &PrototypeStore,
    accessible: &Accessibility,
    mechanic: &Mechanic,
) -> bool {
    let Mechanic::Recipe(mechanic) = mechanic else {
        return true;
    };
    recipe_unlocked(store, accessible, &mechanic.recipe.id)
}

/// 旧版先展开后过滤的对照实现。实际规划在展开前按配方检查一次。
#[cfg(all(test, feature = "highs"))]
pub(crate) fn filter_accessible_candidates(
    store: &PrototypeStore,
    accessible: &Accessibility,
    mut candidates: Vec<Mechanic>,
) -> (Vec<Mechanic>, usize) {
    let original_len = candidates.len();
    let mut recipes = std::collections::HashMap::<String, bool>::new();
    candidates.retain(|candidate| {
        let Mechanic::Recipe(recipe) = candidate else {
            return mechanic_accessible(store, accessible, candidate);
        };
        if let Some(answer) = recipes.get(&recipe.recipe.id) {
            return *answer;
        }
        let answer = mechanic_accessible(store, accessible, candidate);
        recipes.insert(recipe.recipe.id.clone(), answer);
        answer
    });
    let dropped = original_len - candidates.len();
    (candidates, dropped)
}

/// 配方是否已解锁：`enabled`、任一 `unlock-recipe` 科技可达，**或** 某个
/// 以它为 `fixed_recipe` 的建筑可达（解锁建筑即解锁其固定配方，py 的
/// bioport→guano 等 hidden+enabled=false 配方属此类）。
pub fn recipe_unlocked(store: &PrototypeStore, accessible: &Accessibility, name: &str) -> bool {
    let Some(record) = store.get(PrototypeGroup::Recipe, name) else {
        // Missing mod prototypes are tolerated. A retired recipe is a known
        // prohibition, even if a milestone, fixed machine or technology names it.
        return !store.recipe_retired(name);
    };
    let Some(recipe) = record.component::<RecipeComponent>() else {
        return true;
    };
    // 里程碑（unlocked = false）可以把任何对象**强制**标成不可达，优先级高于
    // 依赖传播：这时连 `enabled` 配方也不能豁免。
    //
    // 少了这一句，`enabled` 配方会在此直接短路返回 true，用户"禁用某配方"的
    // 里程碑形同虚设——实测：把基础传送带配方标记成不可达后，自动规划仍然
    // 把它造了出来（enabled 的配方在可达性图里是根，但 forced_inaccessible
    // 会把它剪掉，这里必须查图而不是只看 enabled）。
    if !accessible.is_accessible(&Accessible::Recipe(name.to_string())) {
        return false;
    }
    if recipe.enabled {
        return true;
    }
    // 固定配方建筑：解锁该建筑视为解锁此配方。
    if store.group(PrototypeGroup::Entity).any(|entity| {
        entity
            .component::<AssemblingMachineComponent>()
            .is_some_and(|machine| machine.fixed_recipe == name)
            && accessible.is_accessible(&Accessible::Entity(entity.name.clone()))
    }) {
        return true;
    }
    store.group(PrototypeGroup::Technology).any(|tech_record| {
        let Some(tech) = tech_record.component::<TechnologyComponent>() else {
            return false;
        };
        if !accessible.is_accessible(&Accessible::Tech(tech_record.name.clone())) {
            return false;
        }
        tech.effects
            .iter()
            .any(|effect| matches!(effect, Modifier::UnlockRecipe(unlock) if unlock.recipe == name))
    })
}

#[cfg(all(test, feature = "highs"))]
mod tests {
    use super::*;

    #[test]
    fn physical_reference_is_nested_thread_local_and_panic_safe() {
        let configured = std::env::var_os("METATORIO_FULL_ENUM_AUTOPLAN").is_some();
        assert_eq!(full_enumeration_requested(), configured);
        with_full_enumeration(|| {
            assert!(full_enumeration_requested());
            assert!(
                std::panic::catch_unwind(|| with_full_enumeration(|| panic!("abort reference")))
                    .is_err()
            );
            assert!(full_enumeration_requested());
            with_default_planner(|| {
                assert!(!full_enumeration_requested());
                with_full_enumeration(|| assert!(full_enumeration_requested()));
                assert!(!full_enumeration_requested());
                let peer = std::thread::spawn(full_enumeration_requested);
                assert_eq!(peer.join().unwrap(), configured);
            });
            assert!(full_enumeration_requested());
            assert!(
                std::panic::catch_unwind(|| with_default_planner(|| panic!("abort default")))
                    .is_err()
            );
            assert!(full_enumeration_requested());
            let peer = std::thread::spawn(full_enumeration_requested);
            assert_eq!(peer.join().unwrap(), configured);
        });
        assert_eq!(full_enumeration_requested(), configured);
    }
    use crate::document::AutoBeaconPlan;
    use crate::id::MechanicId;
    use crate::prototype::effective_recipe_categories;
    use metatorio_core::BeaconConfig;

    /// 用给定 dump 在当前表面枚举全部候选。
    fn enumerate_on(planet: Option<&str>, dump: &serde_json::Value) -> Vec<Mechanic> {
        enumerate_on_with_beacons(planet, dump, Vec::new())
    }

    fn enumerate_on_with_beacons(
        planet: Option<&str>,
        dump: &serde_json::Value,
        enumerate_beacons: Vec<AutoBeaconPlan>,
    ) -> Vec<Mechanic> {
        let store = PrototypeStore::load(dump).expect("dump 加载失败");
        let game = metatorio_core::GameState::default();
        let ctx = metatorio_core::Context::new(&store, &game);
        let options = EnumerateOptions {
            heat_temperatures: Vec::new(),
            ignore_surface_conditions: false,
            alternative_count: 3,
            machine_preferences: Vec::new(),
            enumerate_modules: Vec::new(),
            enumerate_beacons,
            quality_limit: 0,
            major_quality: 0,
            planet: planet.map(str::to_string),
            surface: None,
            accessibility: None,
        };
        enumerate_all(&store, &ctx, &options)
    }

    fn recipe_machines(candidates: &[Mechanic], recipe: &str) -> Vec<String> {
        candidates
            .iter()
            .filter_map(|mechanic| match mechanic {
                Mechanic::Recipe(mechanic) if mechanic.recipe.id == recipe => {
                    Some(mechanic.machine.id.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// 机器表面条件不满足当前星球时不枚举（原来只在挑完候选后过滤，
    /// 且「无可建造机器」的退化分支会把它重新放回来）。
    #[test]
    fn machines_not_buildable_on_planet_are_not_enumerated() {
        let dump = serde_json::json!({
            "item": {},
            "recipe": {
                "gear": {
                    "type": "recipe", "name": "gear", "energy_required": 1.0,
                    "ingredients": [], "results": [], "categories": ["crafting"], "enabled": true
                }
            },
            "assembling-machine": {
                "everywhere-machine": {
                    "type": "assembling-machine", "name": "everywhere-machine",
                    "crafting_categories": ["crafting"], "crafting_speed": 1.0,
                    "energy_usage": "90kW", "energy_source": { "type": "electric" },
                    "module_slots": 0
                },
                "hot-machine": {
                    "type": "assembling-machine", "name": "hot-machine",
                    "crafting_categories": ["crafting"], "crafting_speed": 100.0,
                    "energy_usage": "90kW", "energy_source": { "type": "electric" },
                    "module_slots": 0,
                    "surface_conditions": [{ "property": "pressure", "min": 100 }]
                }
            },
            "planet": {
                "nauvis": {
                    "type": "planet", "name": "nauvis",
                    "surface_properties": { "pressure": 1 }
                },
                "vulcanus": {
                    "type": "planet", "name": "vulcanus",
                    "surface_properties": { "pressure": 1000 }
                }
            }
        });

        let on_nauvis = recipe_machines(&enumerate_on(Some("nauvis"), &dump), "gear");
        assert!(
            on_nauvis.contains(&"everywhere-machine".to_string()),
            "无表面条件的机器应枚举：{on_nauvis:?}"
        );
        assert!(
            !on_nauvis.contains(&"hot-machine".to_string()),
            "表面条件不满足的机器不应枚举：{on_nauvis:?}"
        );

        let on_vulcanus = recipe_machines(&enumerate_on(Some("vulcanus"), &dump), "gear");
        assert!(
            on_vulcanus.contains(&"hot-machine".to_string()),
            "满足表面条件的星球应枚举该机器：{on_vulcanus:?}"
        );
    }

    /// 唯一机器在当前表面建不出来时，配方不应退化成不可建造的候选。
    #[test]
    fn recipe_without_buildable_machine_yields_no_candidate() {
        let dump = serde_json::json!({
            "item": {},
            "recipe": {
                "gear": {
                    "type": "recipe", "name": "gear", "energy_required": 1.0,
                    "ingredients": [], "results": [], "categories": ["crafting"], "enabled": true
                }
            },
            "assembling-machine": {
                "hot-machine": {
                    "type": "assembling-machine", "name": "hot-machine",
                    "crafting_categories": ["crafting"], "crafting_speed": 1.0,
                    "energy_usage": "90kW", "energy_source": { "type": "electric" },
                    "module_slots": 0,
                    "surface_conditions": [{ "property": "pressure", "min": 100 }]
                }
            },
            "planet": {
                "nauvis": {
                    "type": "planet", "name": "nauvis",
                    "surface_properties": { "pressure": 1 }
                }
            }
        });

        let on_nauvis = recipe_machines(&enumerate_on(Some("nauvis"), &dump), "gear");
        assert!(
            on_nauvis.is_empty(),
            "没有可建造机器时不应产生候选：{on_nauvis:?}"
        );
        // 未指定星球 → 不做表面条件过滤（既有语义）。
        let no_planet = recipe_machines(&enumerate_on(None, &dump), "gear");
        assert_eq!(no_planet, vec!["hot-machine".to_string()]);
    }

    /// 不吃插件塔效果的机器（EffectReceiver.uses_beacon_effects = false）
    /// 不枚举插件塔变体。
    #[test]
    fn beacons_are_not_enumerated_for_machines_that_ignore_them() {
        let dump = serde_json::json!({
            "item": {},
            "recipe": {
                "gear": {
                    "type": "recipe", "name": "gear", "energy_required": 1.0,
                    "ingredients": [], "results": [], "categories": ["crafting"], "enabled": true
                }
            },
            "assembling-machine": {
                "furnace-like": {
                    "type": "assembling-machine", "name": "furnace-like",
                    "crafting_categories": ["crafting"], "crafting_speed": 1.0,
                    "energy_usage": "90kW", "energy_source": { "type": "electric" },
                    "module_slots": 0,
                    "effect_receiver": { "uses_beacon_effects": false, "uses_module_effects": true }
                },
                "assembler": {
                    "type": "assembling-machine", "name": "assembler",
                    "crafting_categories": ["crafting"], "crafting_speed": 1.0,
                    "energy_usage": "90kW", "energy_source": { "type": "electric" },
                    "module_slots": 0
                }
            },
            "beacon": {
                "beacon": {
                    "name": "beacon", "distribution_effectivity": 1.0, "module_slots": 2,
                    "energy_usage": "480kW", "energy_source": { "type": "electric" }
                }
            }
        });
        let plan = AutoBeaconPlan {
            strategy: Default::default(),
            module_config: ModuleConfig {
                modules: Vec::new(),
                beacons: vec![BeaconConfig {
                    beacon: IdWithQuality::new("beacon", "normal"),
                    count: 1,
                    share: 1.0,
                    modules: Vec::new(),
                }],
            },
        };
        let candidates = enumerate_on_with_beacons(Some("nauvis"), &dump, vec![plan]);

        let with_beacon_variants = |machine: &str| {
            candidates
                .iter()
                .filter(|candidate| {
                    matches!(
                        candidate,
                        Mechanic::Recipe(mechanic)
                            if mechanic.machine.id == machine && !mechanic.module_config.beacons.is_empty()
                    )
                })
                .count()
        };
        assert_eq!(
            with_beacon_variants("furnace-like"),
            0,
            "不吃插件塔的机器不应有插件塔变体"
        );
        assert_eq!(
            with_beacon_variants("assembler"),
            1,
            "吃插件塔的机器应有一个插件塔变体"
        );
    }

    /// 真实 dump 回归（仓库内 `assets/data-raw-dump.json`，缺失时跳过）：
    /// - 表面条件过滤必须拦住「当前星球建不出来」的机器（crusher 只能建在
    ///   gravity = 0 的太空平台），同时不能误杀能在该星球建造的机器
    ///   （石炉/钢炉要求 pressure ≥ 10，Nauvis 走 surface-property 默认值 1000）；
    /// - 不吃插件塔效果的机器（石炉/钢炉的 EffectReceiver.uses_beacon_effects
    ///   = false）不枚举插件塔变体，而吃插件塔的机器（电炉）要枚举。
    #[test]
    fn real_dump_surface_and_beacon_filters() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/data-raw-dump.json"
        );
        if !std::path::Path::new(path).exists() {
            eprintln!("[skip] 无真实 dump（{path}），跳过");
            return;
        }
        let raw = std::fs::read(path).expect("读 dump");
        let dump: serde_json::Value = serde_json::from_slice(&raw).expect("解析 dump");
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");
        let game = metatorio_core::GameState::default();
        let ctx = metatorio_core::Context::new(&store, &game);

        let options =
            |planet: Option<&str>, surface: Option<&str>, beacons: Vec<AutoBeaconPlan>| {
                EnumerateOptions {
                    heat_temperatures: Vec::new(),
                    ignore_surface_conditions: false,
                    alternative_count: 3,
                    machine_preferences: Vec::new(),
                    enumerate_modules: Vec::new(),
                    enumerate_beacons: beacons,
                    quality_limit: 0,
                    major_quality: 0,
                    planet: planet.map(str::to_string),
                    surface: surface.map(str::to_string),
                    accessibility: None,
                }
            };
        let has_machine = |candidates: &[Mechanic], machine: &str| {
            candidates.iter().any(|candidate| {
                matches!(candidate, Mechanic::Recipe(mechanic) if mechanic.machine.id == machine)
            })
        };

        // Nauvis：crusher（gravity 0..0）不可建；石炉/钢炉可建。
        let nauvis = enumerate_all(&store, &ctx, &options(Some("nauvis"), None, Vec::new()));
        assert!(
            !has_machine(&nauvis, "crusher"),
            "Nauvis 不应枚举只能建在太空平台的 crusher"
        );
        assert!(
            has_machine(&nauvis, "stone-furnace") || has_machine(&nauvis, "steel-furnace"),
            "Nauvis 应保留可建造的熔炉"
        );

        // 太空平台（gravity/pressure = 0）：crusher 可建；石炉（pressure ≥ 10）不可建。
        let space = enumerate_all(
            &store,
            &ctx,
            &options(None, Some("space-platform"), Vec::new()),
        );
        assert!(has_machine(&space, "crusher"), "太空平台应枚举 crusher");
        assert!(
            !has_machine(&space, "stone-furnace") && !has_machine(&space, "steel-furnace"),
            "太空平台（pressure 0）不应枚举要求 pressure ≥ 10 的熔炉"
        );

        // 插件塔：石炉/钢炉不吃插件塔效果 → 无塔变体；电炉吃 → 有塔变体。
        let plan = AutoBeaconPlan {
            strategy: Default::default(),
            module_config: ModuleConfig {
                modules: Vec::new(),
                beacons: vec![BeaconConfig {
                    beacon: IdWithQuality::new("beacon", "normal"),
                    count: 1,
                    share: 1.0,
                    modules: vec![(IdWithQuality::new("speed-module-3", "normal"), 1)],
                }],
            },
        };
        let with_beacons = enumerate_all(&store, &ctx, &options(Some("nauvis"), None, vec![plan]));
        let beacon_variants = |machine: &str| {
            with_beacons
                .iter()
                .filter(|candidate| {
                    matches!(
                        candidate,
                        Mechanic::Recipe(mechanic)
                            if mechanic.machine.id == machine && !mechanic.module_config.beacons.is_empty()
                    )
                })
                .count()
        };
        for machine in ["stone-furnace", "steel-furnace"] {
            assert_eq!(
                beacon_variants(machine),
                0,
                "{machine} 不吃插件塔效果，不应有插件塔变体"
            );
        }
        assert!(
            beacon_variants("electric-furnace") > 0,
            "电炉吃插件塔效果，应有插件塔变体"
        );
    }

    /// 回写前的「结果没变」判定：忽略顺序，任何内容差异都算变。
    #[test]
    fn same_mechanics_ignores_order_and_detects_differences() {
        let recipe = |machine: &str| {
            Mechanic::Recipe(metatorio_core::RecipeMechanic {
                recipe: IdWithQuality::new("gear", "normal"),
                machine: IdWithQuality::new(machine, "normal"),
                module_config: ModuleConfig::default(),
                fuel: None,
            })
        };
        let assembler = recipe("assembler");
        let furnace = recipe("furnace");
        assert!(same_mechanics(
            &[assembler.clone(), furnace.clone()],
            &[furnace.clone(), assembler.clone()]
        ));
        assert!(!same_mechanics(
            &[assembler.clone(), furnace],
            &[assembler.clone()]
        ));
        assert!(!same_mechanics(&[assembler], &[recipe("furnace")]));
    }

    #[test]
    fn effective_recipe_categories_defaults_to_crafting() {
        let recipe = RecipeComponent {
            categories: None,
            ..Default::default()
        };
        assert_eq!(effective_recipe_categories(&recipe), vec!["crafting"]);
        let recipe = RecipeComponent {
            categories: Some(vec!["smelting".to_string()]),
            ..Default::default()
        };
        assert_eq!(effective_recipe_categories(&recipe), vec!["smelting"]);
    }

    #[test]
    fn used_candidates_uses_the_vertex_support() {
        // 回写集合 = LP 解的**支撑集**（amount ≠ 0），不再按用量阈值筛。
        //
        // 阈值那一版会把「用量远小于主目标」的必需上游机制误判成噪声丢掉：实测目标
        // 1W 电力时整条核燃料链的用量在 1e-14 量级、低于绝对下限 1e-9，回写出去的
        // 文档因此缺了反应堆的燃料生产者，随即「无解」。HiGHS 给的是精确顶点解，
        // 没用到的变量精确为 0，支撑集本身就是干净的——不需要再筛。
        //
        // 索引 0 是零成本转换流的辅助变量（MechanicId(u64::MAX)），仍然剔除。
        let candidates = vec!["aux", "kept", "tiny", "tail", "zero"];
        let prim = vec![
            (ExpandedVarId::Conversion(0), 5.0),
            (ExpandedVarId::Mechanic(MechanicId(1)), 2.0),
            (ExpandedVarId::Mechanic(MechanicId(2)), 1e-12),
            (ExpandedVarId::Mechanic(MechanicId(3)), 1e-8),
            (ExpandedVarId::Mechanic(MechanicId(4)), 0.0),
        ];
        let filtered = used_candidates(&candidates, prim);
        assert_eq!(filtered.used, vec!["kept", "tiny", "tail"]);
        assert_eq!(filtered.considered, 4);
    }

    #[test]
    fn recipe_unlocked_follows_enabled_and_unlock_tech() {
        let dump = serde_json::json!({
            "recipe": {
                "enabled-recipe": { "type": "recipe", "name": "enabled-recipe", "enabled": true },
                "locked-recipe": {
                    "type": "recipe", "name": "locked-recipe", "enabled": false,
                    "ingredients": [], "results": [], "energy_required": 1.0
                }
            },
            "technology": {
                "unlocker": {
                    "type": "technology", "name": "unlocker",
                    "prerequisites": [], "enabled": true,
                    "effects": [{ "type": "unlock-recipe", "recipe": "locked-recipe" }],
                    "unit": { "count": 1, "time": 1, "ingredients": [] }
                }
            }
        });
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");
        let accessibility = metatorio_core::compute_accessibility(
            &store,
            &metatorio_core::AccessibilityOptions {
                all_accessible: true,
                ..Default::default()
            },
        );
        assert!(recipe_unlocked(&store, &accessibility, "enabled-recipe"));
        assert!(recipe_unlocked(&store, &accessibility, "locked-recipe"));
    }

    /// 里程碑显式标记不可达（unlocked = false）的配方，即使 `enabled` 也必须不可用。
    #[test]
    fn recipe_unlocked_respects_forced_inaccessible_milestone() {
        let dump = serde_json::json!({
            "recipe": {
                "belt": {
                    "type": "recipe", "name": "belt", "enabled": true,
                    "ingredients": [], "results": []
                }
            }
        });
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");
        let accessibility = metatorio_core::compute_accessibility(
            &store,
            &metatorio_core::AccessibilityOptions {
                forced_inaccessible: std::iter::once(metatorio_core::Accessible::Recipe(
                    "belt".to_string(),
                ))
                .collect(),
                ..Default::default()
            },
        );
        assert!(
            !recipe_unlocked(&store, &accessibility, "belt"),
            "里程碑标记不可达的 enabled 配方必须不可用"
        );
    }

    #[test]
    fn cached_candidate_filter_preserves_variants_order_and_changed_milestones() {
        let store = PrototypeStore::load(&serde_json::json!({
            "recipe": {
                "enabled": {"type":"recipe","name":"enabled","enabled":true,"category":"basic","allow_speed":true},
                "blocked": {"type":"recipe","name":"blocked","enabled":true,"category":"wide","allow_speed":true},
                "locked": {"type":"recipe","name":"locked","enabled":false,"category":"basic","allow_speed":true}
            },
            "assembling-machine": {
                "standard": {"crafting_categories":["basic"],"module_slots":2,"allowed_effects":["speed"]},
                "many-slots": {"crafting_categories":["wide"],"module_slots":30,"allowed_effects":["speed"]}
            },
            "module": {
                "speed": {"category":"boost","effect":{"speed":0.1}},
                "faster": {"category":"boost","effect":{"speed":0.2}}
            },
            "technology": {
                "unlocker": {"type":"technology","name":"unlocker","enabled":true,
                    "effects":[{"type":"unlock-recipe","recipe":"locked"}],
                    "unit":{"count":1,"time":1,"ingredients":[]}}
            }
        }))
        .unwrap();
        let mut candidates = Vec::new();
        for (index, name) in ["enabled", "blocked", "locked", "enabled", "blocked"]
            .into_iter()
            .enumerate()
        {
            candidates.push(Mechanic::Recipe(metatorio_core::RecipeMechanic {
                recipe: IdWithQuality::new(name, if index < 3 { "normal" } else { "legendary" }),
                machine: IdWithQuality::new(format!("machine-{index}"), "normal"),
                module_config: ModuleConfig {
                    modules: vec![IdWithQuality::new("module", "legendary"); index],
                    beacons: vec![],
                },
                fuel: None,
            }));
        }
        candidates.insert(
            1,
            Mechanic::Solar(metatorio_core::SolarMechanic {
                solar_panel: IdWithQuality::new("panel", "normal"),
                accumulator: IdWithQuality::new("accumulator", "normal"),
            }),
        );
        for options in [
            metatorio_core::AccessibilityOptions {
                forced_inaccessible: [Accessible::Recipe("blocked".into())].into_iter().collect(),
                ..Default::default()
            },
            metatorio_core::AccessibilityOptions {
                all_accessible: true,
                ..Default::default()
            },
        ] {
            let accessibility = metatorio_core::compute_accessibility(&store, &options);
            let expected: Vec<_> = candidates
                .iter()
                .filter(|m| mechanic_accessible(&store, &accessibility, m))
                .cloned()
                .collect();
            let (actual, dropped) =
                filter_accessible_candidates(&store, &accessibility, candidates.clone());
            assert_eq!(actual, expected);
            assert_eq!(dropped, candidates.len() - expected.len());

            // Compare actual variants, in order, with the previous eager algorithm.
            // A locked high-slot machine must not taint an otherwise exact search.
            let game = metatorio_core::GameState::default();
            let ctx = Context::new(&store, &game);
            let planning = EnumerateOptions {
                heat_temperatures: Vec::new(),
                ignore_surface_conditions: false,
                alternative_count: 3,
                machine_preferences: Vec::new(),
                enumerate_modules: ["speed", "faster"]
                    .map(|id| IdWithQuality::new(id, "normal"))
                    .to_vec(),
                enumerate_beacons: Vec::new(),
                quality_limit: 0,
                major_quality: 0,
                planet: None,
                surface: None,
                accessibility: None,
            };
            let raw = enumerate_all(&store, &ctx, &planning);
            assert_eq!(recipe_machines(&raw, "enabled").len(), 6);
            // Choosing 0 to 30 modules of two kinds gives C(32, 2).
            assert_eq!(recipe_machines(&raw, "blocked").len(), 496);
            let (reference, _) = filter_accessible_candidates(&store, &accessibility, raw);
            let actual =
                enumerate_with_coverage(&store, &ctx, &planning, Some(&accessibility), false);
            assert_eq!(actual.mechanics, reference);
        }
    }

    /// 发电机必须在**原型声明过的可行温度**上枚举，而不是被钉死在
    /// `maximum_temperature` 一个点上。
    ///
    /// 实测故障：SE 汽轮机 `maximum_temperature = 900`，而唯一的热交换机只产
    /// 415°C 蒸汽。旧实现因此只生成一个「要求 900°C、但没有任何产出点」的候选，
    /// 写回后整条链在温度边界断裂，目标报「无可行解（目标不可达）」。
    /// 现在 415°C 也在候选里，求解器可以退到那个工作点而不是整条链死掉。
    #[test]
    fn generators_are_enumerated_across_feasible_temperatures() {
        let dump = serde_json::json!({
            "fluid": {
                "steam": {
                    "type": "fluid", "name": "steam",
                    "default_temperature": 15, "max_temperature": 5000
                }
            },
            "boiler": {
                "low-exchanger": {
                    "type": "boiler", "name": "low-exchanger",
                    "target_temperature": 165,
                    "fluid_box": { "filter": "water" },
                    "output_fluid_box": { "filter": "steam" }
                },
                "high-exchanger": {
                    "type": "boiler", "name": "high-exchanger",
                    "target_temperature": 415,
                    "fluid_box": { "filter": "water" },
                    "output_fluid_box": { "filter": "steam" }
                }
            },
            "generator": {
                "steam-turbine": {
                    "type": "generator", "name": "steam-turbine",
                    "maximum_temperature": 900,
                    "fluid_usage_per_tick": 0.1,
                    "effectivity": 1,
                    "burns_fluid": false,
                    "fluid_box": { "filter": "steam" }
                }
            }
        });
        let candidates = enumerate_on(None, &dump);
        let temperatures: Vec<i32> = candidates
            .iter()
            .filter_map(|mechanic| match mechanic {
                Mechanic::Generator(generator) => generator.temperature,
                _ => None,
            })
            .collect();
        assert!(
            temperatures.contains(&415),
            "发电机必须在锅炉真正产出的 415°C 上有候选：{temperatures:?}"
        );
        assert!(
            temperatures.len() > 1,
            "发电机不能被钉死在单个温度上：{temperatures:?}"
        );
        // 枚举层不设温度上限：发电机自己能浪费多余品位，而「高温流体是副产物、
        // 浪费一部分反而更划算」是求解器该做的判断，不能在枚举阶段砍掉。
        assert!(
            temperatures.contains(&5000),
            "高于 maximum_temperature 的档必须保留（该不该浪费品位是求解器的取舍）：{temperatures:?}"
        );
        assert!(
            !temperatures.contains(&15),
            "≤ 流体默认温度的档不产电，应当滤掉：{temperatures:?}"
        );
    }

    #[test]
    fn generator_candidates_respect_new_and_migrated_input_limits() {
        for legacy in [false, true] {
            let mut dump = serde_json::json!({
                "fluid": {"steam": {"default_temperature": 15, "max_temperature": 1000}},
                "generator": {"turbine": {
                    "fluid_box": {"filter": "steam"}, "maximum_temperature": 165,
                    "minimum_input_temperature": 100, "maximum_input_temperature": 500
                }}
            });
            if legacy {
                let entry = dump["generator"]["turbine"].as_object_mut().unwrap();
                let minimum = entry.remove("minimum_input_temperature").unwrap();
                let maximum = entry.remove("maximum_input_temperature").unwrap();
                entry["fluid_box"]["minimum_temperature"] = minimum;
                entry["fluid_box"]["maximum_temperature"] = maximum;
            }
            let temperatures: Vec<_> = enumerate_on(None, &dump)
                .into_iter()
                .filter_map(|mechanic| match mechanic {
                    Mechanic::Generator(g) => g.temperature,
                    _ => None,
                })
                .collect();
            assert!(temperatures.contains(&100));
            assert!(temperatures.contains(&500), "效率封顶不等于输入限温");
            assert!(
                temperatures
                    .iter()
                    .all(|temperature| (100..=500).contains(temperature)),
                "{temperatures:?}"
            );
        }
    }

    /// heat-fluid-inside 锅炉按流体温度表的**相邻档**枚举 (T_i → T_{i+1})：
    /// 收集到 [15, 100, 200] 就枚举出 15→100、100→200 两组输入/输出温度。
    #[test]
    fn heat_fluid_inside_boilers_enumerate_adjacent_temperatures() {
        let dump = serde_json::json!({
            "fluid": {
                "water": {
                    "type": "fluid", "name": "water",
                    "default_temperature": 15, "max_temperature": 200
                }
            },
            "boiler": {
                "preheater": {
                    "type": "boiler", "name": "preheater",
                    "mode": "output-to-separate-pipe",
                    "target_temperature": 100,
                    "fluid_box": { "filter": "water" },
                    "output_fluid_box": { "filter": "water" }
                },
                "fluid-heater": {
                    "type": "boiler", "name": "fluid-heater",
                    "mode": "heat-fluid-inside",
                    "energy_consumption": "6MW",
                    "energy_source": { "type": "electric" },
                    "fluid_box": { "production_type": "input-output" }
                }
            }
        });
        let candidates = enumerate_on(None, &dump);
        let pairs: Vec<(Option<i32>, Option<i32>)> = candidates
            .iter()
            .filter_map(|mechanic| match mechanic {
                Mechanic::Boiler(boiler) => Some((boiler.temperature, boiler.output_temperature)),
                _ => None,
            })
            .collect();
        assert!(
            pairs.contains(&(Some(15), Some(100))),
            "应枚举 15→100：{pairs:?}"
        );
        assert!(
            pairs.contains(&(Some(100), Some(200))),
            "应枚举 100→200：{pairs:?}"
        );
        // output-to-separate-pipe 的锅炉仍然只出一个候选，输出温度交给原型。
        assert!(
            pairs.contains(&(None, None)),
            "OTSP 锅炉应保持单候选（输出温度由原型决定）：{pairs:?}"
        );
    }

    /// 燃料型发电机（burns_fluid = true）出力来自 fuel_value、**与温度无关**：
    /// 只出一个候选，由 expand_generator 展开成覆盖整个可行温度区间的变量，
    /// 具体温度交给辅助转换去挑——既少枚举，也不会逼求解器加热燃料。
    #[test]
    fn fuel_burning_generators_use_one_full_interval_candidate() {
        let dump = serde_json::json!({
            "fluid": {
                "fuel-oil": {
                    "type": "fluid", "name": "fuel-oil",
                    "default_temperature": 25, "max_temperature": 500,
                    "fuel_value": "1MJ"
                }
            },
            "generator": {
                "fuel-turbine": {
                    "type": "generator", "name": "fuel-turbine",
                    "burns_fluid": true,
                    "fluid_usage_per_tick": 0.1,
                    "effectivity": 1,
                    "fluid_box": { "filter": "fuel-oil" }
                }
            }
        });
        let candidates = enumerate_on(None, &dump);
        let temperatures: Vec<Option<i32>> = candidates
            .iter()
            .filter_map(|mechanic| match mechanic {
                Mechanic::Generator(generator) => Some(generator.temperature),
                _ => None,
            })
            .collect();
        assert_eq!(
            temperatures,
            vec![None],
            "燃料型发电机应只出一个覆盖完整温度区间的候选（temperature = None）：{temperatures:?}"
        );
    }
}
