//! 延迟列生成（Delayed Column Generation）自动规划引擎。
//!
//! 将原本一次性全量枚举全部 `配方 × 机器 × 插件组合 × 插件塔 × 品质` 的做法改为：
//! 1. **极小种子集**：每个 `(配方/采矿, 机器, 品质, 插件塔)` 仅向初始受限主问题（RMP）放入
//!    「空槽 + 纯单一插件」列；
//! 2. **截断后效应去重**：同一分组下，经 `restrict_effect` / `maximum_productivity` / `clamped`
//!    后产生完全相同有效效应的插件组合只保留一个代表；
//! 3. **Phase I（Farkas 定价）+ Phase II（对偶定价）**：
//!    - 若初始种子集不可行（例如高倍率品质模组跳过相邻品质，必须混插速度插件降品），
//!      自动切入 Phase I 取 Farkas 影子价格拉入可行混合列；
//!    - Phase II 从 HiGHS 提取精确行对偶并做纯标量检验数（Reduced Cost）定价，
//!      只把检验数 `< -tol` 的组合实例化并通过 `HighsColumnGenMaster::add_flow` 热启动追加。

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use rayon::prelude::*;

use metatorio_core::expand::instance_cost;
use metatorio_core::mechanic::{BeaconConfig, module_effect_at_quality};
use metatorio_core::quality::calc_quality_distribution;
use metatorio_core::{
    Accessibility, Context, DualVar, IdWithQuality, Mechanic, MiningMechanic, ModuleConfig,
    RecipeMechanic,
};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::types::{
    Effect, EffectType, EffectTypeLimitation, EnergySource, Ingredient, Product,
};
use metatorio_data::{
    CraftingMachineComponent, EntityComponent, FluidComponent, MiningDrillComponent,
    ModuleComponent, RecipeComponent, ResourceEntityComponent, RocketSiloComponent,
};
use metatorio_solver::column_gen::{HighsColumnGenMaster, MasterSolveState};
use metatorio_solver::{AIndexMap, LpSolver, SolverData};

use crate::auto_plan::{
    EnumerateOptions, SurfaceEnvironment, buildable_beacon_plans, buildable_on_surface,
    crafter_score, entity_available, enumerate_energy, enumerate_simple, enumerate_tiles,
    machine_fits_recipe, miner_score, module_allowed, module_combinations, pick_machines,
    quality_name, recipe_unlocked,
};
use crate::id::MechanicId;
use crate::solve::ExpandedVarId;

/// 列生成求解过程的统计与性能指标。
#[derive(Debug, Clone, Default)]
pub struct ColumnGenStats {
    /// 初始放进 RMP 的种子候选数。
    pub seed_candidates: usize,
    /// 若全量枚举（去重后）对应的总候选数。
    pub total_unique_candidates: usize,
    /// 原始全量枚举（去重前）的总候选数。
    pub raw_full_candidates: usize,
    /// 列生成过程中按需追加的新列数。
    pub added_columns: usize,
    /// Phase I 迭代轮数（初始种子可行时为 0）。
    pub phase1_rounds: usize,
    /// Phase II 迭代轮数。
    pub phase2_rounds: usize,
    /// 最终 RMP 的列数（含源/汇/转换流）。
    pub final_cols: usize,
    /// 最终 RMP 的约束行数。
    pub final_rows: usize,
    /// 种子与定价分组构造耗时（毫秒）。
    pub enumerate_ms: f64,
    /// HiGHS RMP 求解总耗时（毫秒）。
    pub master_solve_ms: f64,
    /// 定价（Pricing）扫描总耗时（毫秒）。
    pub pricing_ms: f64,
}

type ModuleCounts = (Arc<[usize]>, usize);
type ModuleTemplates = AIndexMap<(usize, usize, bool), Vec<ModuleCounts>>;

fn cached_combinations(
    templates: &mut ModuleTemplates,
    modules: usize,
    slots: usize,
    quality: bool,
) -> &[ModuleCounts] {
    templates.entry((modules, slots, quality)).or_insert_with(|| {
        module_combinations(modules, slots, quality)
            .into_iter()
            .map(|(counts, dup)| (counts.into(), dup))
            .collect()
    })
}

#[derive(Debug, Clone)]
struct ComboCandidate {
    counts: Arc<[usize]>,
    dup: usize,
    effective: Effect,
    added: bool,
}

#[derive(Debug, Clone)]
struct RecipeItemOut {
    dual_vars: Vec<DualVar>,
    base: f64,
    prod: f64,
    affected_by_quality: bool,
}

/// 电驱动配方的纯标量定价缓存（与 `expand_recipe` 逐项等价）。
#[derive(Debug, Clone)]
struct FastElectricRecipe {
    fixed_cost: f64,
    heating_watts: f64,
    beacon_watts: f64,
    /// `usage_base + drain_base`，实际机器电耗为 `base_energy_watts * (1 + effects.consumption)`。
    base_energy_watts: f64,
    base_rate: f64,
    ingredients: Vec<(DualVar, f64)>,
    item_outputs: Vec<RecipeItemOut>,
    fluid_outputs: Vec<(DualVar, f64, f64)>,
    rocket_silo_output: Option<(DualVar, f64)>,
}

#[derive(Debug, Clone)]
struct RecipePricingGroup {
    recipe_id: String,
    recipe_quality: usize,
    recipe_quality_name: String,
    machine: IdWithQuality,
    beacons: Vec<BeaconConfig>,
    allowed_modules: Vec<IdWithQuality>,
    combos: Vec<ComboCandidate>,
    expanded: Vec<PricingSlot>,
    fast_electric: Option<FastElectricRecipe>,
}

#[derive(Debug, Clone)]
struct MiningPricingGroup {
    resource: String,
    machine: IdWithQuality,
    beacons: Vec<BeaconConfig>,
    allowed_modules: Vec<IdWithQuality>,
    combos: Vec<ComboCandidate>,
    expanded: Vec<PricingSlot>,
}

#[derive(Debug, Clone)]
enum PricingGroup {
    Recipe(RecipePricingGroup),
    Mining(MiningPricingGroup),
}

impl PricingGroup {
    fn has_pending_combos(&self) -> bool {
        match self {
            PricingGroup::Recipe(rg) => rg.combos.iter().any(|c| !c.added),
            PricingGroup::Mining(mg) => mg.combos.iter().any(|c| !c.added),
        }
    }

    fn materialize(&self, combo_idx: usize) -> Mechanic {
        match self {
            PricingGroup::Recipe(g) => {
                let combo = &g.combos[combo_idx];
                let modules = build_module_vec(&g.allowed_modules, &combo.counts, combo.dup);
                Mechanic::Recipe(RecipeMechanic {
                    recipe: IdWithQuality::new(g.recipe_id.clone(), g.recipe_quality_name.clone()),
                    machine: g.machine.clone(),
                    module_config: ModuleConfig {
                        modules,
                        beacons: g.beacons.clone(),
                    },
                    fuel: None,
                })
            }
            PricingGroup::Mining(g) => {
                let combo = &g.combos[combo_idx];
                let modules = build_module_vec(&g.allowed_modules, &combo.counts, combo.dup);
                Mechanic::Mining(MiningMechanic {
                    resource: g.resource.clone(),
                    machine: g.machine.clone(),
                    module_config: ModuleConfig {
                        modules,
                        beacons: g.beacons.clone(),
                    },
                    fuel: None,
                })
            }
        }
    }
}

fn build_module_vec(
    allowed_modules: &[IdWithQuality],
    counts: &[usize],
    dup: usize,
) -> Vec<IdWithQuality> {
    let mut modules = Vec::new();
    for (idx, module) in allowed_modules.iter().enumerate() {
        let count = counts.get(idx).copied().unwrap_or(0) * dup;
        for _ in 0..count {
            modules.push(module.clone());
        }
    }
    modules
}

fn norm_f64_bits(v: f64) -> u64 {
    if v == 0.0 { 0.0f64.to_bits() } else { v.to_bits() }
}

fn effect_key(e: &Effect) -> (u64, u64, u64, u64, u64) {
    (
        norm_f64_bits(e.speed),
        norm_f64_bits(e.productivity),
        norm_f64_bits(e.consumption),
        norm_f64_bits(e.quality),
        norm_f64_bits(e.pollution),
    )
}

fn restrict_effect(
    mut effect: Effect,
    machine_allowed: Option<&EffectTypeLimitation>,
    recipe: Option<&RecipeComponent>,
) -> Effect {
    let allowed = |kind: EffectType, recipe_allowed: bool| {
        recipe_allowed && machine_allowed.is_none_or(|limits| limits[kind])
    };
    if !allowed(
        EffectType::Consumption,
        recipe.is_none_or(|r| r.allow_consumption),
    ) {
        effect.consumption = effect.consumption.max(0.0);
    }
    if !allowed(EffectType::Speed, recipe.is_none_or(|r| r.allow_speed)) {
        effect.speed = effect.speed.min(0.0);
    }
    if !allowed(
        EffectType::Productivity,
        recipe.is_none_or(|r| r.allow_productivity),
    ) {
        effect.productivity = 0.0;
    }
    if !allowed(
        EffectType::Pollution,
        recipe.is_none_or(|r| r.allow_pollution),
    ) {
        effect.pollution = effect.pollution.max(0.0);
    }
    if !allowed(EffectType::Quality, recipe.is_none_or(|r| r.allow_quality)) {
        effect.quality = effect.quality.min(0.0);
    }
    effect
}

fn compute_effective(
    module_effects: &[Effect],
    counts: &[usize],
    dup: usize,
    beacon_effect: Effect,
    machine_allowed: Option<&EffectTypeLimitation>,
    recipe: Option<&RecipeComponent>,
    extra_productivity: f64,
    extra_pollution: f64,
    base_effect: Effect,
    max_productivity: Option<f64>,
) -> Effect {
    let mut raw = beacon_effect;
    for (idx, eff) in module_effects.iter().enumerate() {
        let n = counts.get(idx).copied().unwrap_or(0) * dup;
        if n > 0 {
            let nf = n as f64;
            raw.consumption += eff.consumption * nf;
            raw.speed += eff.speed * nf;
            raw.productivity += eff.productivity * nf;
            raw.pollution += eff.pollution * nf;
            raw.quality += eff.quality * nf;
        }
    }
    let mut eff = restrict_effect(raw, machine_allowed, recipe);
    eff.productivity += extra_productivity;
    eff.pollution += extra_pollution;
    eff = (eff + base_effect).clamped();
    if let Some(max_p) = max_productivity {
        eff.productivity = eff.productivity.clamp(0.0, max_p);
        eff = eff.clamped();
    }
    eff
}

fn quality_level(ctx: &Context, name: &str) -> usize {
    ctx.game
        .qualities
        .iter()
        .position(|q| q == name)
        .unwrap_or(0)
}

fn quality_count(ctx: &Context) -> usize {
    ctx.prototype
        .quality_order()
        .len()
        .max(ctx.game.qualities.len())
}

fn quality_limit(ctx: &Context) -> usize {
    ctx.game
        .max_quality
        .min(quality_count(ctx).saturating_sub(1))
}

fn bounded_quality(
    ctx: &Context,
    base: usize,
    change: i32,
    minimum: Option<&String>,
    maximum: Option<&String>,
) -> usize {
    let max = quality_limit(ctx);
    let mut level = (base as i32 + change).clamp(0, max as i32) as usize;
    if let Some(minimum) = minimum {
        level = level.max(quality_level(ctx, minimum));
    }
    if let Some(maximum) = maximum {
        level = level.min(quality_level(ctx, maximum));
    }
    level.min(max)
}

fn fluid_temperature(ctx: &Context, name: &str) -> f64 {
    ctx.prototype
        .get(PrototypeGroup::Fluid, name)
        .and_then(|record| record.component::<FluidComponent>())
        .map(|fluid| fluid.default_temperature)
        .unwrap_or_default()
}

fn fluid_max_temperature(ctx: &Context, name: &str) -> f64 {
    ctx.prototype
        .get(PrototypeGroup::Fluid, name)
        .and_then(|record| record.component::<FluidComponent>())
        .map(|fluid| fluid.max_temperature())
        .unwrap_or_default()
}

fn precompute_module_effects(
    store: &PrototypeStore,
    ctx: &Context,
    allowed_modules: &[IdWithQuality],
) -> Vec<Effect> {
    let qualities: Vec<Option<&metatorio_data::QualityComponent>> = ctx
        .prototype
        .quality_order()
        .iter()
        .map(|name| {
            store
                .get(PrototypeGroup::Quality, name)
                .and_then(|r| r.component::<metatorio_data::QualityComponent>())
        })
        .collect();
    allowed_modules
        .iter()
        .map(|m| {
            let Some(proto) = store
                .get(PrototypeGroup::Item, &m.id)
                .and_then(|r| r.component::<ModuleComponent>())
            else {
                return Effect::default();
            };
            let ql = ctx.game.quality_level(&m.quality);
            qualities
                .get(ql)
                .and_then(|q| *q)
                .map(|q| module_effect_at_quality(proto, q))
                .unwrap_or(proto.effect)
        })
        .collect()
}

/// 构造电驱动配方的快速标量定价缓存（与 `expand_recipe` 精确一致）。
fn build_fast_electric_recipe(
    store: &PrototypeStore,
    ctx: &Context,
    recipe_id: &str,
    recipe_quality: usize,
    recipe: &RecipeComponent,
    machine_id: &IdWithQuality,
    crafter_record: &metatorio_data::store::PrototypeRecord,
    machine: &CraftingMachineComponent,
    beacons: &[BeaconConfig],
) -> Option<FastElectricRecipe> {
    let EnergySource::Electric(electric) = &machine.energy_source else {
        return None;
    };
    if !machine.supports_recipe_fluid_input(recipe) {
        return None;
    }
    let recipe_time = if recipe.energy_required > 0.0 {
        recipe.energy_required
    } else {
        0.5
    };
    let q_comp = ctx
        .prototype
        .quality_order()
        .get(quality_level(ctx, &machine_id.quality))
        .and_then(|name| store.get(PrototypeGroup::Quality, name))
        .and_then(|r| r.component::<metatorio_data::QualityComponent>());

    let speed_multiplier = machine
        .crafting_speed_quality_multiplier
        .get(&machine_id.quality)
        .copied()
        .or_else(|| q_comp.map(|q| q.crafting_machine_speed_multiplier()))
        .unwrap_or(1.0);
    let energy_multiplier = if machine.quality_affects_energy_usage {
        q_comp
            .map(|q| q.crafting_machine_energy_usage_multiplier)
            .unwrap_or(1.0)
    } else {
        1.0
    };

    let base_rate = machine.crafting_speed * speed_multiplier / recipe_time;
    let usage_base = machine.energy_usage.amount * energy_multiplier * 60.0;
    let drain_base = if let Some(drain) = electric.drain {
        drain.amount * 60.0
    } else {
        usage_base / 30.0
    };
    let base_energy_watts = usage_base + drain_base;

    let dummy_config = ModuleConfig {
        modules: Vec::new(),
        beacons: beacons.to_vec(),
    };
    let beacon_watts = dummy_config.get_consumption_for(ctx, machine.effect_receiver.as_ref());

    let dummy_mech = Mechanic::Recipe(RecipeMechanic {
        recipe: IdWithQuality::new(recipe_id, quality_name(ctx, recipe_quality)),
        machine: machine_id.clone(),
        module_config: dummy_config,
        fuel: None,
    });
    let fixed_cost = instance_cost(store, &dummy_mech);

    let heating_watts = if ctx.game.entities_require_heating {
        let entity_heat = |name: &str| {
            store
                .entity(name)
                .and_then(|r| r.component::<EntityComponent>())
                .map_or(0.0, |e| e.heating_energy().amount * 60.0)
        };
        let b_heat: f64 = beacons
            .iter()
            .map(|b| entity_heat(&b.beacon.id) * b.count as f64 / b.share.max(1.0))
            .sum();
        entity_heat(&machine_id.id) + b_heat
    } else {
        0.0
    };

    let mut ingredients = Vec::with_capacity(recipe.ingredients.len());
    for ingredient in &recipe.ingredients {
        match ingredient {
            Ingredient::Item(item) => {
                let iq = bounded_quality(
                    ctx,
                    recipe_quality,
                    i32::from(item.quality_change),
                    item.quality_min.as_ref(),
                    item.quality_max.as_ref(),
                );
                ingredients.push((
                    DualVar::Item(IdWithQuality::new(&item.name, quality_name(ctx, iq))),
                    f64::from(item.amount),
                ));
            }
            Ingredient::Fluid(fluid) => {
                let default_temp = fluid_temperature(ctx, &fluid.name);
                let max_temp = fluid_max_temperature(ctx, &fluid.name);
                let lo = fluid
                    .temperature
                    .or(fluid.minimum_temperature)
                    .unwrap_or(default_temp);
                let hi = fluid
                    .temperature
                    .or(fluid.maximum_temperature)
                    .unwrap_or(max_temp);
                ingredients.push((
                    DualVar::Fluid {
                        name: fluid.name.clone(),
                        temperature: [lo as i32, hi as i32],
                    },
                    fluid.amount,
                ));
            }
        }
    }

    let mut item_outputs = Vec::new();
    let mut fluid_outputs = Vec::new();
    let mut rocket_silo_output = None;

    if let Some(silo) = crafter_record.component::<RocketSiloComponent>() {
        let parts = silo.rocket_parts_required.max(1) as f64;
        if silo.launch_to_space_platforms {
            let lift_weight = if silo.lift_weight > 0.0 {
                silo.lift_weight
            } else {
                store.weight_constants().default_rocket_lift_weight
            };
            rocket_silo_output = Some((DualVar::RocketWeightCapacity, lift_weight / parts));
        } else {
            let slots = silo.to_be_inserted_to_rocket_inventory_size.unwrap_or_default() as f64;
            rocket_silo_output = Some((DualVar::RocketSlotCapacity, slots / parts));
        }
    } else {
        for result in &recipe.results {
            match result {
                Product::Item(item) => {
                    let output = item.normalized_output();
                    let output_var = |level| {
                        let q = bounded_quality(
                            ctx,
                            level,
                            i32::from(item.quality_change),
                            item.quality_min.as_ref(),
                            item.quality_max.as_ref(),
                        );
                        DualVar::Item(IdWithQuality::new(&item.name, quality_name(ctx, q)))
                    };
                    let dual_vars = if item.affected_by_quality {
                        (0..quality_count(ctx)).map(output_var).collect()
                    } else {
                        vec![output_var(recipe_quality)]
                    };
                    item_outputs.push(RecipeItemOut {
                        dual_vars,
                        base: output.base,
                        prod: output.productivity,
                        affected_by_quality: item.affected_by_quality,
                    });
                }
                Product::Fluid(fluid) => {
                    let temperature = fluid
                        .temperature
                        .unwrap_or_else(|| fluid_temperature(ctx, &fluid.name));
                    let output = fluid.normalized_output();
                    let t = temperature as i32;
                    fluid_outputs.push((
                        DualVar::Fluid {
                            name: fluid.name.clone(),
                            temperature: [t, t],
                        },
                        output.base,
                        output.productivity,
                    ));
                }
            }
        }
    }

    Some(FastElectricRecipe {
        fixed_cost,
        heating_watts,
        beacon_watts,
        base_energy_watts,
        base_rate,
        ingredients,
        item_outputs,
        fluid_outputs,
        rocket_silo_output,
    })
}

/// 枚举列生成所需的「初始种子机制」、「延迟定价分组」与「配方种子 -> 定价组映射」。
///
/// 初始种子包含非插件机制以及每个 `(配方/采矿, 机器, 品质)` 的无插件塔空槽 1 列；
/// 所有插件组合与插件塔变体均进入定价组延迟定价，随后再依据纯图论前向分层自动将
/// 反馈回边与纯耗散自环配方种子退回定价组（完全不依赖配方名或类别名）。
fn enumerate_seed_and_groups(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    accessibility: &Accessibility,
) -> (
    Vec<Mechanic>,
    Vec<PricingGroup>,
    Vec<(usize, usize)>,
    usize,
    usize,
) {
    let environment = SurfaceEnvironment::new(store, options);
    let mut seeds = Vec::new();
    let mut groups = Vec::new();
    let mut recipe_seed_links = Vec::new();
    // Counts depend only on slot geometry. Share them across recipes, beacons
    // and qualities, keeping effects and mutable pricing flags group-local.
    let mut templates = AIndexMap::default();
    let mut raw_full_candidates = 0usize;
    let mut total_unique_candidates = 0usize;

    // 1) 非插件机制直接进入种子集
    enumerate_simple(store, ctx, options, &environment, &mut seeds);
    enumerate_energy(store, ctx, options, &environment, &mut seeds);
    enumerate_tiles(store, ctx, options, &environment, &mut seeds);
    raw_full_candidates += seeds.len();
    total_unique_candidates += seeds.len();

    let quality_range = options.quality_limit + 1;
    let major_quality = quality_name(ctx, options.major_quality);
    let beacons = buildable_beacon_plans(store, options, &environment);

    // 2) 配方：前置过滤不可达配方，每个 (recipe, machine, quality, beacon) 仅放种子列，其余进定价组
    let crafters: Vec<_> = store
        .group(PrototypeGroup::Entity)
        .filter(|record| {
            record.component::<CraftingMachineComponent>().is_some()
                && entity_available(store, record, options, &environment)
        })
        .collect();
    for record in store.group(PrototypeGroup::Recipe) {
        let Some(recipe) = record.component::<RecipeComponent>() else {
            continue;
        };
        if !recipe_unlocked(store, accessibility, &record.name) {
            continue;
        }
        if let Some(properties) = &environment.properties
            && !crate::planet::surface_condition_satisfied(
                store,
                &recipe.surface_conditions,
                properties,
            )
        {
            continue;
        }
        let has_item_ingredient = recipe
            .ingredients
            .iter()
            .any(|ingredient| matches!(ingredient, Ingredient::Item(_)));
        let recipe_quality_range = if has_item_ingredient { quality_range } else { 1 };
        let machines = pick_machines(
            crafters.iter().copied(),
            &options.machine_preferences,
            options.alternative_count,
            &major_quality,
            |r| {
                r.component::<CraftingMachineComponent>()
                    .is_some_and(|m| machine_fits_recipe(m, recipe))
            },
            |r| {
                r.component::<CraftingMachineComponent>()
                    .zip(r.component::<EntityComponent>())
                    .map(|(m, e)| {
                        let slots = crate::prototype::effective_module_slots(store, &r.name, &major_quality);
                        crafter_score(m, Some(e), slots)
                    })
                    .unwrap_or(0.0)
            },
        );
        let tech_prod = ctx
            .game
            .recipe_productivity
            .get(&record.name)
            .copied()
            .unwrap_or_default();
        let extra_pol = recipe.emissions_multiplier - 1.0;

        for machine in &machines {
            let Some(machine_record) = store.get(PrototypeGroup::Entity, &machine.id) else {
                continue;
            };
            let Some(machine_component) = machine_record.component::<CraftingMachineComponent>()
            else {
                continue;
            };
            let receiver = machine_component.effect_receiver.as_ref();
            let uses_modules = receiver.is_none_or(|r| r.uses_module_effects);
            let uses_beacons = receiver.is_none_or(|r| r.uses_beacon_effects);
            let base_effect = receiver.and_then(|r| r.base_effect).unwrap_or_default();

            let allowed_modules: Vec<IdWithQuality> = if uses_modules {
                options
                    .enumerate_modules
                    .iter()
                    .filter(|module_name| {
                        store
                            .get(PrototypeGroup::Item, &module_name.id)
                            .and_then(|r| r.component::<ModuleComponent>())
                            .is_some_and(|module| {
                                module_allowed(
                                    module,
                                    &machine_component.allowed_module_categories,
                                    &machine_component.allowed_effects,
                                    Some(recipe),
                                )
                            })
                    })
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            };
            let quality_involved = allowed_modules.iter().any(|m| {
                store
                    .get(PrototypeGroup::Item, &m.id)
                    .and_then(|r| r.component::<ModuleComponent>())
                    .is_some_and(|module| module.effect.quality > 0.0)
            });
            let module_slots =
                crate::prototype::effective_module_slots(store, &machine.id, &machine.quality);
            let raw_combos = cached_combinations(
                &mut templates, allowed_modules.len(), module_slots, quality_involved,
            );
            let mod_effects = precompute_module_effects(store, ctx, &allowed_modules);

            let active_beacons = crate::auto_plan::beacon_variants(store, &beacons, &machine_record.name, Some(recipe), uses_beacons);

            for beacon_cfg in &active_beacons {
                let beacon_only_cfg = ModuleConfig {
                    modules: Vec::new(),
                    beacons: beacon_cfg.clone(),
                };
                let beacon_effect = beacon_only_cfg.get_effect_for(ctx, receiver);

                // 按截断后的有效效应去重，并选出种子（空槽 + 纯单一插件）
                let mut seen: HashSet<(u64, u64, u64, u64, u64)> = HashSet::new();
                let mut deduped: Vec<ComboCandidate> = Vec::new();

                // 每个配方仅放无插件塔空槽 1 列作为初始种子候选，所有插件与插件塔组合均延迟定价；
                // 是否属于反馈回边/纯耗散环而在建表前进一步延迟，交由后续纯图论前向分层决定。
                let mut seed_specs: Vec<(Vec<usize>, usize)> = Vec::new();
                if beacon_cfg.is_empty() {
                    seed_specs.push((vec![0usize; allowed_modules.len()], 1));
                }

                for (counts, dup) in seed_specs {
                    let eff = compute_effective(
                        &mod_effects,
                        &counts,
                        dup,
                        beacon_effect,
                        machine_component.allowed_effects.as_ref(),
                        Some(recipe),
                        tech_prod,
                        extra_pol,
                        base_effect,
                        Some(recipe.maximum_productivity),
                    );
                    if seen.insert(effect_key(&eff)) {
                        deduped.push(ComboCandidate {
                            counts: counts.into(),
                            dup,
                            effective: eff,
                            added: true,
                        });
                    }
                }

                let seed_count = deduped.len();

                // 再放其余混合组合（延迟定价）
                for (counts, dup) in raw_combos {
                    let eff = compute_effective(
                        &mod_effects,
                        counts,
                        *dup,
                        beacon_effect,
                        machine_component.allowed_effects.as_ref(),
                        Some(recipe),
                        tech_prod,
                        extra_pol,
                        base_effect,
                        Some(recipe.maximum_productivity),
                    );
                    if seen.insert(effect_key(&eff)) {
                        deduped.push(ComboCandidate {
                            counts: counts.clone(),
                            dup: *dup,
                            effective: eff,
                            added: false,
                        });
                    }
                }

                for q in 0..recipe_quality_range {
                    raw_full_candidates += raw_combos.len();
                    total_unique_candidates += deduped.len();
                    let q_name = quality_name(ctx, q);

                    // 写入种子列（仅无插件塔时有 1 条空槽种子）
                    let first_seed_idx = seeds.len();
                    for combo in &deduped[..seed_count] {
                        let modules = build_module_vec(&allowed_modules, &combo.counts, combo.dup);
                        seeds.push(Mechanic::Recipe(RecipeMechanic {
                            recipe: IdWithQuality::new(record.name.clone(), q_name.clone()),
                            machine: machine.clone(),
                            module_config: ModuleConfig {
                                modules,
                                beacons: beacon_cfg.clone(),
                            },
                            fuel: None,
                        }));
                    }

                    // 为所有含种子列（便于图论回边延迟退回）或含未加入混合组合的配方建立 PricingGroup；
                    // 最终若某个组所有组合均已留在种子中，会在回边延迟结束后统一裁掉。
                    if seed_count > 0 || deduped.len() > seed_count {
                        let group_idx = groups.len();
                        if seed_count == 1 {
                            recipe_seed_links.push((first_seed_idx, group_idx));
                        }
                        let fast_electric = build_fast_electric_recipe(
                            store,
                            ctx,
                            &record.name,
                            q,
                            recipe,
                            machine,
                            machine_record,
                            machine_component,
                            beacon_cfg,
                        );
                        groups.push(PricingGroup::Recipe(RecipePricingGroup {
                            recipe_id: record.name.clone(),
                            recipe_quality: q,
                            recipe_quality_name: q_name,
                            machine: machine.clone(),
                            beacons: beacon_cfg.clone(),
                            allowed_modules: allowed_modules.clone(),
                            expanded: Vec::new(),
                            combos: deduped.clone(),
                            fast_electric,
                        }));
                    }
                }
            }
        }
    }

    // 3) 采矿：同样只放种子列，混合组合进定价组
    if environment.allows_ground() {
        for record in store.group(PrototypeGroup::Entity) {
            if record.type_ != "resource" {
                continue;
            }
            let Some(resource) = record.component::<ResourceEntityComponent>() else {
                continue;
            };
            if !buildable_on_surface(store, record, &environment) {
                continue;
            }
            let category = if resource.category.is_empty() {
                "basic-solid".to_string()
            } else {
                resource.category.clone()
            };
            let machines = pick_machines(
                store.group(PrototypeGroup::Entity),
                &options.machine_preferences,
                options.alternative_count,
                &major_quality,
                |drill_record| {
                    drill_record
                        .component::<MiningDrillComponent>()
                        .is_some_and(|drill| drill.resource_categories.contains(&category))
                        && entity_available(store, drill_record, options, &environment)
                },
                |drill_record| {
                    drill_record
                        .component::<MiningDrillComponent>()
                        .zip(drill_record.component::<EntityComponent>())
                        .map(|(miner, entity)| {
                            let slots = crate::prototype::effective_module_slots(store, &drill_record.name, &major_quality);
                            miner_score(miner, Some(entity), slots)
                        })
                        .unwrap_or(0.0)
                },
            );
            for machine in machines {
                let Some(drill_record) = store.get(PrototypeGroup::Entity, &machine.id) else {
                    continue;
                };
                let Some(drill) = drill_record.component::<MiningDrillComponent>() else {
                    continue;
                };
                let receiver = drill.effect_receiver.as_ref();
                let uses_modules = receiver.is_none_or(|r| r.uses_module_effects);
                let uses_beacons = receiver.is_none_or(|r| r.uses_beacon_effects);
                let base_effect = receiver.and_then(|r| r.base_effect).unwrap_or_default();
                let extra_prod = if drill.uses_force_mining_productivity_bonus {
                    ctx.game.mining_productivity
                } else {
                    0.0
                };

                let allowed_modules: Vec<IdWithQuality> = if uses_modules {
                    options
                        .enumerate_modules
                        .iter()
                        .filter(|module_name| {
                            store
                                .get(PrototypeGroup::Item, &module_name.id)
                                .and_then(|r| r.component::<ModuleComponent>())
                                .is_some_and(|module| {
                                    module_allowed(
                                        module,
                                        &drill.allowed_module_categories,
                                        &drill.allowed_effects,
                                        None,
                                    )
                                })
                        })
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                let quality_involved = allowed_modules.iter().any(|m| {
                    store
                        .get(PrototypeGroup::Item, &m.id)
                        .and_then(|r| r.component::<ModuleComponent>())
                        .is_some_and(|module| module.effect.quality > 0.0)
                });
                let module_slots =
                    crate::prototype::effective_module_slots(store, &machine.id, &machine.quality);
                let raw_combos = cached_combinations(
                    &mut templates, allowed_modules.len(), module_slots, quality_involved,
                );
                let mod_effects = precompute_module_effects(store, ctx, &allowed_modules);

                let active_beacons = crate::auto_plan::beacon_variants(store, &beacons, &drill_record.name, None, uses_beacons);

                for beacon_cfg in &active_beacons {
                    let beacon_effect = ModuleConfig {
                        modules: Vec::new(),
                        beacons: beacon_cfg.clone(),
                    }
                    .get_effect_for(ctx, receiver);

                    let mut seen: HashSet<(u64, u64, u64, u64, u64)> = HashSet::new();
                    let mut deduped: Vec<ComboCandidate> = Vec::new();

                    let mut seed_specs: Vec<(Vec<usize>, usize)> = Vec::new();
                    if beacon_cfg.is_empty() {
                        seed_specs.push((vec![0usize; allowed_modules.len()], 1));
                    }

                    for (counts, dup) in seed_specs {
                        let eff = compute_effective(
                            &mod_effects,
                            &counts,
                            dup,
                            beacon_effect,
                            drill.allowed_effects.as_ref(),
                            None,
                            extra_prod,
                            0.0,
                            base_effect,
                            None,
                        );
                        if seen.insert(effect_key(&eff)) {
                            deduped.push(ComboCandidate {
                                counts: counts.into(),
                                dup,
                                effective: eff,
                                added: true,
                            });
                        }
                    }

                    let seed_count = deduped.len();
                    for (counts, dup) in raw_combos {
                        let eff = compute_effective(
                            &mod_effects,
                            counts,
                            *dup,
                            beacon_effect,
                            drill.allowed_effects.as_ref(),
                            None,
                            extra_prod,
                            0.0,
                            base_effect,
                            None,
                        );
                        if seen.insert(effect_key(&eff)) {
                            deduped.push(ComboCandidate {
                                counts: counts.clone(),
                                dup: *dup,
                                effective: eff,
                                added: false,
                            });
                        }
                    }

                    raw_full_candidates += raw_combos.len();
                    total_unique_candidates += deduped.len();

                    for combo in &deduped[..seed_count] {
                        let modules = build_module_vec(&allowed_modules, &combo.counts, combo.dup);
                        seeds.push(Mechanic::Mining(MiningMechanic {
                            resource: record.name.clone(),
                            machine: machine.clone(),
                            module_config: ModuleConfig {
                                modules,
                                beacons: beacon_cfg.clone(),
                            },
                            fuel: None,
                        }));
                    }

                    if deduped.len() > seed_count {
                        groups.push(PricingGroup::Mining(MiningPricingGroup {
                            resource: record.name.clone(),
                            machine: machine.clone(),
                            beacons: beacon_cfg.clone(),
                            allowed_modules: allowed_modules.clone(),
                            expanded: Vec::new(),
                            combos: deduped,
                        }));
                    }
                }
            }
        }
    }

    (
        seeds,
        groups,
        recipe_seed_links,
        raw_full_candidates,
        total_unique_candidates,
    )
}

fn separate_item_flows(inputs: &[(DualVar, f64)], outputs: &[RecipeItemOut]) -> bool {
    outputs.iter().all(|out| {
        out.base >= 0.0
            && out.prod >= 0.0
            && !inputs
                .iter()
                .any(|(input, _)| out.dual_vars.contains(input))
    })
}

/// 对单个配方定价组执行纯标量检验数扫描，返回最负检验数的 `(combo_idx, reduced_cost)`。
fn price_recipe_group(
    group: &RecipePricingGroup,
    fast: &FastElectricRecipe,
    ctx: &Context,
    duals: &AIndexMap<DualVar, f64>,
    phase1_zero_cost: bool,
    item_penalty:f64,
    tol: f64,
) -> Option<(usize, f64)> {
    let pi_elec = duals.get(&DualVar::Electricity).copied().unwrap_or(0.0);
    let pi_heat = duals.get(&DualVar::Heat).copied().unwrap_or(0.0);

    let c0 = if phase1_zero_cost {
        0.0
    } else {
        fast.fixed_cost
    } + pi_heat * fast.heating_watts
        + pi_elec * fast.beacon_watts;

    let mut v_in = 0.0;
    for (var, amt) in &fast.ingredients {
        v_in += duals.get(var).copied().unwrap_or(0.0) * amt;
        if matches!(var,DualVar::Item(_)){
            v_in += item_penalty * amt;
        }
    }

    let mut v_const_base = 0.0;
    let mut v_const_prod = 0.0;
    for (var, base, prod) in &fast.fluid_outputs {
        if let Some(&pi) = duals.get(var) {
            v_const_base += pi * base;
            v_const_prod += pi * prod;
        }
    }
    if let Some((var, per_craft)) = &fast.rocket_silo_output
        && let Some(&pi) = duals.get(var)
    {
        v_const_base += pi * per_craft;
        v_const_prod += pi * per_craft;
    }

    // 产出没有影子价格且投入、电力与固定费用均非负：整组不可能改善目标。
    if c0 >= 0.0
        && pi_elec * fast.base_energy_watts >= 0.0
        && fast.base_rate >= 0.0
        && v_in >= 0.0
        && v_const_base == 0.0
        && v_const_prod == 0.0
        && fast.item_outputs.iter().all(|out| {
            out.dual_vars
                .iter()
                .all(|var| duals.get(var).copied().unwrap_or(0.0) == 0.0)
        })
    {
        return None;
    }
    let q_limit = quality_limit(ctx);
    let item_dual_tables: Vec<_> = fast
        .item_outputs
        .iter()
        .map(|out| {
            let table: Vec<_> = out
                .dual_vars
                .iter()
                .map(|var| duals.get(var).copied().unwrap_or(0.0) - item_penalty)
                .collect();
            (out.base, out.prod, out.affected_by_quality, table)
        })
        .collect();

    // 按标量 q 缓存 (v_base, v_prod)
    let mut q_cache: Vec<(u64, f64, f64)> = Vec::new();
    let mut best: Option<(usize, f64)> = None;
    let threshold = -tol * (1.0 + c0.abs());

    for (idx, combo) in group.combos.iter().enumerate() {
        if combo.added {
            continue;
        }
        let eff = &combo.effective;
        let q_bits = norm_f64_bits(eff.quality);
        let (v_base, v_prod) = if let Some(&(_, vb, vp)) = q_cache.iter().find(|&&(k, _, _)| k == q_bits) {
            (vb, vp)
        } else {
            let mut vb = v_const_base;
            let mut vp = v_const_prod;
            if !item_dual_tables.is_empty() {
                let dist = calc_quality_distribution(ctx, eff.quality, group.recipe_quality, q_limit);
                for (base, prod, affected, table) in &item_dual_tables {
                    let expected_pi = if !*affected {
                        table.first().copied().unwrap_or(0.0)
                    } else {
                        dist.iter()
                            .zip(table.iter())
                            .map(|(&prob, &pi)| prob * pi)
                            .sum()
                    };
                    vb += base * expected_pi;
                    vp += prod * expected_pi;
                }
            }
            q_cache.push((q_bits, vb, vp));
            (vb, vp)
        };

        let scale = fast.base_rate * (1.0 + eff.speed).max(0.0);
        let energy_term = pi_elec * fast.base_energy_watts * (1.0 + eff.consumption);
        let out_term = scale * (v_base + eff.productivity * v_prod);
        let in_term = scale * v_in;
        let rc = c0 + energy_term - (out_term - in_term);
        let local_scale = 1.0 + c0.abs() + energy_term.abs() + out_term.abs() + in_term.abs();
        let local_threshold = (-tol * local_scale).min(threshold);

        if rc < local_threshold {
            let norm_rc = rc / local_scale;
            if best.is_none_or(|(_, best_rc)| norm_rc < best_rc) {
                best = Some((idx, norm_rc));
            }
        }
    }
    best
}

// The game state and costs are fixed during a planning run. Allocate
// after pruning, when only the added flags can change. Share one budget
// across locations, and expand overflow candidates normally.
const MAX_PRICING_SLOTS: usize = 16_384;
type PricingSlot = std::sync::OnceLock<Option<(metatorio_core::Flow, f64)>>;
fn reserve_pricing_slots<'a>(groups: impl Iterator<Item = &'a mut PricingGroup>, penalty: f64) {
    let mut remaining = MAX_PRICING_SLOTS;
    for group in groups {
        let (slots, len) = match group {
            PricingGroup::Recipe(rg) => {
                if rg.fast_electric.as_ref().is_some_and(|fast| {
                    penalty <= 0.0 || separate_item_flows(&fast.ingredients, &fast.item_outputs)
                }) {
                    continue;
                }
                (&mut rg.expanded, rg.combos.len())
            }
            PricingGroup::Mining(mg) => (&mut mg.expanded, mg.combos.len()),
        };
        let count = remaining.min(len);
        slots.resize_with(count, Default::default);
        remaining -= count;
        if remaining == 0 {
            break;
        }
    }
}

fn price_via_expand(
    group: &PricingGroup,
    combos: &[ComboCandidate],
    ctx: &Context,
    costs: &crate::document::OrbitalTransportCosts,
    duals: &AIndexMap<DualVar, f64>,
    phase1_zero_cost: bool,
    tol: f64,
) -> Option<(usize, f64)> {
    let slots = match group {
        PricingGroup::Recipe(rg) => &rg.expanded,
        PricingGroup::Mining(mg) => &mg.expanded,
    };
    let mut best: Option<(usize, f64)> = None;
    for (idx, combo) in combos.iter().enumerate() {
        if combo.added {
            continue;
        }
        let expand = || {
            let mech = group.materialize(idx);
            let exp = metatorio_core::expand::expand([(0usize, &mech)], ctx);
            let var = exp.variables.into_iter().next()?;
            let cost = var.cost + crate::solve::recipe_item_flow_penalty(&mech, &var.flow, costs);
            Some((var.flow, cost))
        };
        let overflow;
        let column = if let Some(slot) = slots.get(idx) {
            slot.get_or_init(expand)
        } else {
            overflow = expand();
            &overflow
        };
        let Some((flow, full_cost)) = column else {
            continue;
        };
        let cost = if phase1_zero_cost { 0.0 } else { *full_cost };
        let mut dot = 0.0;
        let mut abs_dot = 0.0;
        for (k, &v) in flow {
            if let Some(&pi) = duals.get(k) {
                let term = pi * v;
                dot += term;
                abs_dot += term.abs();
            }
        }
        let rc = cost - dot;
        let local_scale = 1.0 + cost.abs() + abs_dot;
        let threshold = -tol * local_scale;
        if rc < threshold {
            let norm_rc = rc / local_scale;
            if best.is_none_or(|(_, best_rc)| norm_rc < best_rc) {
                best = Some((idx, norm_rc));
            }
        }
    }
    best
}

/// 提取定价组在所有插件组合下可能消耗与产出的 `DualVar` 精确超集（含品质升级与插件塔耗电/供热）。
fn pricing_group_io(group: &PricingGroup, ctx: &Context) -> (Vec<DualVar>, Vec<DualVar>) {
    let q_lim = quality_limit(ctx);
    match group {
        PricingGroup::Recipe(rg) => {
            let has_quality = rg.combos.iter().any(|c| c.effective.quality > 0.0);
            if let Some(fast) = &rg.fast_electric {
                let mut inputs = Vec::with_capacity(fast.ingredients.len() + 2);
                for (var, _) in &fast.ingredients {
                    inputs.push(var.clone());
                }
                if fast.base_energy_watts > 0.0 || fast.beacon_watts > 0.0 {
                    inputs.push(DualVar::Electricity);
                }
                if fast.heating_watts > 0.0 {
                    inputs.push(DualVar::Heat);
                }

                let mut outputs = Vec::with_capacity(fast.item_outputs.len() * 2 + fast.fluid_outputs.len() + 1);
                for out in &fast.item_outputs {
                    if !out.affected_by_quality {
                        if let Some(v) = out.dual_vars.first() {
                            outputs.push(v.clone());
                        }
                    } else if has_quality {
                        let end = q_lim.min(out.dual_vars.len().saturating_sub(1));
                        for v in &out.dual_vars[rg.recipe_quality.min(end)..=end] {
                            outputs.push(v.clone());
                        }
                    } else if let Some(v) = out.dual_vars.get(rg.recipe_quality) {
                        outputs.push(v.clone());
                    }
                }
                for (var, _, _) in &fast.fluid_outputs {
                    outputs.push(var.clone());
                }
                if let Some((var, _)) = &fast.rocket_silo_output {
                    outputs.push(var.clone());
                }
                (inputs, outputs)
            } else {
                let mech = group.materialize(0);
                let exp = metatorio_core::expand::expand([(0usize, &mech)], ctx);
                let mut inputs = Vec::new();
                let mut outputs = Vec::new();
                for var in exp.variables {
                    for (k, v) in var.flow {
                        if v < 0.0 {
                            inputs.push(k);
                        } else if v > 0.0 {
                            if has_quality
                                && let DualVar::Item(ref id) = k
                            {
                                let start = quality_level(ctx, &id.quality);
                                for q in start..=q_lim {
                                    outputs.push(DualVar::Item(IdWithQuality::new(
                                        &id.id,
                                        quality_name(ctx, q),
                                    )));
                                }
                            } else {
                                outputs.push(k);
                            }
                        }
                    }
                }
                if !rg.beacons.is_empty() {
                    inputs.push(DualVar::Electricity);
                    if ctx.game.entities_require_heating {
                        inputs.push(DualVar::Heat);
                    }
                }
                (inputs, outputs)
            }
        }
        PricingGroup::Mining(mg) => {
            let has_quality = mg.combos.iter().any(|c| c.effective.quality > 0.0);
            let mech = group.materialize(0);
            let exp = metatorio_core::expand::expand([(0usize, &mech)], ctx);
            let mut inputs = Vec::new();
            let mut outputs = Vec::new();
            for var in exp.variables {
                for (k, v) in var.flow {
                    if v < 0.0 {
                        inputs.push(k);
                    } else if v > 0.0 {
                        if has_quality
                            && let DualVar::Item(ref id) = k
                        {
                            let start = quality_level(ctx, &id.quality);
                            for q in start..=q_lim {
                                outputs.push(DualVar::Item(IdWithQuality::new(
                                    &id.id,
                                    quality_name(ctx, q),
                                )));
                            }
                        } else {
                            outputs.push(k);
                        }
                    }
                }
            }
            if !mg.beacons.is_empty() {
                inputs.push(DualVar::Electricity);
                if ctx.game.entities_require_heating {
                    inputs.push(DualVar::Heat);
                }
            }
            (inputs, outputs)
        }
    }
}

#[derive(Clone, Copy)]
enum ConeProducer {
    Seed(usize),
    Group(usize),
}

/// 当 `!strict_sink` 且所有成本非负、无固定变量时，计算目标的精确后向依赖锥：
/// 任何既不产出锥内流、也不消耗目标流的列与定价组在任意最优解中均可安全置零。
fn prune_single_factory_backward_cone(
    seed_problem: &mut SolverData<DualVar, ExpandedVarId>,
    groups: &mut Vec<PricingGroup>,
    ctx: &Context,
) -> Option<metatorio_solver::AIndexSet<DualVar>> {
    if seed_problem.strict_sink || seed_problem.target.is_empty() {
        return None;
    }
    if seed_problem
        .flows
        .values()
        .any(|s| s.cost < 0.0 || !s.cost.is_finite() || s.fixed.is_some())
        || seed_problem.sources.values().any(|&c| c < 0.0 || !c.is_finite())
        || seed_problem.sinks.values().any(|&c| c < 0.0 || !c.is_finite())
    {
        return None;
    }

    let mut target_items: metatorio_solver::AIndexSet<DualVar> = Default::default();
    for target in &seed_problem.target {
        for (item, &coef) in &target.coefficients {
            if coef != 0.0 && !seed_problem.unconstrained.contains(item) {
                target_items.insert(item.clone());
            }
        }
    }
    if target_items.is_empty() {
        return None;
    }

    let num_seeds = seed_problem.flows.len();
    let num_groups = groups.len();
    let mut seed_inputs: Vec<Vec<DualVar>> = Vec::with_capacity(num_seeds);
    let mut producers_by_flow: AIndexMap<DualVar, Vec<ConeProducer>> = Default::default();

    for (s_idx, (_, spec)) in seed_problem.flows.iter().enumerate() {
        let mut ins = Vec::new();
        for (item, &coef) in &spec.coefficients {
            if coef == 0.0 || seed_problem.unconstrained.contains(item) {
                continue;
            }
            if coef < 0.0 {
                ins.push(item.clone());
                if target_items.contains(item) {
                    producers_by_flow
                        .entry(item.clone())
                        .or_default()
                        .push(ConeProducer::Seed(s_idx));
                }
            } else {
                producers_by_flow
                    .entry(item.clone())
                    .or_default()
                    .push(ConeProducer::Seed(s_idx));
            }
        }
        seed_inputs.push(ins);
    }

    let mut group_inputs: Vec<Vec<DualVar>> = Vec::with_capacity(num_groups);
    for (g_idx, group) in groups.iter().enumerate() {
        let (ins, outs) = pricing_group_io(group, ctx);
        for out in outs {
            if !seed_problem.unconstrained.contains(&out) {
                producers_by_flow
                    .entry(out)
                    .or_default()
                    .push(ConeProducer::Group(g_idx));
            }
        }
        for inp in &ins {
            if target_items.contains(inp) {
                producers_by_flow
                    .entry(inp.clone())
                    .or_default()
                    .push(ConeProducer::Group(g_idx));
            }
        }
        group_inputs.push(ins);
    }

    let mut useful: metatorio_solver::AIndexSet<DualVar> = Default::default();
    let mut queue: VecDeque<DualVar> = VecDeque::new();
    for item in &target_items {
        if useful.insert(item.clone()) {
            queue.push_back(item.clone());
        }
    }

    let mut keep_seed = vec![false; num_seeds];
    let mut keep_group = vec![false; num_groups];

    while let Some(flow) = queue.pop_front() {
        if let Some(producers) = producers_by_flow.get(&flow) {
            for &prod in producers {
                match prod {
                    ConeProducer::Seed(s_idx) => {
                        if !keep_seed[s_idx] {
                            keep_seed[s_idx] = true;
                            for inp in &seed_inputs[s_idx] {
                                if useful.insert(inp.clone()) {
                                    queue.push_back(inp.clone());
                                }
                            }
                        }
                    }
                    ConeProducer::Group(g_idx) => {
                        if !keep_group[g_idx] {
                            keep_group[g_idx] = true;
                            for inp in &group_inputs[g_idx] {
                                if !seed_problem.unconstrained.contains(inp)
                                    && useful.insert(inp.clone())
                                {
                                    queue.push_back(inp.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let old_flows = std::mem::take(&mut seed_problem.flows);
    seed_problem.flows = old_flows
        .into_iter()
        .enumerate()
        .filter_map(|(idx, entry)| keep_seed[idx].then_some(entry))
        .collect();
    seed_problem.sources.retain(|k, _| useful.contains(k));
    seed_problem.sinks.retain(|k, _| target_items.contains(k));

    let mut g_idx = 0usize;
    groups.retain(|_| {
        let keep = keep_group[g_idx];
        g_idx += 1;
        keep
    });

    Some(useful)
}

/// 跨模组通用的物质节点键（剥离品质与流体温度区间），用于从外部源出发的前向深度分层。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum MaterialKey {
    Item(String),
    Fluid(String),
    Entity(String),
}

fn material_key(var: &DualVar) -> Option<MaterialKey> {
    match var {
        DualVar::Item(id) => Some(MaterialKey::Item(id.id.clone())),
        DualVar::Fluid { name, .. } => Some(MaterialKey::Fluid(name.clone())),
        DualVar::Entity(id) => Some(MaterialKey::Entity(id.id.clone())),
        _ => None,
    }
}

/// 在压缩后的物质超图上执行前向源分层，返回每个可达节点从天然源出发的最短合成深度。
///
/// `transfer_edges` 为宇宙场景提供跨地点物品运送边（`Planet -> Space` 火箭发射与
/// `Space -> Planet` 轨道投送各计 1 跳；流体不参与跨星运输，保持地点局部性）。
fn compute_forward_depths<K>(
    roots: impl IntoIterator<Item = K>,
    raw_edges: Vec<(Vec<K>, Vec<K>)>,
    transfer_edges: &[(K, Vec<K>, bool, bool)],
) -> AIndexMap<K, usize>
where
    K: Eq + std::hash::Hash + Clone,
{
    let mut nodes: metatorio_solver::AIndexSet<K> = Default::default();
    let mut intern = |k: K| -> usize { nodes.insert_full(k).0 };

    let root_ids: Vec<usize> = roots.into_iter().map(&mut intern).collect();
    let mut edges: Vec<(Vec<usize>, Vec<usize>)> = Vec::with_capacity(raw_edges.len());
    for (ins, outs) in raw_edges {
        if outs.is_empty() {
            continue;
        }
        let in_ids: Vec<usize> = ins.into_iter().map(&mut intern).collect();
        let out_ids: Vec<usize> = outs.into_iter().map(&mut intern).collect();
        edges.push((in_ids, out_ids));
    }
    let transfers: Vec<(usize, Vec<usize>, bool, bool)> = transfer_edges
        .iter()
        .map(|(space, planets, can_export, can_drop)| {
            let s_id = intern(space.clone());
            let p_ids = planets.iter().cloned().map(&mut intern).collect();
            (s_id, p_ids, *can_export, *can_drop)
        })
        .collect();

    let mut depth = vec![usize::MAX; nodes.len()];
    for r in root_ids {
        depth[r] = 0;
    }

    loop {
        let mut changed = false;
        for (ins, outs) in &edges {
            let mut max_in = 0usize;
            let mut reachable = true;
            for &u in ins {
                let d = depth[u];
                if d == usize::MAX {
                    reachable = false;
                    break;
                }
                if d > max_in {
                    max_in = d;
                }
            }
            if !reachable {
                continue;
            }
            let cand = max_in + 1;
            for &w in outs {
                if cand < depth[w] {
                    depth[w] = cand;
                    changed = true;
                }
            }
        }
        for (space, planets, can_export, can_drop) in &transfers {
            if *can_export {
                let mut best = depth[*space];
                for &p in planets {
                    let cand = depth[p].saturating_add(1);
                    if cand < best {
                        best = cand;
                    }
                }
                if best < depth[*space] {
                    depth[*space] = best;
                    changed = true;
                }
            }
            if *can_drop && depth[*space] < usize::MAX {
                let cand = depth[*space].saturating_add(1);
                for &p in planets {
                    if cand < depth[p] {
                        depth[p] = cand;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    nodes
        .into_iter()
        .zip(depth)
        .filter(|&(_, d)| d < usize::MAX)
        .collect()
}

/// 纯图论回边与纯耗散空槽判据（零配方名/类别名依赖，适用于任意 Mod）：
/// 1. 在 `!strict_sink` 且不消耗目标流的前提下，净流没有任何受约束正产出（如自回收 `X -> 0.25 X`
///    净流为 `-0.75 X`，或任意销毁/粉碎配方）的空槽列，在初始种子中严格无益，延迟至定价组；
/// 2. 所有受约束正产出均为物质流，输入与产出均具有限前向深度，且所有产出深度严格浅于最大输入深度
///   （`max_out < max_in`），说明该配方是反馈回边（拆解/回收/反装桶/废料回用等），延迟至定价组。
fn is_back_edge_seed_flow<I, F>(
    coefficients: &metatorio_solver::Flow<I>,
    unconstrained: &metatorio_solver::AIndexSet<I>,
    target_items: &metatorio_solver::AIndexSet<I>,
    strict_sink: bool,
    mut mat_depth: F,
) -> bool
where
    I: metatorio_solver::ItemIdent,
    F: FnMut(&I) -> (bool, Option<usize>),
{
    let mut has_any_positive = false;
    let mut has_non_material_positive = false;
    let mut consumes_target = false;
    let mut mat_in_count = 0usize;
    let mut mat_out_count = 0usize;
    let mut max_in = 0usize;
    let mut max_out = 0usize;
    let mut any_in_inf = false;
    let mut any_out_inf = false;

    for (item, &coef) in coefficients {
        if coef == 0.0 || unconstrained.contains(item) {
            continue;
        }
        let (is_mat, depth) = mat_depth(item);
        if coef > 0.0 {
            has_any_positive = true;
            if is_mat {
                mat_out_count += 1;
                match depth {
                    Some(d) => max_out = max_out.max(d),
                    None => any_out_inf = true,
                }
            } else {
                has_non_material_positive = true;
            }
        } else {
            if target_items.contains(item) {
                consumes_target = true;
            }
            if is_mat {
                mat_in_count += 1;
                match depth {
                    Some(d) => max_in = max_in.max(d),
                    None => any_in_inf = true,
                }
            }
        }
    }

    if !has_any_positive && !strict_sink && !consumes_target {
        return true;
    }
    !has_non_material_positive
        && mat_in_count > 0
        && mat_out_count > 0
        && !any_in_inf
        && !any_out_inf
        && max_out < max_in
}

/// 单工厂前向分层回边延迟：将满足回边/纯耗散判据的空槽配方种子从 `seed_problem.flows` 移出，
/// 并在对应 `PricingGroup` 中将其空槽组合标记为 `added = false` 交由列生成按需拉入。
fn defer_single_factory_back_edges(
    seed_problem: &mut SolverData<DualVar, ExpandedVarId>,
    groups: &mut Vec<PricingGroup>,
    active_mechanics: &[Mechanic],
    recipe_seed_links: &[(usize, usize)],
) {
    if !seed_problem.strict_source {
        groups.retain(|g| g.has_pending_combos());
        return;
    }

    let mut target_items: metatorio_solver::AIndexSet<DualVar> = Default::default();
    for target in &seed_problem.target {
        for (item, &coef) in &target.coefficients {
            if coef != 0.0 && !seed_problem.unconstrained.contains(item) {
                target_items.insert(item.clone());
            }
        }
    }

    let mut roots: Vec<MaterialKey> = seed_problem
        .sources
        .keys()
        .filter_map(material_key)
        .collect();
    // 农作物种植（Plant）在无外部种子源时形成自繁殖生物源，把其产出视为根以识别农产物回收回边。
    for (var_id, spec) in &seed_problem.flows {
        if let ExpandedVarId::Mechanic(mid) = var_id
            && let Some(Mechanic::Plant(_)) = active_mechanics.get(mid.0 as usize)
        {
            for (item, &coef) in &spec.coefficients {
                if coef > 0.0
                    && let Some(mk) = material_key(item)
                {
                    roots.push(mk);
                }
            }
        }
    }

    let mut seen_edges: HashSet<(Vec<MaterialKey>, Vec<MaterialKey>)> = HashSet::new();
    let mut raw_edges: Vec<(Vec<MaterialKey>, Vec<MaterialKey>)> = Vec::new();
    for spec in seed_problem.flows.values() {
        let mut ins = Vec::new();
        let mut outs = Vec::new();
        for (item, &coef) in &spec.coefficients {
            if coef == 0.0 || seed_problem.unconstrained.contains(item) {
                continue;
            }
            if let Some(mk) = material_key(item) {
                if coef < 0.0 {
                    if !ins.contains(&mk) {
                        ins.push(mk);
                    }
                } else if !outs.contains(&mk) {
                    outs.push(mk);
                }
            }
        }
        if !outs.is_empty() && seen_edges.insert((ins.clone(), outs.clone())) {
            raw_edges.push((ins, outs));
        }
    }

    let depths = compute_forward_depths(roots, raw_edges, &[]);
    let mut deferred_vars: HashSet<ExpandedVarId> = HashSet::new();
    for &(seed_idx, group_idx) in recipe_seed_links {
        let var_id = ExpandedVarId::Mechanic(MechanicId(seed_idx as u64));
        let should_defer = seed_problem.flows.get(&var_id).is_some_and(|spec| {
            is_back_edge_seed_flow(
                &spec.coefficients,
                &seed_problem.unconstrained,
                &target_items,
                seed_problem.strict_sink,
                |item| match material_key(item) {
                    Some(mk) => (true, depths.get(&mk).copied()),
                    None => (false, None),
                },
            )
        });
        if should_defer {
            deferred_vars.insert(var_id);
            if let PricingGroup::Recipe(rg) = &mut groups[group_idx]
                && let Some(first) = rg.combos.first_mut()
            {
                first.added = false;
            }
        }
    }
    let deferred = deferred_vars.len();
    if !deferred_vars.is_empty() {
        seed_problem.flows.retain(|k, _| !deferred_vars.contains(k));
    }
    groups.retain(|g| g.has_pending_combos());
    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
        eprintln!(
            "[SINGLE-BACKEDGE] deferred={deferred}, remaining_flows={}, pending_groups={}",
            seed_problem.flows.len(),
            groups.len()
        );
    }
}

fn price_all_groups(
    groups: &[PricingGroup],
    ctx: &Context,
    costs: &crate::document::OrbitalTransportCosts,
    duals: &AIndexMap<DualVar, f64>,
    phase1_zero_cost: bool,
    tol: f64,
) -> Vec<(usize, usize, f64)> {
    // For disjoint item inputs/outputs, sum |net flow| is linear. Charge
    // inputs and discount outputs, including qualities with zero dual.
    // Catalysts and other returns need the exact net flow after expansion.
    let penalty = if phase1_zero_cost || costs.item_flow_penalty_per_sec <= 0.0 {
        0.0
    } else {
        costs.item_flow_penalty_per_sec
    };
    // 组间独立定价，按原枚举顺序收集，让并行调度不影响加列顺序。
    groups
        .par_iter()
        .with_min_len(64)
        .enumerate()
        .filter_map(|(idx, group)| {
            let hit = match group {
                PricingGroup::Recipe(rg) => match &rg.fast_electric {
                    Some(fast)
                        if penalty == 0.0
                            || separate_item_flows(&fast.ingredients, &fast.item_outputs) =>
                    {
                        price_recipe_group(rg, fast, ctx, duals, phase1_zero_cost, penalty, tol)
                    }
                    _ => price_via_expand(
                        group,
                        &rg.combos,
                        ctx,
                        costs,
                        duals,
                        phase1_zero_cost,
                        tol,
                    ),
                },
                PricingGroup::Mining(mg) => {
                    price_via_expand(group, &mg.combos, ctx, costs, duals, phase1_zero_cost, tol)
                }
            };
            hit.map(|(combo, rc)| (idx, combo, rc))
        })
        .collect()
}

/// 运行基于 HiGHS 延迟列生成的单工厂自动规划，返回 `(选中机制, 最优成本, 统计信息)`。
pub fn solve_autoplan_column_gen(
    store: &PrototypeStore,
    ctx: &Context,
    options: &EnumerateOptions,
    costs: &crate::document::OrbitalTransportCosts,
    accessibility: &Accessibility,
    build_seed_problem: impl FnOnce(&[Mechanic]) -> SolverData<DualVar, ExpandedVarId>,
    extra_seed_mechanics: &[Mechanic],
    mut on_solving: impl FnMut(usize, usize),
) -> Result<(Vec<Mechanic>, f64, ColumnGenStats), (String, Vec<DualVar>)> {
    let t_enum = Instant::now();
    let (
        mut active_mechanics,
        mut groups,
        recipe_seed_links,
        raw_full_candidates,
        total_unique_candidates,
    ) = enumerate_seed_and_groups(store, ctx, options, accessibility);
    if !extra_seed_mechanics.is_empty() {
        active_mechanics.extend(extra_seed_mechanics.iter().cloned());
    }
    let enumerate_ms = t_enum.elapsed().as_secs_f64() * 1000.0;

    if active_mechanics.is_empty() {
        return Err(("没有可枚举的机制候选".to_string(), Vec::new()));
    }

    let mut seed_problem = build_seed_problem(&active_mechanics);
    defer_single_factory_back_edges(
        &mut seed_problem,
        &mut groups,
        &active_mechanics,
        &recipe_seed_links,
    );
    let seed_candidates = seed_problem.flows.len();
    let useful_rows = prune_single_factory_backward_cone(&mut seed_problem, &mut groups, ctx);
    reserve_pricing_slots(groups.iter_mut(), costs.item_flow_penalty_per_sec);
    let mut master =
        HighsColumnGenMaster::from_seed_with_useful_rows(&seed_problem, useful_rows)
            .map_err(|e| (format!("初始化列生成主问题失败: {e:?}"), Vec::new()))?;
    drop(seed_problem);
    master.use_primal_reoptimization();
    on_solving(master.num_cols(), master.num_rows());

    let mut stats = ColumnGenStats {
        seed_candidates,
        total_unique_candidates,
        raw_full_candidates,
        enumerate_ms,
        ..ColumnGenStats::default()
    };

    const MAX_PHASE1_ROUNDS: usize = 30;
    const MAX_PHASE2_ROUNDS: usize = 64;
    const PRICING_TOL: f64 = 1e-7;

    let add_winners = |winners: Vec<(usize, usize, f64)>,
                       groups: &mut [PricingGroup],
                       active_mechanics: &mut Vec<Mechanic>,
                       master: &mut HighsColumnGenMaster<DualVar, ExpandedVarId>|
     -> usize {
        let mut added = 0usize;
        for (g_idx, c_idx, _rc) in winners {
            let group = &mut groups[g_idx];
            match group {
                PricingGroup::Recipe(rg) => rg.combos[c_idx].added = true,
                PricingGroup::Mining(mg) => mg.combos[c_idx].added = true,
            }
            let mech = group.materialize(c_idx);
            let exp = metatorio_core::expand::expand([(0usize, &mech)], ctx);
            let Some(var) = exp.variables.into_iter().next() else {
                continue;
            };
            let penalty = crate::solve::recipe_item_flow_penalty(&mech, &var.flow, costs);
            let new_idx = active_mechanics.len() as u64;
            active_mechanics.push(mech);
            master.add_flow(ExpandedVarId::Mechanic(MechanicId(new_idx)), var.flow, var.cost + penalty);
            added += 1;
        }
        added
    };

    // 1) 先试探 Phase II；仅在初始种子集不可行时启动 Phase I（Farkas 定价）
    for _ in 0..MAX_PHASE2_ROUNDS {
        let t_solve = Instant::now();
        let state = master
            .solve_phase2_sparse()
            .map_err(|e| (format!("列生成 Phase II 求解失败: {e:?}"), Vec::new()))?;
        stats.master_solve_ms += t_solve.elapsed().as_secs_f64() * 1000.0;

        match state {
            MasterSolveState::Infeasible => {
                // 切入 Phase I 恢复可行性
                let mut recovered = false;
                for _ in 0..MAX_PHASE1_ROUNDS {
                    stats.phase1_rounds += 1;
                    let t_p1 = Instant::now();
                    let p1 = master
                        .solve_phase1()
                        .map_err(|e| (format!("列生成 Phase I 求解失败: {e:?}"), Vec::new()))?;
                    stats.master_solve_ms += t_p1.elapsed().as_secs_f64() * 1000.0;

                    if p1.artificial_sum <= 1e-8 {
                        recovered = true;
                        break;
                    }
                    let t_price = Instant::now();
                    let winners =
                        price_all_groups(&groups, ctx, costs, &p1.effective_duals, true, PRICING_TOL);
                    stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.0;

                    if winners.is_empty() {
                        let no_provider: Vec<DualVar> = p1
                            .effective_duals
                            .iter()
                            .filter(|&(_, &y)| y > 1e-6)
                            .map(|(item, _)| item.clone())
                            .collect();
                        return Err((
                            if no_provider.is_empty() {
                            "无可行解（Phase I 列生成已证明完整组合空间不可行）".to_string()
                        } else {
                            {
                            let names: Vec<String> = no_provider
                                .iter()
                                .take(5)
                                .map(|d| match d {
                                    DualVar::Item(id) | DualVar::Entity(id) => id.id.clone(),
                                    DualVar::Fluid { name, .. } => name.clone(),
                                    DualVar::VirtualScience(name) => name.clone(),
                                    DualVar::Electricity => "电力".to_string(),
                                    DualVar::Heat => "热量".to_string(),
                                    DualVar::HeatAt { temperature } => format!("热量 ≥ {} °C", temperature.0),
                                    DualVar::HeatSupply => "外供热量".to_string(),
                                    _ => "上游流".to_string(),
                                })
                                .collect();
                            format!("无可行解（无供给：{}）", names.join("、"))
                        }
                        },
                            no_provider,
                        ));
                    }
                    stats.added_columns +=
                        add_winners(winners, &mut groups, &mut active_mechanics, &mut master);
                }
                if !recovered {
                    return Err(("无可行解（Phase I 达到轮数上限仍未可行）".to_string(), Vec::new()));
                }
                // Phase I 成功恢复可行性，进入下一轮 Phase II
                continue;
            }
            MasterSolveState::Unbounded => {
                return Err(("求解无界（目标可无限增大）".to_string(), Vec::new()));
            }
            MasterSolveState::Optimal {
                cost,
                primal_flows,
                effective_duals,
                num_cols,
                num_rows,
            } => {
                stats.phase2_rounds += 1;
                stats.final_cols = num_cols;
                stats.final_rows = num_rows;

                let t_price = Instant::now();
                let winners =
                    price_all_groups(&groups, ctx, costs, &effective_duals, false, PRICING_TOL);
                stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.0;

                if winners.is_empty() {
                    let filtered =
                        crate::auto_plan::used_candidates(&active_mechanics, primal_flows);
                    let mut used = filtered.used;
                    used.sort_by_key(|m| crate::document::MechanicKind::of(m) as u8);
                    let _ = LpSolver::Highs;
                    return Ok((used, cost, stats));
                }

                stats.added_columns +=
                    add_winners(winners, &mut groups, &mut active_mechanics, &mut master);
            }
        }
    }

    Err(("列生成 Phase II 达到最大轮数仍未收敛".to_string(), Vec::new()))
}


struct LocationPricing {
    location: metatorio_core::Location,
    game: metatorio_core::GameState,
    groups: Vec<PricingGroup>,
}

/// 优先改进当前解正在使用的配方链（先同品质、再同配方、最后其他），其次按归一化检验数排序。
/// 这里只决定本轮加入顺序。未选中的组合保留到下一轮重新定价。
fn select_local_columns<'a>(
    winners: &mut Vec<(usize, usize, usize, f64)>,
    batch_size: usize,
    locations: &[LocationPricing],
    used: impl Iterator<Item = &'a metatorio_core::LocatedMechanic>,
) {
    if winners.len() <= 2 * batch_size {
        return;
    }

    let mut exact_recipes = HashSet::new();
    let mut recipes = HashSet::new();
    let mut mines = HashSet::new();
    for mechanic in used {
        if let metatorio_core::LocatedMechanic::Local(local) = mechanic {
            match &local.mechanic {
                Mechanic::Recipe(r) => {
                    exact_recipes.insert((
                        &local.location,
                        r.recipe.id.as_str(),
                        r.recipe.quality.as_str(),
                    ));
                    recipes.insert((&local.location, r.recipe.id.as_str()));
                }
                Mechanic::Mining(m) => {
                    mines.insert((&local.location, m.resource.as_str()));
                }
                _ => {}
            }
        }
    }
    let priority = |&(location, group, _, _): &(usize, usize, usize, f64)| -> u8 {
        let local = &locations[location];
        match &local.groups[group] {
            PricingGroup::Recipe(r) => {
                if exact_recipes.contains(&(
                    &local.location,
                    r.recipe_id.as_str(),
                    r.recipe_quality_name.as_str(),
                )) {
                    2
                } else if recipes.contains(&(&local.location, r.recipe_id.as_str())) {
                    1
                } else {
                    0
                }
            }
            PricingGroup::Mining(m) => {
                if mines.contains(&(&local.location, m.resource.as_str())) {
                    2
                } else {
                    0
                }
            }
        }
    };
    // 保留约 3/4 名额优先改进当前活跃生产链，同时预留 1/4 名额给全局归一化检验数最负的替代路线
    //（如高品质循环回收链或跨星球替代路线），避免替代路线长期被活跃链尾部微调饿死。
    let mut active = Vec::new();
    let mut other = Vec::new();
    for item in winners.drain(..) {
        if priority(&item) > 0 {
            active.push(item);
        } else {
            other.push(item);
        }
    }
    active.sort_by(|a, b| priority(b).cmp(&priority(a)).then_with(|| a.3.total_cmp(&b.3)));
    other.sort_by(|a, b| a.3.total_cmp(&b.3));

    let other_quota = (batch_size / 4).min(other.len());
    let active_quota = (batch_size - other_quota).min(active.len());
    let extra_other = (batch_size - active_quota - other_quota).min(other.len() - other_quota);
    winners.extend_from_slice(&active[..active_quota]);
    winners.extend_from_slice(&other[..other_quota + extra_other]);
    winners.sort_unstable_by_key(|&(location, group, _, _)| (location, group));
}

/// 宇宙工厂星际货运（OrbitalDrop / RocketExport）延迟定价池。
///
/// 不在初始 RMP 中一次性塞入 5 星球 × 5 品质 × 双向 ~2.5 万条货运列，
/// 而是每轮仅扫描非零对偶价格，以 O(|duals_nonzero|) 耗时动态拉入检验数 < -tol 的货运列。
struct TransportPricingPool {
    planets: Vec<metatorio_core::Location>,
    max_quality_names: HashSet<String>,
    /// item_name -> (weight, stack_size, spoil_ticks)
    item_meta: std::collections::HashMap<String, (f64, u32, Option<u32>)>,
    /// quality_name -> spoil_ticks_multiplier
    quality_spoil_mult: std::collections::HashMap<String, f64>,
    costs: crate::document::OrbitalTransportCosts,
    added_drops: HashSet<(metatorio_core::Location, IdWithQuality)>,
    added_exports: HashSet<(metatorio_core::Location, IdWithQuality)>,
}

impl TransportPricingPool {
    fn new(
        store: &PrototypeStore,
        planets: Vec<metatorio_core::Location>,
        allowed_qualities: &[String],
        costs: crate::document::OrbitalTransportCosts,
    ) -> Self {
        let mut item_meta = std::collections::HashMap::new();
        let default_weight = store.weight_constants().default_item_weight;
        for record in store.group(PrototypeGroup::Item) {
            let Some(item) = record.component::<metatorio_data::ItemComponent>() else {
                continue;
            };
            if item.stack_size == 0 {
                continue;
            }
            let weight = store
                .item_weight(&record.name)
                .map(|w| w.weight)
                .unwrap_or(default_weight);
            item_meta.insert(
                record.name.clone(),
                (weight, item.stack_size, item.spoil_ticks.filter(|t| *t > 0)),
            );
        }
        let mut quality_spoil_mult = std::collections::HashMap::new();
        for q_name in allowed_qualities {
            let mult = store
                .get(PrototypeGroup::Quality, q_name)
                .and_then(|r| r.component::<metatorio_data::QualityComponent>())
                .map(|q| q.spoil_ticks_multiplier())
                .unwrap_or(1.0);
            quality_spoil_mult.insert(q_name.clone(), mult);
        }
        Self {
            planets,
            max_quality_names: allowed_qualities.iter().cloned().collect(),
            item_meta,
            quality_spoil_mult,
            costs,
            added_drops: HashSet::new(),
            added_exports: HashSet::new(),
        }
    }

    fn drop_cost(&self, item: &IdWithQuality, stack_size: u32, spoil_ticks: Option<u32>) -> f64 {
        let spoil_penalty = if let Some(ticks) = spoil_ticks {
            let mult = self
                .quality_spoil_mult
                .get(&item.quality)
                .copied()
                .unwrap_or(1.0);
            let duration = f64::from(ticks) * mult;
            if duration.is_finite() && duration > 0.0 {
                self.costs.orbital_drop_spoil_penalty / duration
            } else {
                0.0
            }
        } else {
            0.0
        };
        self.costs.orbital_drop_per_stack / f64::from(stack_size) + spoil_penalty
    }

    fn can_drop_item(&self, planet: &metatorio_core::Location, item: &IdWithQuality) -> bool {
        self.planets.contains(planet)
            && self.max_quality_names.contains(&item.quality)
            && self.item_meta.contains_key(&item.id)
    }

    fn can_export_item(&self, item: &IdWithQuality) -> bool {
        self.max_quality_names.contains(&item.quality)
            && self
                .item_meta
                .get(&item.id)
                .is_some_and(|&(weight, _, _)| weight > 0.0)
    }

    fn can_drop_item_name(&self, name: &str) -> bool {
        self.item_meta.contains_key(name)
    }

    fn can_export_item_name(&self, name: &str) -> bool {
        self.item_meta
            .get(name)
            .is_some_and(|&(weight, _, _)| weight > 0.0)
    }

    fn mark_added(&mut self, mech: &metatorio_core::LocatedMechanic) {
        match mech {
            metatorio_core::LocatedMechanic::OrbitalDrop(c) => {
                self.added_drops.insert((c.location.clone(), c.item.clone()));
            }
            metatorio_core::LocatedMechanic::RocketExport(c) => {
                self.added_exports.insert((c.location.clone(), c.item.clone()));
            }
            _ => {}
        }
    }

    /// 扫描非零对偶，返回所有检验数 `< -tol` 的新星际货运候选及其归一化检验数。
    /// 不在此处标记已加入，由调用方按批次截断后再调用 `mark_added`。
    fn price_candidates(
        &self,
        duals: &AIndexMap<metatorio_core::LocatedDualVar, f64>,
        phase1_zero_cost: bool,
        tol: f64,
    ) -> Vec<(metatorio_core::LocatedMechanic, f64)> {
        use metatorio_core::{LocatedDualVar, LocatedMechanic, Location, OrbitalCargoMechanic};
        let mut winners = Vec::new();

        for (located, &pi) in duals {
            if pi <= 0.0 {
                continue;
            }
            let DualVar::Item(item) = &located.flow else {
                continue;
            };
            if !self.max_quality_names.contains(&item.quality) {
                continue;
            }
            let Some(&(weight, stack_size, spoil_ticks)) = self.item_meta.get(&item.id) else {
                continue;
            };

            match &located.location {
                Location::Planet(_) => {
                    // OrbitalDrop: -1 (Space, item) + 1 (Planet, item)
                    if !self.planets.contains(&located.location)
                        || self.added_drops.contains(&(located.location.clone(), item.clone()))
                    {
                        continue;
                    }
                    let cost = if phase1_zero_cost {
                        0.0
                    } else {
                        self.drop_cost(item, stack_size, spoil_ticks)
                    };
                    let pi_space = duals
                        .get(&LocatedDualVar::new(Location::Space, DualVar::Item(item.clone())))
                        .copied()
                        .unwrap_or(0.0);
                    let rc = cost - (pi - pi_space);
                    let scale = 1.0 + cost.abs() + pi.abs() + pi_space.abs();
                    if rc < -tol * scale {
                        winners.push((
                            LocatedMechanic::OrbitalDrop(OrbitalCargoMechanic {
                                location: located.location.clone(),
                                item: item.clone(),
                            }),
                            rc / scale,
                        ));
                    }
                }
                Location::Space => {
                    // RocketExport: -1 (Planet, item) - weight (Planet, RocketWeightCapacity) + 1 (Space, item)
                    if weight <= 0.0 {
                        continue;
                    }
                    let cost = if phase1_zero_cost {
                        0.0
                    } else {
                        weight / 1000.0 * self.costs.rocket_export_per_kg
                    };
                    for planet in &self.planets {
                        if self.added_exports.contains(&(planet.clone(), item.clone())) {
                            continue;
                        }
                        let pi_planet = duals
                            .get(&LocatedDualVar::new(planet.clone(), DualVar::Item(item.clone())))
                            .copied()
                            .unwrap_or(0.0);
                        let pi_rocket = duals
                            .get(&LocatedDualVar::new(
                                planet.clone(),
                                DualVar::RocketWeightCapacity,
                            ))
                            .copied()
                            .unwrap_or(0.0);
                        let rocket_term = weight * pi_rocket;
                        let rc = cost - (pi - pi_planet - rocket_term);
                        let scale =
                            1.0 + cost.abs() + pi.abs() + pi_planet.abs() + rocket_term.abs();
                        if rc < -tol * scale {
                            winners.push((
                                LocatedMechanic::RocketExport(OrbitalCargoMechanic {
                                    location: planet.clone(),
                                    item: item.clone(),
                                }),
                                rc / scale,
                            ));
                        }
                    }
                }
            }
        }
        winners
    }
}

/// 宇宙工厂前向分层回边延迟（零配方名/类别名依赖，适用于任意 Mod）：
/// 在 `(Location, MaterialKey)` 超图上，结合 1 跳跨星物品运送边（火箭发射与轨道投送各计 1 跳，
/// 流体保持星球局部性），识别并延迟纯耗散空槽列与严格前向深度回边（拆解/回收/本地反装桶/废料回用等），
/// 同时天然保留跨星进口流体反装桶、天然源提取（如废料拆解）与催化循环。
fn defer_universe_back_edges(
    seed_problem: &mut SolverData<metatorio_core::LocatedDualVar, crate::universe::UniverseVarId>,
    loc_pricings: &mut [LocationPricing],
    active_entries: &[crate::document::UniverseMechanicEntry],
    var_to_mechanic: &std::collections::HashMap<crate::universe::UniverseVarId, MechanicId>,
    mechanic_to_group: &std::collections::HashMap<MechanicId, (usize, usize)>,
    transport_pool: &TransportPricingPool,
) {
    use metatorio_core::{LocatedMechanic, Location};

    if !seed_problem.strict_source {
        for lp in loc_pricings.iter_mut() {
            lp.groups.retain(|g| g.has_pending_combos());
        }
        return;
    }

    let mut target_items: metatorio_solver::AIndexSet<metatorio_core::LocatedDualVar> =
        Default::default();
    for target in &seed_problem.target {
        for (item, &coef) in &target.coefficients {
            if coef != 0.0 && !seed_problem.unconstrained.contains(item) {
                target_items.insert(item.clone());
            }
        }
    }

    let mech_by_id: std::collections::HashMap<MechanicId, &LocatedMechanic> = active_entries
        .iter()
        .map(|entry| (entry.id, &entry.mechanic))
        .collect();

    let mut roots: Vec<(Location, MaterialKey)> = seed_problem
        .sources
        .keys()
        .filter_map(|located| {
            material_key(&located.flow).map(|mk| (located.location.clone(), mk))
        })
        .collect();

    // 农作物种植（Plant）在无外部种子源时形成自繁殖生物源，把其产出视为对应星球的根。
    for (var_id, spec) in &seed_problem.flows {
        if let Some(mid) = var_to_mechanic.get(var_id)
            && let Some(LocatedMechanic::Local(local)) = mech_by_id.get(mid)
            && matches!(local.mechanic, Mechanic::Plant(_))
        {
            for (located, &coef) in &spec.coefficients {
                if coef > 0.0
                    && let Some(mk) = material_key(&located.flow)
                {
                    roots.push((located.location.clone(), mk));
                }
            }
        }
    }

    let mut seen_edges: HashSet<(Vec<(Location, MaterialKey)>, Vec<(Location, MaterialKey)>)> =
        HashSet::new();
    let mut raw_edges: Vec<(Vec<(Location, MaterialKey)>, Vec<(Location, MaterialKey)>)> =
        Vec::new();
    let mut item_names: metatorio_solver::AIndexSet<String> = Default::default();
    for (_, mk) in &roots {
        if let MaterialKey::Item(name) = mk {
            item_names.insert(name.clone());
        }
    }
    for spec in seed_problem.flows.values() {
        let mut ins = Vec::new();
        let mut outs = Vec::new();
        for (located, &coef) in &spec.coefficients {
            if coef == 0.0 || seed_problem.unconstrained.contains(located) {
                continue;
            }
            if let Some(mk) = material_key(&located.flow) {
                if let MaterialKey::Item(name) = &mk {
                    item_names.insert(name.clone());
                }
                let node = (located.location.clone(), mk);
                if coef < 0.0 {
                    if !ins.contains(&node) {
                        ins.push(node);
                    }
                } else if !outs.contains(&node) {
                    outs.push(node);
                }
            }
        }
        if !outs.is_empty() && seen_edges.insert((ins.clone(), outs.clone())) {
            raw_edges.push((ins, outs));
        }
    }

    let transfer_edges: Vec<(
        (Location, MaterialKey),
        Vec<(Location, MaterialKey)>,
        bool,
        bool,
    )> = if transport_pool.planets.is_empty() {
        Vec::new()
    } else {
        item_names
            .into_iter()
            .filter_map(|name| {
                let can_export = transport_pool.can_export_item_name(&name);
                let can_drop = transport_pool.can_drop_item_name(&name);
                if !can_export && !can_drop {
                    return None;
                }
                let mk = MaterialKey::Item(name);
                let space_node = (Location::Space, mk.clone());
                let planet_nodes = transport_pool
                    .planets
                    .iter()
                    .map(|p| (p.clone(), mk.clone()))
                    .collect();
                Some((space_node, planet_nodes, can_export, can_drop))
            })
            .collect()
    };

    let depths = compute_forward_depths(roots, raw_edges, &transfer_edges);

    // 按 MechanicId 聚合候选变量，仅当该机制展开的所有变量均为回边时才退回定价组。
    let mut vars_by_mech: std::collections::HashMap<
        MechanicId,
        Vec<(crate::universe::UniverseVarId, bool)>,
    > = std::collections::HashMap::new();
    for (&var_id, spec) in &seed_problem.flows {
        let Some(&mid) = var_to_mechanic.get(&var_id) else {
            continue;
        };
        if !mechanic_to_group.contains_key(&mid) {
            continue;
        }
        let is_back = is_back_edge_seed_flow(
            &spec.coefficients,
            &seed_problem.unconstrained,
            &target_items,
            seed_problem.strict_sink,
            |located| match material_key(&located.flow) {
                Some(mk) => (
                    true,
                    depths.get(&(located.location.clone(), mk)).copied(),
                ),
                None => (false, None),
            },
        );
        vars_by_mech.entry(mid).or_default().push((var_id, is_back));
    }

    let mut deferred_vars: HashSet<crate::universe::UniverseVarId> = HashSet::new();
    for (mid, var_flags) in vars_by_mech {
        if var_flags.is_empty() || !var_flags.iter().all(|&(_, is_back)| is_back) {
            continue;
        }
        for (var_id, _) in var_flags {
            deferred_vars.insert(var_id);
        }
        if let Some(&(loc_idx, group_idx)) = mechanic_to_group.get(&mid)
            && let PricingGroup::Recipe(rg) = &mut loc_pricings[loc_idx].groups[group_idx]
            && let Some(first) = rg.combos.first_mut()
        {
            first.added = false;
        }
    }
    let deferred = deferred_vars.len();
    if !deferred_vars.is_empty() {
        seed_problem.flows.retain(|k, _| !deferred_vars.contains(k));
    }

    for lp in loc_pricings.iter_mut() {
        lp.groups.retain(|g| g.has_pending_combos());
    }

    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
        let pending_groups: usize = loc_pricings.iter().map(|lp| lp.groups.len()).sum();
        eprintln!(
            "[UNIV-BACKEDGE] deferred={deferred}, remaining_flows={}, pending_groups={pending_groups}",
            seed_problem.flows.len()
        );
    }
}

#[derive(Clone, Copy)]
enum UniverseConeProducer {
    Seed(usize),
    Group(usize, usize),
}

/// 宇宙工厂精确后向依赖锥裁剪（`!strict_sink`、非负成本、无固定变量时 100% 等价）。
fn prune_universe_backward_cone(
    seed_problem: &mut SolverData<metatorio_core::LocatedDualVar, crate::universe::UniverseVarId>,
    loc_pricings: &mut [LocationPricing],
    transport_pool: &TransportPricingPool,
    store: &PrototypeStore,
) -> Option<metatorio_solver::AIndexSet<metatorio_core::LocatedDualVar>> {
    use metatorio_core::{LocatedDualVar, Location};

    if seed_problem.strict_sink || seed_problem.target.is_empty() {
        return None;
    }
    if seed_problem
        .flows
        .values()
        .any(|s| s.cost < 0.0 || !s.cost.is_finite() || s.fixed.is_some())
        || seed_problem.sources.values().any(|&c| c < 0.0 || !c.is_finite())
        || seed_problem.sinks.values().any(|&c| c < 0.0 || !c.is_finite())
        || transport_pool.costs.rocket_export_per_kg < 0.0
        || transport_pool.costs.orbital_drop_per_stack < 0.0
        || transport_pool.costs.orbital_drop_spoil_penalty < 0.0
    {
        return None;
    }

    let mut target_items: metatorio_solver::AIndexSet<LocatedDualVar> = Default::default();
    for target in &seed_problem.target {
        for (item, &coef) in &target.coefficients {
            if coef != 0.0 && !seed_problem.unconstrained.contains(item) {
                if matches!(item.flow, DualVar::RocketWeightCapacity) {
                    return None;
                }
                target_items.insert(item.clone());
            }
        }
    }
    if target_items.is_empty() {
        return None;
    }

    let num_seeds = seed_problem.flows.len();
    let mut seed_inputs: Vec<Vec<LocatedDualVar>> = Vec::with_capacity(num_seeds);
    let mut producers_by_flow: AIndexMap<LocatedDualVar, Vec<UniverseConeProducer>> =
        Default::default();

    for (s_idx, (_, spec)) in seed_problem.flows.iter().enumerate() {
        let mut ins = Vec::new();
        for (item, &coef) in &spec.coefficients {
            if coef == 0.0 || seed_problem.unconstrained.contains(item) {
                continue;
            }
            if coef < 0.0 {
                ins.push(item.clone());
                if target_items.contains(item) {
                    producers_by_flow
                        .entry(item.clone())
                        .or_default()
                        .push(UniverseConeProducer::Seed(s_idx));
                }
            } else {
                producers_by_flow
                    .entry(item.clone())
                    .or_default()
                    .push(UniverseConeProducer::Seed(s_idx));
            }
        }
        seed_inputs.push(ins);
    }

    let mut group_inputs: Vec<Vec<Vec<LocatedDualVar>>> = Vec::with_capacity(loc_pricings.len());
    let mut keep_group: Vec<Vec<bool>> = Vec::with_capacity(loc_pricings.len());
    for (loc_idx, lp) in loc_pricings.iter().enumerate() {
        let ctx = Context::new(store, &lp.game);
        let mut loc_ins = Vec::with_capacity(lp.groups.len());
        for (g_idx, group) in lp.groups.iter().enumerate() {
            let (ins, outs) = pricing_group_io(group, &ctx);
            let located_ins: Vec<LocatedDualVar> = ins
                .into_iter()
                .map(|f| LocatedDualVar::new(lp.location.clone(), f))
                .collect();
            for out in outs {
                let loc_out = LocatedDualVar::new(lp.location.clone(), out);
                if !seed_problem.unconstrained.contains(&loc_out) {
                    producers_by_flow
                        .entry(loc_out)
                        .or_default()
                        .push(UniverseConeProducer::Group(loc_idx, g_idx));
                }
            }
            for inp in &located_ins {
                if target_items.contains(inp) {
                    producers_by_flow
                        .entry(inp.clone())
                        .or_default()
                        .push(UniverseConeProducer::Group(loc_idx, g_idx));
                }
            }
            loc_ins.push(located_ins);
        }
        keep_group.push(vec![false; lp.groups.len()]);
        group_inputs.push(loc_ins);
    }

    let mut useful: metatorio_solver::AIndexSet<LocatedDualVar> = Default::default();
    let mut queue: VecDeque<LocatedDualVar> = VecDeque::new();
    for item in &target_items {
        if useful.insert(item.clone()) {
            queue.push_back(item.clone());
        }
    }

    let mut keep_seed = vec![false; num_seeds];

    while let Some(flow) = queue.pop_front() {
        if let Some(producers) = producers_by_flow.get(&flow) {
            for &prod in producers {
                match prod {
                    UniverseConeProducer::Seed(s_idx) => {
                        if !keep_seed[s_idx] {
                            keep_seed[s_idx] = true;
                            for inp in &seed_inputs[s_idx] {
                                if useful.insert(inp.clone()) {
                                    queue.push_back(inp.clone());
                                }
                            }
                        }
                    }
                    UniverseConeProducer::Group(loc_idx, g_idx) => {
                        if !keep_group[loc_idx][g_idx] {
                            keep_group[loc_idx][g_idx] = true;
                            for inp in &group_inputs[loc_idx][g_idx] {
                                if !seed_problem.unconstrained.contains(inp)
                                    && useful.insert(inp.clone())
                                {
                                    queue.push_back(inp.clone());
                                }
                            }
                        }
                    }
                }
            }
        }

        // 反向展开星际货运（OrbitalDrop / RocketExport）
        if let DualVar::Item(item) = &flow.flow {
            match &flow.location {
                Location::Planet(_) => {
                    if transport_pool.can_drop_item(&flow.location, item) {
                        let space_var =
                            LocatedDualVar::new(Location::Space, DualVar::Item(item.clone()));
                        if useful.insert(space_var.clone()) {
                            queue.push_back(space_var);
                        }
                    }
                    if target_items.contains(&flow)
                        && transport_pool.planets.contains(&flow.location)
                        && transport_pool.can_export_item(item)
                    {
                        let cap_var = LocatedDualVar::new(
                            flow.location.clone(),
                            DualVar::RocketWeightCapacity,
                        );
                        if useful.insert(cap_var.clone()) {
                            queue.push_back(cap_var);
                        }
                    }
                }
                Location::Space => {
                    if transport_pool.can_export_item(item) {
                        for planet in &transport_pool.planets {
                            let planet_item =
                                LocatedDualVar::new(planet.clone(), DualVar::Item(item.clone()));
                            if useful.insert(planet_item.clone()) {
                                queue.push_back(planet_item);
                            }
                            let cap_var =
                                LocatedDualVar::new(planet.clone(), DualVar::RocketWeightCapacity);
                            if useful.insert(cap_var.clone()) {
                                queue.push_back(cap_var);
                            }
                        }
                    }
                }
            }
        }
    }

    let old_flows = std::mem::take(&mut seed_problem.flows);
    seed_problem.flows = old_flows
        .into_iter()
        .enumerate()
        .filter_map(|(idx, entry)| keep_seed[idx].then_some(entry))
        .collect();
    seed_problem.sources.retain(|k, _| useful.contains(k));
    seed_problem.sinks.retain(|k, _| target_items.contains(k));

    for (loc_idx, lp) in loc_pricings.iter_mut().enumerate() {
        let mut g_idx = 0usize;
        lp.groups.retain(|_| {
            let keep = keep_group[loc_idx][g_idx];
            g_idx += 1;
            keep
        });
    }

    Some(useful)
}

// Rebuilding the sparse support with presolve can expose a flow that the
// larger master balanced only within its feasibility tolerance. Re-optimize
// over nearly zero reduced-cost alternatives, then verify the compact result.
fn verify_strict_support(
    store: &PrototypeStore,
    project: &crate::document::ProjectDocument,
    universe: &crate::document::UniverseDocument,
    accessibility: &Accessibility,
    active: &[crate::document::UniverseMechanicEntry],
    mut selected: HashSet<MechanicId>,
    alternatives: impl Iterator<Item = MechanicId>,
    master_cost: f64,
) -> Result<Vec<metatorio_core::LocatedMechanic>, (String, Vec<metatorio_core::LocatedDualVar>)> {
    use crate::universe::UniverseSolveStatus;
    let mut probe = crate::document::UniverseDocument {
        id: universe.id,
        targets: universe.targets.clone(),
        target_expressions: universe.target_expressions.clone(),
        external_inputs: universe.external_inputs.clone(),
        strict_source: true,
        strict_sink: true,
        ..Default::default()
    };
    let mut solve_subset = |ids: &HashSet<MechanicId>| {
        probe.mechanics = active
            .iter()
            .filter(|e| ids.contains(&e.id))
            .cloned()
            .collect();
        let result = crate::universe::solve_universe(store, project, &probe, accessibility)
            .map_err(|e| (e, Vec::new()))?;
        match result.status {
            UniverseSolveStatus::Solved {
                cost, mechanics, ..
            } if cost.is_finite() && cost <= master_cost + master_cost.abs().max(1.0) * 1e-6 => {
                Ok(mechanics)
            }
            UniverseSolveStatus::NotSolved {
                description,
                no_provider,
                ..
            } => Err((
                format!("宇宙自动规划回写验证失败：{description}"),
                no_provider,
            )),
            _ => Err(("宇宙自动规划回写成本偏离主问题".into(), Vec::new())),
        }
    };
    let mut repaired = false;
    let solution = match solve_subset(&selected) {
        Ok(solution) => solution,
        Err(initial_error) => {
            crate::solve::check_solve_cancelled().map_err(|e| (e.to_string(), Vec::new()))?;
            let initial_count = selected.len();
            selected.extend(alternatives);
            if selected.len() == initial_count {
                return Err(initial_error);
            }
            repaired = true;
            solve_subset(&selected)?
        }
    };
    let compact: HashSet<_> = solution
        .into_iter()
        .filter(|m| m.amount != 0.0)
        .map(|m| m.mechanic)
        .collect();
    if compact.len() < selected.len() {
        if let Err(error) = solve_subset(&compact) {
            if repaired {
                return Err(error);
            }
            // The original support was verified; trimming it was optional.
            return Ok(active
                .iter()
                .filter(|e| selected.contains(&e.id))
                .map(|e| e.mechanic.clone())
                .collect());
        }
    }
    Ok(probe.mechanics.into_iter().map(|e| e.mechanic).collect())
}

/// 运行基于 HiGHS 延迟列生成的多星球宇宙工厂自动规划，返回 `(选中机制, 最优成本, 统计信息)`。
pub fn solve_universe_autoplan_column_gen(
    store: &PrototypeStore,
    project_doc: &crate::document::ProjectDocument,
    universe_doc: &crate::document::UniverseDocument,
    accessibility: &Accessibility,
    mut on_solving: impl FnMut(usize, usize),
) -> Result<
    (Vec<metatorio_core::LocatedMechanic>, f64, ColumnGenStats),
    (String, Vec<metatorio_core::LocatedDualVar>),
> {
    use crate::document::{UniverseDocument, UniverseMechanicEntry};
    use metatorio_core::{
        Accessible, LocalLocatedMechanic, LocatedDualVar, LocatedMechanic, Location,
    };
    use crate::universe::UniverseVarId;

    let t_enum = Instant::now();
    let planet_locations: Vec<Location> = store
        .group(PrototypeGroup::Planet)
        .filter(|record| accessibility.is_accessible(&Accessible::Planet(record.name.clone())))
        .map(|record| Location::planet(record.name.clone()))
        .collect();
    let mut locations = planet_locations.clone();
    locations.push(Location::Space);

    let base_game =
        crate::solve::make_game_state_with_accessibility(store, project_doc, accessibility);
    let allowed_qualities: Vec<String> = base_game
        .qualities
        .iter()
        .take(base_game.max_quality + 1)
        .cloned()
        .collect();

    let mut transport_pool = TransportPricingPool::new(
        store,
        planet_locations,
        &allowed_qualities,
        project_doc.settings.orbital_transport_costs.clone(),
    );

    let mut entries: Vec<UniverseMechanicEntry> = Vec::new();
    let mut loc_pricings: Vec<LocationPricing> = Vec::with_capacity(locations.len());
    let mut mechanic_to_group: std::collections::HashMap<MechanicId, (usize, usize)> =
        std::collections::HashMap::new();
    let mut next_mechanic = 1u64;
    let mut raw_full_candidates = 0usize;
    let mut total_unique_candidates = 0usize;

    for location in &locations {
        crate::solve::check_solve_cancelled().map_err(|e| (e.to_string(), Vec::new()))?;
        let (planet, surface) = crate::universe::environment_for(location);
        let mut game = base_game.clone();
        crate::solve::apply_environment_to_game_state(store, &mut game, planet, surface);
        let major_quality = game
            .qualities
            .iter()
            .position(|q| q == &project_doc.settings.major_quality)
            .unwrap_or(0);
        let options = EnumerateOptions {
            heat_temperatures: universe_doc
                .external_inputs
                .iter()
                .filter(|v| &v.flow.location == location)
                .filter_map(|v| crate::auto_plan::heat_temperature(&v.flow.flow))
                .collect(),
            ignore_surface_conditions: project_doc.planning.ignore_surface_conditions,
            alternative_count: project_doc.planning.alternative_count,
            machine_preferences: project_doc.planning.machine_preferences.clone(),
            enumerate_modules: project_doc.planning.enumerate_modules.clone(),
            enumerate_beacons: project_doc.planning.enumerate_beacons.clone(),
            quality_limit: game.max_quality,
            major_quality,
            planet: planet.map(str::to_string),
            surface: surface.map(str::to_string),
            accessibility: Some(accessibility.clone()),
        };

        // 宇宙工厂使用精简种子（仅无插件塔空槽），所有插件/插件塔组合与星际货运均延迟定价；
        // 随后基于纯图论前向深度分层将回边与纯耗散空槽列也退回定价组，保持前向骨架行集稳定。
        let (seeds, groups, recipe_seed_links, loc_raw, loc_unique) = {
            let ctx = Context::new(store, &game);
            enumerate_seed_and_groups(store, &ctx, &options, accessibility)
        };
        raw_full_candidates += loc_raw;
        total_unique_candidates += loc_unique;

        let base_mechanic_id = next_mechanic;
        for mechanic in seeds {
            let id = MechanicId(next_mechanic);
            next_mechanic += 1;
            entries.push(UniverseMechanicEntry {
                id,
                enabled: true,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: location.clone(),
                    mechanic,
                }),
            });
        }

        if !groups.is_empty() {
            let loc_idx = loc_pricings.len();
            for (seed_idx, group_idx) in recipe_seed_links {
                mechanic_to_group.insert(
                    MechanicId(base_mechanic_id + seed_idx as u64),
                    (loc_idx, group_idx),
                );
            }
            loc_pricings.push(LocationPricing {
                location: location.clone(),
                game,
                groups,
            });
        }
    }

    if project_doc.planning.preserve_existing_mechanics {
        let mut known: HashSet<String> = entries
            .iter()
            .map(|e| serde_json::to_string(&e.mechanic).unwrap())
            .collect();
        for entry in universe_doc.mechanics.iter().filter(|e| e.enabled) {
            if known.insert(serde_json::to_string(&entry.mechanic).unwrap()) {
                // 同步标记已存在的货运避免重复定价
                match &entry.mechanic {
                    LocatedMechanic::OrbitalDrop(c) => {
                        transport_pool.added_drops.insert((c.location.clone(), c.item.clone()));
                    }
                    LocatedMechanic::RocketExport(c) => {
                        transport_pool.added_exports.insert((c.location.clone(), c.item.clone()));
                    }
                    _ => {}
                }
                let id = MechanicId(next_mechanic);
                next_mechanic += 1;
                entries.push(UniverseMechanicEntry {
                    id,
                    enabled: true,
                    mechanic: entry.mechanic.clone(),
                });
            }
        }
    }

    if entries.is_empty() && loc_pricings.is_empty() {
        return Err(("没有可枚举的宇宙工厂机制候选".to_string(), Vec::new()));
    }

    let enumerate_ms = t_enum.elapsed().as_secs_f64() * 1000.0;

    let temp = UniverseDocument {
        id: universe_doc.id,
        name: universe_doc.name.clone(),
        external_inputs: universe_doc.external_inputs.clone(),
        mechanics: entries,
        targets: universe_doc.targets.clone(),
        target_expressions: universe_doc.target_expressions.clone(),
        strict_source: true,
        strict_sink: universe_doc.strict_sink,
        budgets: universe_doc.budgets.clone(),
    };

    let (mut seed_problem, mut var_to_mechanic, mut next_var_id) =
        crate::universe::build_universe_problem(store, project_doc, &temp, accessibility)
            .map_err(|e| (e, Vec::new()))?;
    let mut active_entries = temp.mechanics;

    defer_universe_back_edges(
        &mut seed_problem,
        &mut loc_pricings,
        &active_entries,
        &var_to_mechanic,
        &mechanic_to_group,
        &transport_pool,
    );
    let seed_candidates = seed_problem.flows.len();

    let before_flows = seed_problem.flows.len();
    let before_groups: usize = loc_pricings.iter().map(|lp| lp.groups.len()).sum();
    let useful_rows = prune_universe_backward_cone(
        &mut seed_problem,
        &mut loc_pricings,
        &transport_pool,
        store,
    );
    reserve_pricing_slots(
        loc_pricings.iter_mut().flat_map(|lp| lp.groups.iter_mut()),
        project_doc.settings.orbital_transport_costs.item_flow_penalty_per_sec,
    );
    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
        let after_groups: usize = loc_pricings.iter().map(|lp| lp.groups.len()).sum();
        eprintln!(
            "[UNIV-CONE] flows: {} -> {}, groups: {} -> {}, useful_rows={}",
            before_flows,
            seed_problem.flows.len(),
            before_groups,
            after_groups,
            useful_rows.as_ref().map_or(0, |u| u.len())
        );
    }

    let mut master = HighsColumnGenMaster::<LocatedDualVar, UniverseVarId>::from_seed_with_useful_rows(
        &seed_problem,
        useful_rows,
    )
    .map_err(|e| (format!("初始化宇宙列生成主问题失败: {e:?}"), Vec::new()))?;
    drop(seed_problem);
    master.use_compact_phase_one();
    master.use_primal_reoptimization();
    on_solving(master.num_cols(), master.num_rows());

    let mut stats = ColumnGenStats {
        seed_candidates,
        total_unique_candidates,
        raw_full_candidates,
        enumerate_ms,
        ..ColumnGenStats::default()
    };

    const MAX_PHASE1_ROUNDS: usize = 64;
    const MAX_PHASE2_ROUNDS: usize = 96;
    const PRICING_TOL: f64 = 1e-6;

    let partition_duals = |duals: &AIndexMap<LocatedDualVar, f64>| -> std::collections::HashMap<Location, AIndexMap<DualVar, f64>> {
        let mut by_loc: std::collections::HashMap<Location, AIndexMap<DualVar, f64>> =
            std::collections::HashMap::new();
        for (located, &pi) in duals {
            if pi != 0.0 {
                by_loc
                    .entry(located.location.clone())
                    .or_default()
                    .insert(located.flow.clone(), pi);
            }
        }
        by_loc
    };

    let price_universe_local = |loc_pricings: &[LocationPricing],
                                duals: &AIndexMap<LocatedDualVar, f64>,
                                phase1_zero_cost: bool|
     -> Vec<(usize, usize, usize, f64)> {
        let by_loc = partition_duals(duals);
        let mut winners = Vec::new();
        for (loc_idx, lp) in loc_pricings.iter().enumerate() {
            let Some(local_duals) = by_loc.get(&lp.location) else {
                continue;
            };
            let ctx = Context::new(store, &lp.game);
            for (g_idx, c_idx, rc) in
                price_all_groups(&lp.groups, &ctx, &project_doc.settings.orbital_transport_costs, local_duals, phase1_zero_cost, PRICING_TOL)
            {
                winners.push((loc_idx, g_idx, c_idx, rc));
            }
        }
        winners
    };

    let add_local_winners = |winners: Vec<(usize, usize, usize, f64)>,
                             loc_pricings: &mut [LocationPricing],
                             active_entries: &mut Vec<UniverseMechanicEntry>,
                             var_to_mechanic: &mut std::collections::HashMap<UniverseVarId, MechanicId>,
                             master: &mut HighsColumnGenMaster<LocatedDualVar, UniverseVarId>,
                             next_mechanic: &mut u64,
                             next_var_id: &mut u64|
     -> usize {
        let mut added = 0usize;
        for (loc_idx, g_idx, c_idx, _rc) in winners {
            let lp = &mut loc_pricings[loc_idx];
            let group = &mut lp.groups[g_idx];
            match group {
                PricingGroup::Recipe(rg) => rg.combos[c_idx].added = true,
                PricingGroup::Mining(mg) => mg.combos[c_idx].added = true,
            }
            let mech = group.materialize(c_idx);
            let ctx = Context::new(store, &lp.game);
            let exp = metatorio_core::expand::expand([(0usize, &mech)], &ctx);
            let Some(var) = exp.variables.into_iter().next() else {
                continue;
            };
            let mech_id = MechanicId(*next_mechanic);
            *next_mechanic += 1;
            active_entries.push(UniverseMechanicEntry {
                id: mech_id,
                enabled: true,
                mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                    location: lp.location.clone(),
                    mechanic: mech.clone(),
                }),
            });
            let var_id = UniverseVarId(*next_var_id);
            *next_var_id += 1;
            var_to_mechanic.insert(var_id, mech_id);
            let penalty = crate::solve::recipe_item_flow_penalty(
                &mech,
                &var.flow,
                &project_doc.settings.orbital_transport_costs,
            );
            master.add_flow(
                var_id,
                crate::universe::locate_flow(&lp.location, var.flow),
                var.cost + penalty,
            );
            added += 1;
        }
        added
    };

    let add_transport_winners = |transports: Vec<LocatedMechanic>,
                                 active_entries: &mut Vec<UniverseMechanicEntry>,
                                 var_to_mechanic: &mut std::collections::HashMap<UniverseVarId, MechanicId>,
                                 master: &mut HighsColumnGenMaster<LocatedDualVar, UniverseVarId>,
                                 next_mechanic: &mut u64,
                                 next_var_id: &mut u64|
     -> usize {
        let mut added = 0usize;
        for located in transports {
            let Ok(variants) = crate::universe::expand_located_mechanic_with_costs(
                store,
                &base_game,
                &located,
                &project_doc.settings.orbital_transport_costs,
            ) else {
                continue;
            };
            let mech_id = MechanicId(*next_mechanic);
            *next_mechanic += 1;
            active_entries.push(UniverseMechanicEntry {
                id: mech_id,
                enabled: true,
                mechanic: located,
            });
            for (flow, cost) in variants {
                let var_id = UniverseVarId(*next_var_id);
                *next_var_id += 1;
                var_to_mechanic.insert(var_id, mech_id);
                master.add_flow(var_id, flow, cost);
                added += 1;
            }
        }
        added
    };

    let mut prev_cost: Option<f64> = None;
    let mut stagnant_rounds: usize = 0;

    for _ in 0..MAX_PHASE2_ROUNDS {
        crate::solve::check_solve_cancelled().map_err(|e| (e.to_string(), Vec::new()))?;
        let t_solve = Instant::now();
        let state = master
            .solve_phase2_sparse()
            .map_err(|e| (format!("宇宙列生成 Phase II 求解失败: {e:?}"), Vec::new()))?;
        stats.master_solve_ms += t_solve.elapsed().as_secs_f64() * 1000.0;

        match state {
            MasterSolveState::Infeasible => {
                let mut recovered = false;
                for _ in 0..MAX_PHASE1_ROUNDS {
                    crate::solve::check_solve_cancelled().map_err(|e| (e.to_string(), Vec::new()))?;
                    stats.phase1_rounds += 1;
                    let t_p1 = Instant::now();
                    let p1 = master
                        .solve_phase1()
                        .map_err(|e| (format!("宇宙列生成 Phase I 求解失败: {e:?}"), Vec::new()))?;
                    stats.master_solve_ms += t_p1.elapsed().as_secs_f64() * 1000.0;

                    if p1.artificial_sum <= 1e-8 {
                        recovered = true;
                        break;
                    }
                    let t_price = Instant::now();
                    let local_w = price_universe_local(&loc_pricings, &p1.effective_duals, true);
                    let trans_w: Vec<LocatedMechanic> = transport_pool
                        .price_candidates(&p1.effective_duals, true, PRICING_TOL)
                        .into_iter()
                        .map(|(m, _)| {
                            transport_pool.mark_added(&m);
                            m
                        })
                        .collect();
                    stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.0;

                    if local_w.is_empty() && trans_w.is_empty() {
                        let no_provider: Vec<LocatedDualVar> = p1
                            .effective_duals
                            .iter()
                            .filter(|&(_, &y)| y > 1e-6)
                            .map(|(item, _)| item.clone())
                            .collect();
                        let desc = if no_provider.is_empty() {
                            "无可行解（Phase I 列生成已证明宇宙组合空间不可行）".to_string()
                        } else {
                            format!("无可行解（无供给：共 {} 项）", no_provider.len())
                        };
                        return Err((desc, no_provider));
                    }
                    let a1 = add_local_winners(
                        local_w,
                        &mut loc_pricings,
                        &mut active_entries,
                        &mut var_to_mechanic,
                        &mut master,
                        &mut next_mechanic,
                        &mut next_var_id,
                    );
                    let a2 = add_transport_winners(
                        trans_w,
                        &mut active_entries,
                        &mut var_to_mechanic,
                        &mut master,
                        &mut next_mechanic,
                        &mut next_var_id,
                    );
                    stats.added_columns += a1 + a2;
                    if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                        eprintln!(
                            "[UNIV-P1] round={} art={:.4} cols={} rows={} added_local={} added_trans={}",
                            stats.phase1_rounds, p1.artificial_sum, master.num_cols(), master.num_rows(), a1, a2
                        );
                    }
                }
                if !recovered {
                    return Err((
                        "无可行解（宇宙 Phase I 达到轮数上限仍未可行）".to_string(),
                        Vec::new(),
                    ));
                }
                continue;
            }
            MasterSolveState::Unbounded => {
                return Err(("求解无界（目标可无限增大）".to_string(), Vec::new()));
            }
            MasterSolveState::Optimal {
                cost,
                primal_flows,
                effective_duals,
                num_cols,
                num_rows,
            } => {
                stats.phase2_rounds += 1;
                stats.final_cols = num_cols;
                stats.final_rows = num_rows;

                if let Some(prev) = prev_cost {
                    let rel_improve = (prev - cost) / prev.abs().max(1.0);
                    if rel_improve < 5e-4 {
                        stagnant_rounds += 1;
                    } else {
                        stagnant_rounds = 0;
                    }
                }
                prev_cost = Some(cost);

                let t_price = Instant::now();
                let mut local_w = price_universe_local(&loc_pricings, &effective_duals, false);
                let mut trans_cands =
                    transport_pool.price_candidates(&effective_duals, false, PRICING_TOL);
                // 按非零列数控制每批大小；若目标已停滞则迅速放宽批次，避免几十轮空转。
                let throttle = stats.phase2_rounds <= MAX_PHASE2_ROUNDS / 2 && stagnant_rounds < 2;
                if throttle {
                    let batch_size = primal_flows.values().filter(|&&v| v > 0.0).count().max(64);
                    let used = primal_flows
                        .iter()
                        .filter(|&(_, &amount)| amount > 0.0)
                        .filter_map(|(var, _)| var_to_mechanic.get(var))
                        .map(|id| &active_entries[id.0 as usize - 1].mechanic);
                    select_local_columns(&mut local_w, batch_size, &loc_pricings, used);
                    let trans_batch = batch_size.max(128);
                    if trans_cands.len() > 2 * trans_batch {
                        trans_cands.sort_by(|a, b| a.1.total_cmp(&b.1));
                        trans_cands.truncate(trans_batch);
                    }
                }
                let trans_w: Vec<LocatedMechanic> = trans_cands
                    .into_iter()
                    .map(|(m, _)| {
                        transport_pool.mark_added(&m);
                        m
                    })
                    .collect();
                stats.pricing_ms += t_price.elapsed().as_secs_f64() * 1000.0;

                if local_w.is_empty() && trans_w.is_empty() {
                    let selected: HashSet<_> = primal_flows
                        .keys()
                        .filter_map(|id| var_to_mechanic.get(id).copied())
                        .collect();
                    let used = if universe_doc.strict_sink {
                        let alternatives = master
                            .zero_reduced_cost_flows()
                            .iter()
                            .filter_map(|id| var_to_mechanic.get(id).copied());
                        verify_strict_support(
                            store,
                            project_doc,
                            universe_doc,
                            accessibility,
                            &active_entries,
                            selected,
                            alternatives,
                            cost,
                        )?
                    } else {
                        active_entries
                            .into_iter()
                            .filter(|entry| selected.contains(&entry.id))
                            .map(|entry| entry.mechanic)
                            .collect()
                    };
                    return Ok((used, cost, stats));
                }

                let a1 = add_local_winners(
                    local_w,
                    &mut loc_pricings,
                    &mut active_entries,
                    &mut var_to_mechanic,
                    &mut master,
                    &mut next_mechanic,
                    &mut next_var_id,
                );
                let a2 = add_transport_winners(
                    trans_w,
                    &mut active_entries,
                    &mut var_to_mechanic,
                    &mut master,
                    &mut next_mechanic,
                    &mut next_var_id,
                );
                stats.added_columns += a1 + a2;
                if std::env::var_os("METATORIO_CG_TRACE").is_some() {
                    eprintln!(
                        "[UNIV-CG] round={} cost={:.4} cols={} rows={} added_local={} added_trans={} solve_ms={:.1} price_ms={:.1}",
                        stats.phase2_rounds, cost, num_cols, num_rows, a1, a2, stats.master_solve_ms, stats.pricing_ms
                    );
                }
            }
        }
    }

    Err(("宇宙列生成 Phase II 达到最大轮数仍未收敛".to_string(), Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{LocatedDualVar, Location};

    fn item_var(name: &str) -> DualVar {
        DualVar::Item(IdWithQuality::new(name, "normal"))
    }

    #[test]
    fn strict_writeback_rechecks_missing_orbital_drop() {
        use crate::document::{
            LocatedTarget, ProjectDocument, UniverseDocument, UniverseMechanicEntry,
        };
        use metatorio_core::{LocatedMechanic, OrbitalCargoMechanic};
        let store = PrototypeStore::load(&serde_json::json!({
            "item":{"iron-chunk":{"type":"item","name":"iron-chunk","stack_size":50}},
            "asteroid-chunk":{"direct":{"minable":{"mining_time":1,"result":"iron-chunk"}}}
        }))
        .unwrap();
        let universe = UniverseDocument {
            targets: vec![LocatedTarget {
                flow: LocatedDualVar::new(Location::planet("nauvis"), item_var("iron-chunk")),
                amount: 1.0,
                ..Default::default()
            }],
            strict_source: true,
            strict_sink: true,
            ..Default::default()
        };
        let drop = LocatedMechanic::OrbitalDrop(OrbitalCargoMechanic {
            location: Location::planet("nauvis"),
            item: IdWithQuality::new("iron-chunk", "normal"),
        });
        let active = [UniverseMechanicEntry {
            id: MechanicId(1),
            enabled: true,
            mechanic: drop.clone(),
        }];
        let check = |alternative: Option<MechanicId>| {
            verify_strict_support(
                &store,
                &ProjectDocument::default(),
                &universe,
                &Default::default(),
                &active,
                HashSet::new(),
                alternative.into_iter(),
                100.0,
            )
        };
        assert!(check(None).is_err());
        assert_eq!(check(Some(MechanicId(1))).unwrap(), vec![drop]);
    }

    #[test]
    fn penalties_require_netting_even_for_one_overlapping_quality() {
        let inputs = [(item_var("catalyst"), 1.0)];
        let mut outputs = [RecipeItemOut {
            dual_vars: vec![item_var("product")],
            base: 1.0,
            prod: 0.0,
            affected_by_quality: true,
        }];
        assert!(separate_item_flows(&inputs, &outputs));
        outputs[0].dual_vars.push(item_var("catalyst"));
        assert!(!separate_item_flows(&inputs, &outputs));
    }

    fn fluid_var(name: &str) -> DualVar {
        DualVar::Fluid {
            name: name.to_string(),
            temperature: [15, 15],
        }
    }

    fn flow_from<I: metatorio_solver::ItemIdent>(pairs: Vec<(I, f64)>) -> metatorio_solver::Flow<I> {
        pairs.into_iter().collect()
    }

    #[test]
    fn forward_depth_keeps_source_extraction_and_defers_strict_back_edge() {
        let mk_scrap = MaterialKey::Item("raw-scrap".to_string());
        let mk_ore = MaterialKey::Item("rare-ore".to_string());
        let mk_gear = MaterialKey::Item("gear".to_string());
        let mk_plate = MaterialKey::Item("rare-plate".to_string());

        let depths = compute_forward_depths(
            vec![mk_scrap.clone()],
            vec![
                (vec![mk_scrap.clone()], vec![mk_ore.clone(), mk_gear.clone()]),
                (vec![mk_ore.clone()], vec![mk_plate.clone()]),
                (vec![mk_plate.clone()], vec![mk_ore.clone()]),
            ],
            &[],
        );

        assert_eq!(depths.get(&mk_scrap), Some(&0));
        assert_eq!(depths.get(&mk_ore), Some(&1));
        assert_eq!(depths.get(&mk_gear), Some(&1));
        assert_eq!(depths.get(&mk_plate), Some(&2));

        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<DualVar> = [item_var("rare-plate")].into_iter().collect();
        let lookup = |v: &DualVar| match material_key(v) {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 源提取配方（类似废料拆解）：depth 0 -> depth 1，严格前向，保留在种子中。
        let extract = flow_from(vec![
            (item_var("raw-scrap"), -1.0),
            (item_var("rare-ore"), 0.05),
            (item_var("gear"), 0.2),
        ]);
        assert!(!is_back_edge_seed_flow(&extract, &unconstrained, &target, false, lookup));

        // 多产物拆解/回收回边：depth 2 -> depth 1，max_out < max_in，延迟至定价组。
        let recycle = flow_from(vec![
            (item_var("rare-plate"), -1.0),
            (item_var("rare-ore"), 0.25),
        ]);
        assert!(is_back_edge_seed_flow(&recycle, &unconstrained, &target, false, lookup));
    }

    #[test]
    fn dissipative_self_loop_respects_strict_sink_and_target() {
        let mk_x = MaterialKey::Item("widget".to_string());
        let depths = compute_forward_depths(vec![mk_x.clone()], vec![], &[]);
        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let empty_target: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let x_target: metatorio_solver::AIndexSet<DualVar> = [item_var("widget")].into_iter().collect();
        let lookup = |v: &DualVar| match material_key(v) {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 自回收（1 widget -> 0.25 widget）展开后净流为 -0.75 widget，无任何正产出。
        let self_recycle = flow_from(vec![
            (item_var("widget"), -0.75),
            (DualVar::Electricity, -100.0),
        ]);
        assert!(is_back_edge_seed_flow(
            &self_recycle,
            &unconstrained,
            &empty_target,
            false,
            lookup
        ));
        // strict_sink 模式下可能需要销毁副产物，不可延迟。
        assert!(!is_back_edge_seed_flow(
            &self_recycle,
            &unconstrained,
            &empty_target,
            true,
            lookup
        ));
        // 消耗目标流时保守保留。
        assert!(!is_back_edge_seed_flow(
            &self_recycle,
            &unconstrained,
            &x_target,
            false,
            lookup
        ));
    }

    #[test]
    fn catalytic_cycle_and_non_material_outputs_are_not_deferred() {
        let mk_a = MaterialKey::Item("cat-a".to_string());
        let mk_b = MaterialKey::Item("cat-b".to_string());
        let mk_raw = MaterialKey::Item("raw".to_string());
        let mk_fuel = MaterialKey::Item("processed-fuel".to_string());

        let depths = compute_forward_depths(
            vec![mk_raw.clone()],
            vec![
                (vec![mk_a.clone()], vec![mk_b.clone()]),
                (vec![mk_b.clone()], vec![mk_a.clone()]),
                (vec![mk_raw.clone()], vec![mk_fuel.clone()]),
            ],
            &[],
        );

        assert!(!depths.contains_key(&mk_a));
        assert!(!depths.contains_key(&mk_b));
        assert_eq!(depths.get(&mk_fuel), Some(&1));

        let unconstrained: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<DualVar> = Default::default();
        let lookup = |v: &DualVar| match material_key(v) {
            Some(mk) => (true, depths.get(&mk).copied()),
            None => (false, None),
        };

        // 不可达自催化循环（深度为 ∞）保守保留。
        let catalytic = flow_from(vec![(item_var("cat-a"), -1.0), (item_var("cat-b"), 1.0)]);
        assert!(!is_back_edge_seed_flow(&catalytic, &unconstrained, &target, false, lookup));

        // 含非物质正产出（如发电/火箭运力）即便附带浅层物质副产物也不视作回边。
        let power_gen = flow_from(vec![
            (item_var("processed-fuel"), -1.0),
            (item_var("raw"), 0.1),
            (DualVar::Electricity, 1000.0),
        ]);
        assert!(!is_back_edge_seed_flow(&power_gen, &unconstrained, &target, false, lookup));
    }

    #[test]
    fn universe_one_hop_item_transfer_distinguishes_local_vs_remote_unbarreling() {
        let aquilo = Location::planet("aquilo");
        let nauvis = Location::planet("nauvis");
        let mk_steel = MaterialKey::Item("steel-plate".to_string());
        let mk_barrel = MaterialKey::Item("cold-fluid-barrel".to_string());
        let mk_fluid = MaterialKey::Fluid("cold-fluid".to_string());

        let roots = vec![
            (aquilo.clone(), mk_steel.clone()),
            (aquilo.clone(), mk_fluid.clone()),
            (nauvis.clone(), mk_steel.clone()),
        ];
        let raw_edges = vec![
            // Aquilo 装桶与本地拆桶
            (
                vec![(aquilo.clone(), mk_steel.clone()), (aquilo.clone(), mk_fluid.clone())],
                vec![(aquilo.clone(), mk_barrel.clone())],
            ),
            (
                vec![(aquilo.clone(), mk_barrel.clone())],
                vec![(aquilo.clone(), mk_steel.clone()), (aquilo.clone(), mk_fluid.clone())],
            ),
            // Nauvis 拆桶（Nauvis 本地无 cold-fluid 源）
            (
                vec![(nauvis.clone(), mk_barrel.clone())],
                vec![(nauvis.clone(), mk_steel.clone()), (nauvis.clone(), mk_fluid.clone())],
            ),
        ];
        // 物品支持跨星 0 跳运送，流体不跨星运输。
        let transfers = vec![
            (
                (Location::Space, mk_barrel.clone()),
                vec![(aquilo.clone(), mk_barrel.clone()), (nauvis.clone(), mk_barrel.clone())],
                true,
                true,
            ),
            (
                (Location::Space, mk_steel.clone()),
                vec![(aquilo.clone(), mk_steel.clone()), (nauvis.clone(), mk_steel.clone())],
                true,
                true,
            ),
        ];

        let depths = compute_forward_depths(roots, raw_edges, &transfers);
        assert_eq!(depths.get(&(aquilo.clone(), mk_fluid.clone())), Some(&0));
        assert_eq!(depths.get(&(aquilo.clone(), mk_barrel.clone())), Some(&1));
        assert_eq!(depths.get(&(Location::Space, mk_barrel.clone())), Some(&2));
        assert_eq!(depths.get(&(nauvis.clone(), mk_barrel.clone())), Some(&3));
        assert_eq!(depths.get(&(nauvis.clone(), mk_fluid.clone())), Some(&4));

        let unconstrained: metatorio_solver::AIndexSet<LocatedDualVar> = Default::default();
        let target: metatorio_solver::AIndexSet<LocatedDualVar> = Default::default();
        let lookup = |located: &LocatedDualVar| match material_key(&located.flow) {
            Some(mk) => (true, depths.get(&(located.location.clone(), mk)).copied()),
            None => (false, None),
        };

        // Aquilo 本地拆桶：depth 1 -> depth 0，纯回边，应延迟。
        let local_unbarrel = flow_from(vec![
            (LocatedDualVar::new(aquilo.clone(), item_var("cold-fluid-barrel")), -1.0),
            (LocatedDualVar::new(aquilo.clone(), item_var("steel-plate")), 1.0),
            (LocatedDualVar::new(aquilo.clone(), fluid_var("cold-fluid")), 50.0),
        ]);
        assert!(is_back_edge_seed_flow(
            &local_unbarrel,
            &unconstrained,
            &target,
            false,
            lookup
        ));

        // Nauvis 跨星进口拆桶：depth 1 -> max(0, 2) = 2，前向供液边，应保留在种子中。
        let remote_unbarrel = flow_from(vec![
            (LocatedDualVar::new(nauvis.clone(), item_var("cold-fluid-barrel")), -1.0),
            (LocatedDualVar::new(nauvis.clone(), item_var("steel-plate")), 1.0),
            (LocatedDualVar::new(nauvis.clone(), fluid_var("cold-fluid")), 50.0),
        ]);
        assert!(!is_back_edge_seed_flow(
            &remote_unbarrel,
            &unconstrained,
            &target,
            false,
            lookup
        ));
    }
}
