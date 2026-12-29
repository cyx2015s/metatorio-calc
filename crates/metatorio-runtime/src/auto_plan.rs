//! 自动规划：按规划偏好生成候选，完整模型与延迟定价共用同一组生产族。
//!
//! 为每种机制枚举候选实例（配方 × 机器 × 插件组合 × 信塔配置 × 品质），
//! 在这些候选内优化。按实际槽位枚举全部允许的插件多重集，包括部分填充。

use crate::solve::ExpandedVarId;
use metatorio_core::{
    Accessibility, Accessible, Context, IdWithQuality, LocalActivity, ModuleConfig, NORMAL_QUALITY,
    Temperature,
};
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};
use metatorio_data::types::EnergySource;
use metatorio_data::{
    BoilerComponent, BurnerGeneratorComponent, CraftingMachineComponent, EntityComponent,
    FluidComponent, GeneratorComponent, ItemComponent, MiningDrillComponent, ModuleComponent,
    ReactorComponent, RecipeComponent, ResourceEntityComponent, RocketSiloComponent, TileComponent,
};

/// Keep the nonzero physical support in column order, including arbitrarily
/// small upstream loads. Conversions have separate structural witnesses.
/// The planner assigns zero-based dense IDs here, not document row IDs.
pub(crate) fn used_candidates<T: Clone>(
    candidates: &[T],
    prim: impl IntoIterator<Item = (ExpandedVarId, f64)>,
) -> Vec<T> {
    prim.into_iter()
        .filter(|(_, amount)| *amount != 0.)
        .filter_map(|(id, _)| id.mechanic())
        .map(|id| candidates[id.0 as usize].clone())
        .collect()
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

/// 当前工厂的候选生成参数。
pub struct EnumerateOptions {
    /// None includes all eligible machine types. This limit never drops a named preference.
    pub alternative_count: Option<usize>,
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
    /// Extra grades for standalone callers. A document supplies its own local balances.
    pub heat_temperatures: Vec<f64>,
    /// 项目可达性（机器候选按此过滤：不可达机器不枚举）。
    /// `None` = 不做机器可达性过滤（测试/无项目可达性时）。
    pub accessibility: Option<metatorio_core::Accessibility>,
}

#[derive(Clone, Copy)]
struct OmittedMachine<'a> {
    first: &'a str,
    selected: usize,
    available: usize,
}

impl EnumerateOptions {
    fn shortlist(&self, available: usize) -> usize {
        // Keep a repairable legacy zero at its historical one-machine minimum.
        self.alternative_count
            .map_or(available, |n| n.max(1).min(available))
    }
}

/// 只留少量不同机型的实例。一次机型筛选可能覆盖数千种配方和多个地点。
#[derive(Default, Debug, Clone)]
pub struct CandidateCoverage {
    /// Number of recipes with a suitable machine excluded by progression,
    /// counting each production location separately.
    pub skipped_locked_recipes: usize,
    examples: Vec<(String, String)>,
}

impl CandidateCoverage {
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
        self.skipped_locked_recipes += other.skipped_locked_recipes;
        for example in other.examples {
            if self.examples.len() < Self::MAX_EXAMPLES && !self.contains(&example.0) {
                self.examples.push(example);
            }
        }
    }

    /// No generated process is a valid outcome. Purchases may cover all
    /// demand. Keep the unlock explanation for both success and infeasibility.
    pub(crate) fn plan_notices(&self, has_candidates: bool) -> Vec<String> {
        let mut notes = self.notices();
        if !has_candidates && self.skipped_locked_recipes > 0 {
            notes.push(format!(
                "按生产地点计，有 {} 个配方未解锁。可检查科技进度、里程碑或开启“无视可达性”。",
                self.skipped_locked_recipes,
            ));
        }
        notes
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
            "机型候选已截断，可能遗漏可行或更优方案。例如 {examples}。可在规划偏好中清空或增大机型数量，或将需要的制造机、采矿机或泵加入机器偏好。"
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
    pub mechanics: Vec<LocalActivity>,
    pub coverage: CandidateCoverage,
}

/// Raw candidates, including locked recipes. Identical disposal channels
/// share one representative. Use [enumerate_with_coverage] to
/// inspect machine shortlists or select only unlocked recipes before materialization.
pub fn enumerate_all(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
) -> Vec<LocalActivity> {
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
    .expect("standalone enumeration has no fallible equipment providers")
}

pub(crate) fn enumerate_with_inputs(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    accessibility: Option<&Accessibility>,
    enumeration: &mut Enumeration,
    source: candidates::Source<'_>,
    location: Option<&metatorio_core::Location>,
) -> Result<CandidateSet, String> {
    let recipes_only = enumeration.recipes_only();
    let (environment, fixed, mut local, mut pool) =
        prepare_candidates(store, ctx, options, accessibility, enumeration, source)?;
    let mut set = CandidateSet::default();
    enumeration.exclude_recipes(local.disabled(), location);
    set.coverage.skipped_locked_recipes =
        families::visit_families(store, ctx, options, &environment, accessibility, |family| {
            if !recipes_only || matches!(family.operation, families::Operation::Recipe { .. }) {
                family.record_machines(&mut set.coverage);
                if let Enumeration::Index(index) = enumeration {
                    index.collect(ctx, family, location);
                } else if !enumeration.defer(ctx, &family, &mut local, location) {
                    let selections = family.selections(ctx, pool.as_deref_mut());
                    if !recipes_only {
                        local.observe(ctx, &family, |check| {
                            family.visit_selected(&selections, check)
                        });
                    }
                    family.visit_selected(&selections, |row| {
                        set.mechanics.push(row);
                        true
                    });
                }
            }
        })?;
    set.coverage.merge(environment.fixed_search);
    set.mechanics.extend(fixed);
    local.filter_generated(ctx, &mut set.mechanics);
    if !recipes_only {
        local.add_converters(ctx, &mut set.mechanics);
    }
    Ok(set)
}

type Prepared<'a> = (
    SurfaceEnvironment<'a>,
    Vec<LocalActivity>,
    fluids::LocalInputs<'a>,
    Option<&'a mut families::SelectionPool>,
);

/// Prepare the local fixed columns and each machine's admissible fuels once,
/// before either enumerating the full product or compiling delayed groups.
pub(crate) fn prepare_candidates<'a>(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    accessibility: Option<&Accessibility>,
    enumeration: &mut Enumeration,
    source: candidates::Source<'a>,
) -> Result<Prepared<'a>, String> {
    let candidates::Source {
        providers,
        mut inputs,
        selections,
    } = source;
    let mut environment = SurfaceEnvironment::new(store, options, providers);
    environment.exclusions = inputs.exclusions.clone();
    // A pinned user outlet may have no corresponding prototype temperature.
    // It must be visible before building the fixed columns or quoting recipes.
    inputs.observe_retained(ctx)?;
    let fuels = fluids::FuelSites::collect(store, options, accessibility, &environment);
    let mut fixed = Vec::new();
    let quote = enumeration.recipes_only();
    // A quote returns no fixed columns, but a thermal recipe needs the
    // same physical supply and working-fluid controls as a complete solve.
    // Avoid launch batches, disposal combinations and storage searches.
    if !quote || fuels.thermal() {
        let mut batches = (!quote).then(|| {
            launch::Batches::new(
                store,
                options,
                &environment,
                inputs.disabled(),
                enumeration.exhaustive_physical(),
            )
        });
        enumerate_simple(
            store,
            ctx,
            options,
            &environment,
            batches.as_mut(),
            &mut fixed,
        );
        environment.fixed_aliases = batches.map_or(0, |b| b.aliases);
        let energy_position = fixed.len();
        // Automatic discovery requires an actual unlock. Explicit equipment
        // preferences can also name grades that have no unlock in this dump.
        let grades = allowed_qualities(store, options, |a, q| {
            a.is_accessible(&Accessible::Quality(q.to_owned()))
        });
        enumerate_processes(store, options, &environment, &grades, &mut fixed)?;
        let disposals =
            enumerate_tiles(store, ctx, options, &mut environment, &grades, &mut fixed)?;
        inputs.observe_materials(ctx, &fixed)?;

        // Controllable boilers and turbines must see every local operating
        // point, including those absent from the vanilla temperature table.
        let mut energy = Vec::new();
        let solar = enumerate_energy(store, ctx, options, &environment, &inputs, &mut energy);
        fuels.bind(
            ctx,
            options,
            &mut environment,
            &mut energy,
            &mut inputs,
            enumeration,
        )?;
        if quote {
            fixed = Vec::new();
        } else {
            let coverage = solar.emit(ctx, options, &environment, &mut energy)?;
            environment.fixed_search.merge(coverage);
            // Keep deterministic native order without expanding storage or
            // the item×disposal-site product to look for fluid outputs.
            fixed.splice(energy_position..energy_position, energy);
            enumerate_disposals(
                ctx,
                options,
                &mut environment,
                inputs.disabled(),
                enumeration.exhaustive_physical(),
                disposals,
                &mut fixed,
            )?;
        }
    } else {
        fuels.compile(store, &inputs, &mut environment.fuels);
    }
    Ok((environment, fixed, inputs, selections))
}

/// Finite, scripted device modes. Bind before computing temperature
/// reachability, including in the recipe-only quoting probe.
fn enumerate_processes(
    store: &PrototypeStore,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
    grades: &[String],
    out: &mut Vec<LocalActivity>,
) -> Result<(), String> {
    for (key, mode) in metatorio_core::Processes::modes(store) {
        if mode.intake().is_some() || !mode.grades().all(|q| grades.iter().any(|grade| grade == q))
        {
            continue;
        }
        metatorio_tasks::check_cancelled()?;
        if store
            .entity(&mode.machine().id)
            .is_some_and(|r| entity_available(store, r, options, environment))
        {
            out.push(LocalActivity::process(metatorio_core::ProcessMechanic {
                process: key.clone(),
                machine: mode.machine().clone(),
            }));
        }
    }
    Ok(())
}

/// Materialize the physical intake families registered for reachable tiles.
/// The family owns the load and throughput score. Users and equipment plugins
/// still choose which distinct machine names and qualities are explored.
fn enumerate_tiles<'a>(
    store: &'a PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    environment: &mut SurfaceEnvironment,
    grades: &[String],
    out: &mut Vec<LocalActivity>,
) -> Result<metatorio_solver::AIndexSet<&'a str>, String> {
    // None 表示显式忽略地格闭包，保留所有具有对应能力的原型。
    let generated = environment.available_tiles.as_ref();
    if generated.is_some_and(|tiles| tiles.is_empty()) {
        return Ok(Default::default());
    }
    let processes = metatorio_core::Processes::active(store);
    let preferred = allowed_qualities(store, options, Accessibility::allows_preferred_quality);
    use crate::planet::TileDisposal;
    let mut disposals = metatorio_solver::AIndexSet::default();
    for record in store.group(PrototypeGroup::Tile) {
        metatorio_tasks::check_cancelled()?;
        if generated.is_some_and(|tiles| !tiles.contains(&record.name)) {
            continue;
        }
        let Some(tile) = record.component::<TileComponent>() else {
            continue;
        };
        // 放宽地形闭包不会让地面工厂获得平台边缘。
        let name = record.identity().name.as_str();
        match crate::planet::tile_disposal(name, tile) {
            Some(TileDisposal::PlatformEdge) if environment.is_space_platform => {
                disposals.shift_insert(0, name);
            }
            Some(TileDisposal::Intrinsic) => {
                disposals.insert(name);
            }
            _ => {}
        }
        for family in processes.alternatives(name) {
            let (machines, omitted) = pick_intake(
                ctx,
                record,
                options,
                environment,
                &family,
                grades,
                &preferred,
            )?;
            environment.fixed_search.record(&record.name, omitted);
            for machine in machines {
                let (key, _) = family
                    .get(&machine.id, &machine.quality)
                    .ok_or_else(|| format!("抽取设备 {} 没有对应工作点", machine.id))?;
                out.push(LocalActivity::process(metatorio_core::ProcessMechanic {
                    process: key.clone(),
                    machine,
                }));
            }
        }
    }
    Ok(disposals)
}

/// A provider may only declare some grades at a given tile. Resolve the
/// exact choices before shortlisting a machine name. In particular the
/// factory's usual grade is not proof that the device exists at that grade.
fn pick_intake<'a>(
    ctx: &Context<'a>,
    tile: PrototypeRecord<'_>,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
    family: &metatorio_core::process::Alternatives<'_>,
    automatic: &[String],
    preferred: &[String],
) -> Result<(Vec<IdWithQuality>, Option<OmittedMachine<'a>>), String> {
    let major = quality_at(ctx, options.major_quality);
    let rate = |id: &str, grade: &str| {
        let (key, mode) = family.get(id, grade)?;
        (!environment.exclusions.blocks_process(key)).then_some(mode.intake()?.rate)
    };
    let candidates = family
        .machines()
        .filter_map(|id| {
            let record = ctx.prototype.entity(id)?;
            if !entity_available(ctx.prototype, record, options, environment) {
                return None;
            }
            Some(candidates::Machine {
                record,
                // Prove at least one possible grade before calling variants.
                // Only the grades actually offered contribute to the score.
                score: preferred.iter().find_map(|grade| rate(id, grade))?,
                variants: Vec::new(),
            })
        })
        .collect();
    let major_allowed = preferred.iter().any(|g| g == major);
    select_machines(
        ctx,
        tile,
        options,
        environment,
        candidates,
        |id, grade| (grade != major || major_allowed) && rate(id, grade).is_some(),
        |machine, include_major| {
            let id = &machine.record.name;
            // An absent default does not disqualify a sparse family. A
            // disabled or locked default must not trigger this fallback.
            // Pinned names have already left the automatic shortlist.
            if !include_major && family.get(id, major).is_none() {
                for grade in automatic {
                    if rate(id, grade).is_some()
                        && !machine.variants.iter().any(|v| v.quality == *grade)
                    {
                        machine.variants.push(IdWithQuality::new(id, grade));
                    }
                }
            }
            let score = machine
                .variants
                .iter()
                .filter_map(|v| rate(id, &v.quality))
                .reduce(f64::max)
                .or_else(|| if include_major { rate(id, major) } else { None });
            let Some(score) = score else { return false };
            machine.score = score;
            true
        },
    )
}

fn enumerate_disposals<'a>(
    ctx: &Context,
    options: &EnumerateOptions,
    environment: &mut SurfaceEnvironment,
    disabled: impl Iterator<Item = &'a LocalActivity>,
    exhaustive: bool,
    disposals: metatorio_solver::AIndexSet<&str>,
    out: &mut Vec<LocalActivity>,
) -> Result<(), String> {
    let store = ctx.prototype;
    if disposals.is_empty() {
        return Ok(());
    }

    // Only blocked destinations at this site need storage. Each rejected
    // probe below consumes one distinct (item, quality, tile) exclusion.
    let mut blocked = std::collections::HashMap::<_, std::collections::HashSet<_>>::new();
    for (index, row) in disabled.enumerate() {
        if index.is_multiple_of(256) && metatorio_tasks::check_cancelled().is_err() {
            return Ok(());
        }
        let fields = row.components();
        if let (Some(tile), Some(item)) = (fields.tile, fields.item)
            && disposals.contains(tile.as_str())
        {
            blocked.entry(item).or_default().insert(tile.as_str());
        }
    }
    let mut emit = |tile: &str, item| {
        out.push(LocalActivity::tile_dispose(
            metatorio_core::TileDisposeMechanic {
                tile: tile.to_owned(),
                item,
            },
        ));
    };
    for record in store.group(PrototypeGroup::Item) {
        if metatorio_tasks::check_cancelled().is_err() {
            return Ok(());
        }
        // 机器主品质不能代替配方或采矿产生的副产品品质。
        for quality in 0..=options.quality_limit {
            let item = IdWithQuality::new(record.name.clone(), quality_name(ctx, quality));
            let denied = blocked.get(&item);
            let mut allowed = disposals
                .iter()
                .copied()
                .filter(|tile| denied.is_none_or(|set| !set.contains(*tile)));
            if exhaustive && disposals.len() > 1 {
                for (index, tile) in allowed.enumerate() {
                    if index.is_multiple_of(256) && metatorio_tasks::check_cancelled().is_err() {
                        return Ok(());
                    }
                    emit(tile, item.clone());
                }
            } else if let Some(first) = allowed.next() {
                let skipped = disposals.len() - denied.map_or(0, |set| set.len()) - 1;
                environment.fixed_aliases = environment.fixed_aliases.saturating_add(skipped);
                emit(first, item);
            }
        }
    }
    Ok(())
}

/// 同一次枚举共享地形闭包，避免为每个机器/配方重复计算铺地可达性。
pub(crate) struct SurfaceEnvironment<'a> {
    generator: &'a dyn candidates::Generator,
    variants: Option<Box<candidates::AtSite<'a>>>,
    exclusions: existing::Exclusions<'a>,
    fuels: fluids::FuelCatalog,
    machine_preferences: Vec<IdWithQuality>,
    pub(crate) fixed_search: CandidateCoverage,
    /// Equivalent physical columns represented by another tile or silo.
    pub(crate) fixed_aliases: usize,
    pub(crate) properties: Option<std::collections::BTreeMap<String, f64>>,
    tiles: Option<Vec<TileComponent>>,
    available_tiles: Option<std::collections::HashSet<String>>,
    is_space_platform: bool,
}

fn allowed_qualities(
    store: &PrototypeStore,
    options: &EnumerateOptions,
    unlocked: impl Fn(&Accessibility, &str) -> bool,
) -> Vec<String> {
    // Legacy dumps without a quality table have only implicit normal.
    let order = store.quality_order();
    if order.is_empty() {
        vec![NORMAL_QUALITY.into()]
    } else {
        order
            .iter()
            .take(options.quality_limit.saturating_add(1))
            .filter(|q| {
                options
                    .accessibility
                    .as_ref()
                    .is_none_or(|a| unlocked(a, q))
            })
            .cloned()
            .collect()
    }
}

impl<'a> SurfaceEnvironment<'a> {
    pub(crate) fn new(
        store: &PrototypeStore,
        options: &EnumerateOptions,
        providers: candidates::Providers<'a>,
    ) -> Self {
        let mut env = Self::at(
            store,
            options.planet.as_deref(),
            options.surface.as_deref(),
            options.ignore_surface_conditions,
        );
        env.generator = providers.generator;
        if options.machine_preferences.is_empty() && providers.variants.is_empty() {
            return env;
        }
        let allowed = allowed_qualities(store, options, Accessibility::allows_preferred_quality);
        let mut seen = std::collections::HashSet::new();
        for machine in &options.machine_preferences {
            if allowed.contains(&machine.quality) && seen.insert(machine) {
                env.machine_preferences.push(machine.clone());
            }
        }
        env.variants = candidates::AtSite::new(allowed, providers.variants);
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
            generator: &candidates::Ranked,
            variants: None,
            exclusions: Default::default(),
            fuels: Default::default(),
            machine_preferences: Vec::new(),
            fixed_search: Default::default(),
            fixed_aliases: 0,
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
    quality_at(ctx, level).to_owned()
}

fn quality_at<'a>(ctx: &'a Context<'_>, level: usize) -> &'a str {
    ctx.game
        .qualities
        .get(level)
        .or_else(|| ctx.prototype.quality_order().get(level))
        .map_or(NORMAL_QUALITY, String::as_str)
}

fn fluid_record<'a>(ctx: &'a Context, name: &str) -> Option<&'a FluidComponent> {
    ctx.prototype
        .get(PrototypeGroup::Fluid, name)
        .and_then(|record| record.component())
}

pub use metatorio_core::modules::module_allowed;

/// Keep explicit compatible preferences, then let the selected generator
/// choose the remaining families. Preferences of distinct qualities occupy
/// one machine-name slot, but each remains a separate physical family.
fn pick_machines<'a>(
    context: &Context,
    operation: PrototypeRecord<'_>,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
    records: impl Iterator<Item = PrototypeRecord<'a>>,
    score: impl Fn(PrototypeRecord<'a>) -> Option<f64>,
    blocked: impl Fn(&str, &str) -> bool,
    has_other_configuration: impl Fn(IdWithQuality) -> bool,
) -> Result<(Vec<IdWithQuality>, Option<OmittedMachine<'a>>), String> {
    let candidates = records
        .filter_map(|record| {
            Some(candidates::Machine {
                record,
                score: score(record)?,
                variants: Vec::new(),
            })
        })
        .collect();
    select_machines(
        context,
        operation,
        options,
        environment,
        candidates,
        |id, grade| !blocked(id, grade) || has_other_configuration(IdWithQuality::new(id, grade)),
        |m, include_major| include_major || !m.variants.is_empty(),
    )
}

/// One machine-name shortlist for manufactured, mined and extracted
/// products. Preferred names retain only the requested and contributed
/// grades. Unpinned names are scored after their exclusions are known.
fn select_machines<'a>(
    context: &Context,
    operation: PrototypeRecord<'_>,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
    mut candidates: Vec<candidates::Machine<'a>>,
    allowed: impl Fn(&str, &str) -> bool,
    finish: impl Fn(&mut candidates::Machine<'a>, bool) -> bool,
) -> Result<(Vec<IdWithQuality>, Option<OmittedMachine<'a>>), String> {
    // Grades travel with their machine through ranking. Reject disabled
    // configurations before they can displace another device type.
    if let Some(site) = &environment.variants {
        for m in &mut candidates {
            m.variants = site.for_device(context, options, operation, m.record)?;
            m.variants.retain(|id| allowed(&id.id, &id.quality));
        }
    }
    let mut out: Vec<IdWithQuality> = Vec::new();
    let mut pinned_variants = Vec::new();
    let before = candidates.len();
    for pref in &environment.machine_preferences {
        let index = candidates.iter().position(|m| m.record.name == pref.id);
        if index.is_none() && !out.iter().any(|m| m.id == pref.id) {
            continue;
        }
        if !allowed(&pref.id, &pref.quality) {
            continue;
        }
        if let Some(index) = index {
            pinned_variants.extend(candidates.remove(index).variants);
        }
        out.push(pref.clone());
    }
    let preferred = before - candidates.len();
    let major = quality_at(context, options.major_quality);
    // An excluded physical family cannot occupy a preferred or ranked slot.
    // A rejected preference of a different grade must not disqualify this one.
    candidates.retain_mut(|m| {
        let id = &m.record.name;
        let include_major = allowed(id, major);
        if include_major && !m.variants.is_empty() {
            m.variants.retain(|q| q.quality != major);
            m.variants.insert(0, IdWithQuality::new(id, major));
        }
        finish(m, include_major)
    });
    let available = preferred + candidates.len();
    let remaining = options.shortlist(available).saturating_sub(preferred);
    if !candidates.is_empty() {
        environment.generator.generate(
            candidates::Request {
                context,
                operation,
                options,
                preferred: &out,
                remaining,
                major,
            },
            &mut candidates,
        );
    }
    let omitted = candidates.get(remaining).map(|m| OmittedMachine {
        first: &m.record.identity().name,
        selected: preferred + remaining,
        available,
    });
    for id in pinned_variants {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    for m in candidates.into_iter().take(remaining) {
        if m.variants.is_empty() {
            out.push(IdWithQuality::new(&m.record.name, major));
        } else {
            out.extend(m.variants);
        }
    }
    Ok((out, omitted))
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
            scripted.unwrap_or_default().into(),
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

pub mod candidates;
pub(crate) mod existing;
pub(crate) mod families;
pub(crate) mod fluids;
mod for_solve;
pub(crate) mod launch;
mod quote_index;
mod solar;

/// Declare the contracts independently of their implementations.
pub fn install_services(app: &mut ecs_app::App) {
    use metatorio_games::Service;
    app.provide::<Service>(Service::new::<candidates::Candidates>(
        "候选生成",
        "从合法机器中补充未指定的生产族",
    ));
    app.provide::<Service>(Service::new::<candidates::Variants>(
        "扩展设备候选",
        "为同一工艺补充不同品质的设备及其完整装填方案",
    ));
    #[cfg(feature = "highs")]
    app.provide::<Service>(Service::new::<crate::column_gen::Pricing>(
        "生产列定价",
        "按物理展开和当前对偶价格生成补充列",
    ));
}

/// Register the bundled algorithms. A host may install its own instead.
pub fn install_providers(app: &mut ecs_app::App) {
    use metatorio_games::Provider;
    use std::sync::Arc;
    app.provide::<Provider>(
        Provider::new::<candidates::Candidates>(
            "ranked",
            "产能与占地",
            "在保留偏好机型后按速度、占地、插件槽和供能排序",
            Arc::new(candidates::Ranked),
        )
        .preferred(),
    );
    #[cfg(feature = "highs")]
    {
        use crate::column_gen::{Expanded, Fast, Pricing};
        app.provide::<Provider>(
            Provider::new::<Pricing>(
                "fast",
                "分组定价",
                "按效果分组并复核物理展开，优先加入相对改善最大的列",
                Arc::new(Fast),
            )
            .preferred(),
        );
        app.provide::<Provider>(Provider::new::<Pricing>(
            "expanded",
            "逐列定价",
            "逐个展开候选，优先加入检验数最小的列",
            Arc::new(Expanded),
        ));
    }
}
pub(crate) use for_solve::Enumeration;
pub(crate) use quote_index::{RecipeIndex, RecipeValues};

// ── 简单机制（无机器/插件） ───────────────────────────────────────

/// The fixed list owns this grade. Additional converters are bound to
/// observed physical outlets below it. Never round a fractional limit up.
fn heat_converter_maximum(fluid: &FluidComponent) -> Option<Temperature> {
    metatorio_core::energy::fluid_heat_grades(fluid)
        .ok()
        .map(|[_, high]| high)
}

fn enumerate_simple(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
    mut launches: Option<&mut launch::Batches<'_>>,
    out: &mut Vec<LocalActivity>,
) {
    use crate::MechanicKind as Kind;
    use crate::prototype::{conversion_input, fluid_conversion_input, item_conversion_input};

    let quality_range = options.quality_limit + 1;
    let ground = environment.allows_ground();
    // 变质 / 种植 / 物品燃料 / 火箭发射
    for record in store.group(PrototypeGroup::Item) {
        if metatorio_tasks::check_cancelled().is_err() {
            return;
        }
        let Some(item) = record.component::<ItemComponent>() else {
            continue;
        };
        // Natural expiry without a product is a real sink. A trigger can
        // create entities or run scripts. Keep the old manual material-only
        // row available, but never select such disposal automatically.
        let has_spoil = item_conversion_input(Kind::Spoil, item).is_ok()
            && item.spoil_to_trigger_result.is_none()
            && item.spoil_result.as_deref() != Some("");
        let has_plant = item_conversion_input(Kind::Plant, item).is_ok();
        let has_fuel = item_conversion_input(Kind::ItemFuel, item).is_ok();
        let has_launch = item_conversion_input(Kind::ItemLaunch, item).is_ok();
        let has_science = conversion_input(Kind::VirtualScience, record).is_ok();
        if !has_spoil && !has_plant && !has_fuel && !has_launch && !has_science {
            continue;
        }
        for quality in 0..quality_range {
            let id = IdWithQuality::new(record.name.clone(), quality_name(ctx, quality));
            if has_science {
                out.push(LocalActivity::virtual_science(
                    metatorio_core::VirtualScienceMechanic { item: id.clone() },
                ));
            }
            if has_spoil {
                out.push(LocalActivity::spoil(metatorio_core::SpoilMechanic {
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
                    out.push(LocalActivity::plant(metatorio_core::PlantMechanic {
                        seed: id.clone(),
                    }));
                }
            }
            if has_fuel {
                out.push(LocalActivity::item_fuel(metatorio_core::ItemFuelMechanic {
                    item: id.clone(),
                }));
            }
            if has_launch && let Some(launches) = launches.as_deref_mut() {
                launches.emit(store, &id, out);
            }
        }
    }
    // 流体燃料 / 流体热
    for (name, fluid) in store.matching_fluids(None) {
        if fluid_conversion_input(Kind::FluidFuel, fluid).is_ok() {
            // 燃料只看热值、与温度无关 → 每个热值流体只需**一个**候选
            // （展开时用覆盖整个可行温度区间的变量，温度交给温度转换去挑）。
            out.push(LocalActivity::fluid_fuel(
                metatorio_core::FluidFuelMechanic {
                    fluid: name.to_owned(),
                },
            ));
        }
        // 保留最高温档。外供和当地可生产的其他档位由 fluids::bind 补齐。
        if let Some(temperature) = heat_converter_maximum(fluid) {
            out.push(LocalActivity::fluid_heat(
                metatorio_core::FluidHeatMechanic {
                    fluid: name.to_owned(),
                    temperature: Some(temperature),
                },
            ));
        }
    }
}

// ── 能量机制（发电机/锅炉/反应堆） ───────────────────────────────

fn enumerate_energy<'a>(
    store: &'a PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    environment: &SurfaceEnvironment,
    inputs: &fluids::LocalInputs<'_>,
    out: &mut Vec<LocalActivity>,
) -> solar::Devices<'a> {
    let energy_start = out.len();
    let mut heat_temperatures = options.heat_temperatures.clone();
    heat_temperatures.extend_from_slice(&inputs.heat_temperatures);
    let fluid_temperatures = store.fluid_temperatures_with_reactors(&ctx.game.reactor_neighbours);
    let major_quality = quality_name(ctx, options.major_quality);
    let mut solar = solar::Devices::default();
    // 能量设备同样受表面条件约束（如只能建在特定星球的发电机/锅炉）。
    for record in store.group(PrototypeGroup::Entity) {
        if metatorio_tasks::check_cancelled().is_err() {
            return solar::Devices::default();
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
        solar.collect(ctx, record, &major_quality);
        if let Some(generator) = record.component::<GeneratorComponent>() {
            inputs.generators(
                store,
                IdWithQuality::new(&record.name, &major_quality),
                generator,
                &fluid_temperatures,
                out,
            );
        }
        if let Some(generator) = record.component::<BurnerGeneratorComponent>()
            && metatorio_core::energy::validate_burner_generator(generator).is_ok()
        {
            // 物品、品质和燃尽产物由 ItemFuel 候选结算。发电机仅购买兼容的焦耳。
            out.push(LocalActivity::generator(
                metatorio_core::GeneratorMechanic {
                    generator: IdWithQuality::new(&record.name, &major_quality),
                    ..Default::default()
                },
            ));
        }
        if let Some(boiler) = record.component::<BoilerComponent>() {
            inputs.boilers(
                ctx,
                IdWithQuality::new(&record.name, &major_quality),
                boiler,
                &fluid_temperatures,
                out,
            );
        }
        if record.has("FusionReactorComponent") {
            out.push(LocalActivity::fusion_reactor(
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
            && let Some([lo, hi]) = Temperature::range(fluid.input_bounds(
                generator.minimum_input_temperature,
                generator.maximum_input_temperature,
            ))
        {
            if generator.burns_fluid && fluid.fuel_value().amount > 0.0 {
                for temperature in inputs.combustion_grades(name, [lo, hi]) {
                    out.push(LocalActivity::fusion_generator(
                        metatorio_core::FusionGeneratorMechanic {
                            generator: IdWithQuality::new(
                                record.name.clone(),
                                major_quality.clone(),
                            ),
                            temperature,
                        },
                    ));
                }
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
                    out.push(LocalActivity::fusion_generator(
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
            out.push(LocalActivity::reactor(metatorio_core::ReactorMechanic {
                reactor: IdWithQuality::new(record.name.clone(), major_quality.clone()),
                fuel: None,
                neighbours: None,
            }));
        }
    }
    // Between the idle threshold and full load the attainable power is
    // linear in the temperature headroom. Balances and measured inlets
    // can distinguish partial loads. Retain the rated column as well.
    heat_temperatures.sort_by(f64::total_cmp);
    heat_temperatures.dedup();
    for i in energy_start..out.len() {
        let base = out[i].components();
        let Some(machine) = base.machine.filter(|_| base.heat.is_some()) else {
            continue;
        };
        let Some(boiler) = store
            .entity(&machine.id)
            .and_then(|r| r.component::<BoilerComponent>())
        else {
            continue;
        };
        let EnergySource::Heat(source) = &boiler.energy_source else {
            continue;
        };
        let Some(load) = metatorio_core::expand::boiler_heat_load_components(ctx, boiler, base)
        else {
            continue;
        };
        for &t in &heat_temperatures {
            if t > source.min_working_temperature && t < load.temperature {
                let mut partial = out[i].clone();
                *partial.components_mut().heat.expect("heat role") = Some(t);
                out.push(partial);
            }
        }
    }
    solar
}

/// 判定一个候选机制在当前项目可达性下是否可用。
/// 只有配方机制按其解锁科技过滤；其它机制（采矿/发电/太阳能等）的
/// 机器可达性已在 `enumerate_*` 里按机器实体过滤。
pub fn mechanic_accessible(
    store: &PrototypeStore,
    accessible: &Accessibility,
    mechanic: &LocalActivity,
) -> bool {
    mechanic
        .references()
        .recipe
        .is_none_or(|work| recipe_unlocked(store, accessible, &work.id))
}

/// 旧版先展开后过滤的对照实现。实际规划在展开前按配方检查一次。
#[cfg(all(test, feature = "highs"))]
pub(crate) fn filter_accessible_candidates(
    store: &PrototypeStore,
    accessible: &Accessibility,
    mut candidates: Vec<LocalActivity>,
) -> (Vec<LocalActivity>, usize) {
    let original_len = candidates.len();
    let mut recipes = std::collections::HashMap::<String, bool>::new();
    candidates.retain(|candidate| {
        let Some(recipe) = candidate.references().recipe else {
            return mechanic_accessible(store, accessible, candidate);
        };
        if let Some(answer) = recipes.get(&recipe.id) {
            return *answer;
        }
        let answer = mechanic_accessible(store, accessible, candidate);
        recipes.insert(recipe.id.clone(), answer);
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
    recipe_available(accessible, record, recipe)
}

fn recipe_available(
    access: &Accessibility,
    record: PrototypeRecord<'_>,
    recipe: &RecipeComponent,
) -> bool {
    // A milestone can prohibit even an enabled recipe. Conversely, a
    // forced or unrestricted graph node alone must not unlock a disabled
    // recipe without a live grant. Use the very same edges as the graph.
    access.is_accessible(&Accessible::Recipe(record.name.clone()))
        && (recipe.enabled
            || Accessible::recipe_grants(record).any(|source| access.is_accessible(&source)))
}

#[cfg(all(test, feature = "highs"))]
mod tests {
    use super::*;

    use crate::document::AutoBeaconPlan;
    use crate::id::MechanicId;
    use crate::prototype::effective_recipe_categories;
    use metatorio_core::BeaconConfig;

    /// 用给定 dump 在当前表面枚举全部候选。
    fn enumerate_on(planet: Option<&str>, dump: &serde_json::Value) -> Vec<LocalActivity> {
        enumerate_on_with_beacons(planet, dump, Vec::new())
    }

    fn enumerate_on_with_beacons(
        planet: Option<&str>,
        dump: &serde_json::Value,
        enumerate_beacons: Vec<AutoBeaconPlan>,
    ) -> Vec<LocalActivity> {
        let store = PrototypeStore::load(dump).expect("dump 加载失败");
        let game = metatorio_core::GameState::default();
        let ctx = metatorio_core::Context::new(&store, &game);
        let options = EnumerateOptions {
            heat_temperatures: Vec::new(),
            ignore_surface_conditions: false,
            alternative_count: Some(3),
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

    fn recipe_machines(candidates: &[LocalActivity], recipe: &str) -> Vec<String> {
        candidates
            .iter()
            .filter_map(|mechanic| {
                let row = mechanic.references();
                (row.recipe?.id == recipe).then_some(row.machine?.id.clone())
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
                    let fields = candidate.references();
                    fields.recipe.is_some()
                        && fields.machine.is_some_and(|m| m.id == machine)
                        && fields.modules.is_some_and(|c| !c.beacons.is_empty())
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
                    alternative_count: Some(3),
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
        let has_machine = |candidates: &[LocalActivity], machine: &str| {
            candidates.iter().any(|candidate| {
                candidate.references().recipe.is_some()
                    && candidate
                        .references()
                        .machine
                        .is_some_and(|m| m.id == machine)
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
                    let fields = candidate.references();
                    fields.recipe.is_some()
                        && fields.machine.is_some_and(|m| m.id == machine)
                        && fields.modules.is_some_and(|c| !c.beacons.is_empty())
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
        let store = PrototypeStore::load(&serde_json::json!({})).unwrap();
        let game = metatorio_core::GameState::default();
        let ctx = Context::new(&store, &game);
        let same_mechanics = |existing: &[LocalActivity], planned: &[LocalActivity]| {
            existing.len() == planned.len()
                && existing::assignments(&ctx, existing.iter().map(Some), planned)
                    .iter()
                    .all(Option::is_some)
        };
        let recipe = |machine: &str| {
            LocalActivity::recipe(metatorio_core::RecipeMechanic {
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
        // 辅助转换与物理索引 0 互不冲突。
        let candidates = vec!["zero-id", "kept", "tiny", "tail", "zero"];
        let prim = vec![
            (ExpandedVarId::Conversion(0), 5.0),
            (ExpandedVarId::Mechanic(MechanicId(0)), 1e-18),
            (ExpandedVarId::Mechanic(MechanicId(1)), 2.0),
            (ExpandedVarId::Mechanic(MechanicId(2)), 1e-12),
            (ExpandedVarId::Mechanic(MechanicId(3)), 1e-8),
            (ExpandedVarId::Mechanic(MechanicId(4)), 0.0),
        ];
        let filtered = used_candidates(&candidates, prim);
        assert_eq!(filtered, vec!["zero-id", "kept", "tiny", "tail"]);
    }

    #[test]
    fn recipe_grants_keep_their_group_and_require_a_live_source() {
        use metatorio_core::{AccessibilityOptions, build_graph};
        let store = PrototypeStore::load(&serde_json::json!({
            "recipe": {
                "studied": {"enabled":false}, "fixed": {"enabled":false},
                "either": {"enabled":false}, "orphan": {"enabled":false}
            },
            "technology": {
                "plant": {"effects":[
                    {"type":"unlock-recipe","recipe":"studied"},
                    {"type":"unlock-recipe","recipe":"either"}
                ]}
            },
            "assembling-machine": {
                "plant": {"fixed_recipe":"fixed"},
                "second": {"fixed_recipe":"either"}
            }
        }))
        .unwrap();
        let graph = build_graph(&store);
        let recipes = ["studied", "fixed", "either", "orphan"];
        for research in [false, true] {
            for machines in [false, true] {
                let mut options = AccessibilityOptions::default();
                // Deliberately expose every recipe node, independent of grants.
                options
                    .forced_accessible
                    .extend(recipes.map(|name| Accessible::Recipe(name.into())));
                for (node, allowed) in [
                    (Accessible::Tech("plant".into()), research),
                    (Accessible::Entity("plant".into()), machines),
                    (Accessible::Entity("second".into()), machines),
                ] {
                    if allowed {
                        options.forced_accessible.insert(node);
                    } else {
                        options.forced_inaccessible.insert(node);
                    }
                }
                let access = graph.compute(&options);
                assert_eq!(
                    recipes.map(|name| recipe_unlocked(&store, &access, name)),
                    [research, machines, research || machines, false],
                );
            }
        }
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
            candidates.push(LocalActivity::recipe(metatorio_core::RecipeMechanic {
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
            LocalActivity::solar(metatorio_core::SolarMechanic {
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
                alternative_count: Some(3),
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
                    "destroy_non_fuel_fluid": false,
                    "fluid_box": { "filter": "steam" }
                }
            }
        });
        let candidates = enumerate_on(None, &dump);
        let temperatures: Vec<Temperature> = candidates
            .iter()
            .filter(|m| m.kind() == crate::MechanicKind::Generator)
            .filter_map(|m| *m.components().input.unwrap())
            .collect();
        assert!(
            temperatures.contains(&415.into()),
            "发电机必须在锅炉真正产出的 415°C 上有候选：{temperatures:?}"
        );
        assert!(
            temperatures.len() > 1,
            "发电机不能被钉死在单个温度上：{temperatures:?}"
        );
        // 枚举层不设温度上限：发电机自己能浪费多余品位，而「高温流体是副产物、
        // 浪费一部分反而更划算」是求解器该做的判断，不能在枚举阶段砍掉。
        assert!(
            temperatures.contains(&5000.into()),
            "高于 maximum_temperature 的档必须保留（该不该浪费品位是求解器的取舍）：{temperatures:?}"
        );
        assert!(
            !temperatures.contains(&15.into()),
            "禁用销毁时，默认温度的档不产电也不耗液，应当滤掉：{temperatures:?}"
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
                .filter(|m| m.kind() == crate::MechanicKind::Generator)
                .filter_map(|m| *m.components().input.unwrap())
                .collect();
            assert!(temperatures.contains(&100.into()));
            assert!(temperatures.contains(&500.into()), "效率封顶不等于输入限温");
            assert!(
                temperatures
                    .iter()
                    .all(|temperature| (100.0..=500.0).contains(&temperature.degrees())),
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
        let pairs: Vec<(Option<Temperature>, Option<Temperature>)> = candidates
            .iter()
            .filter(|m| m.kind() == crate::MechanicKind::Boiler)
            .map(|m| {
                let row = m.components();
                (*row.input.unwrap(), *row.output.unwrap())
            })
            .collect();
        assert!(
            pairs.contains(&(Some(15.into()), Some(100.into()))),
            "应枚举 15→100：{pairs:?}"
        );
        assert!(
            pairs.contains(&(Some(100.into()), Some(200.into()))),
            "应枚举 100→200：{pairs:?}"
        );
        // 分管锅炉的默认输入仍用 None 表示，输出温度交给原型。
        assert!(
            pairs.contains(&(None, None)),
            "OTSP 锅炉应保留默认入口（输出温度由原型决定）：{pairs:?}"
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
        let temperatures: Vec<Option<Temperature>> = candidates
            .iter()
            .filter(|m| m.kind() == crate::MechanicKind::Generator)
            .map(|m| *m.components().input.unwrap())
            .collect();
        assert_eq!(
            temperatures,
            vec![None],
            "燃料型发电机应只出一个覆盖完整温度区间的候选（temperature = None）：{temperatures:?}"
        );
    }
}
