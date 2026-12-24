//! 游戏机制到原始变量与流系数的展开。
//!
//! 每个有效机制生成单个代数变量，流体温度区间保留为流键，由转换流匹配。
//! 所有流量均以“每秒”计，负值表示消耗，正值表示产出。

use serde::{Deserialize, Serialize};

use crate::NORMAL_QUALITY;
use crate::context::Context;
use crate::dual_var::DualVar;
use crate::energy::{FluidFuelSpec, FuelSpec, ItemFuelSpec, energy_source_as_flow};
use crate::id::IdWithQuality;
use crate::mechanic::{
    BoilerMechanic, FluidFuelMechanic, FluidHeatMechanic, Fuel, FusionGeneratorMechanic,
    GeneratorMechanic, ItemFuelMechanic, ItemLaunchMechanic, Mechanic, MiningMechanic,
    ModuleConfig, PlantMechanic, ReactorMechanic, RecipeMechanic, SolarMechanic, SpoilMechanic,
    TileDisposeMechanic, TileExtractMechanic, quality_by_level,
};
use crate::prim_var::{ExpandedVariable, Expansion, Flow};
use crate::quality::calc_quality_distribution;
use crate::temp_flow::TempFlow;
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::types::{
    BoilerMode, Effect, EffectType, EffectTypeLimitation, EnergyAmount, EnergySource, Ingredient,
    Product,
};
use metatorio_data::{
    AccumulatorComponent, BoilerComponent, CraftingMachineComponent, EntityComponent,
    FusionGeneratorComponent, FusionReactorComponent, GeneratorComponent, ItemComponent,
    MinableProperties, MiningDrillComponent, OffshorePumpComponent, PlantComponent,
    ReactorComponent, RecipeComponent, ResourceEntityComponent, RocketSiloComponent,
    SolarPanelComponent, TileComponent,
};

/// 按调用方传入顺序展开全部机制。
pub fn expand<'a, C>(
    mechanics: impl IntoIterator<Item = (C, &'a Mechanic)>,
    ctx: &Context,
) -> Expansion<C> {
    let mut expansion = Expansion::default();
    for (config, mechanic) in mechanics {
        let flow = match mechanic {
            Mechanic::VirtualScience(mechanic) => {
                if crate::science::science_pack_names(ctx.prototype).contains(&mechanic.item.id) {
                    crate::science::science_value(ctx.prototype, &mechanic.item).map(|value| {
                        let mut temp = TempFlow::new();
                        temp.add(DualVar::Item(mechanic.item.clone()), -1.0);
                        temp.add(DualVar::VirtualScience(mechanic.item.id.clone()), value);
                        temp.into_flow()
                    })
                } else {
                    None
                }
            }
            Mechanic::Recipe(mechanic) => expand_recipe(mechanic, ctx),
            Mechanic::Mining(mechanic) => expand_mining(mechanic, ctx),
            Mechanic::Spoil(mechanic) => expand_spoil(mechanic, ctx),
            Mechanic::TileExtract(mechanic) => expand_tile_extract(mechanic, ctx),
            Mechanic::TileDispose(mechanic) => expand_tile_dispose(mechanic, ctx),
            Mechanic::Plant(mechanic) => expand_plant(mechanic, ctx),
            Mechanic::ItemFuel(mechanic) => expand_item_fuel(mechanic, ctx),
            Mechanic::ItemLaunch(mechanic) => expand_item_launch(mechanic, ctx),
            Mechanic::Generator(mechanic) => expand_generator(mechanic, ctx),
            Mechanic::Boiler(mechanic) => expand_boiler(mechanic, ctx),
            Mechanic::Reactor(mechanic) => expand_reactor(mechanic, ctx),
            Mechanic::FusionReactor(mechanic) => expand_fusion_reactor(mechanic, ctx),
            Mechanic::FusionGenerator(mechanic) => expand_fusion_generator(mechanic, ctx),
            Mechanic::Solar(mechanic) => expand_solar(mechanic, ctx),
            Mechanic::FluidFuel(mechanic) => expand_fluid_fuel(mechanic, ctx),
            Mechanic::FluidHeat(mechanic) => expand_fluid_heat(mechanic, ctx),
        };
        let Some(mut flow) = flow else {
            continue;
        };
        let cost = if let Mechanic::Solar(mechanic) = mechanic {
            solar_instance_cost(ctx, mechanic)
        } else {
            instance_cost(ctx.prototype, mechanic)
        };
        let heating = mechanic_heating(ctx, mechanic);
        if heating > 0.0 {
            *flow.entry(DualVar::Heat).or_default() -= heating;
        }
        expansion
            .variables
            .push(ExpandedVariable { config, flow, cost });
    }
    expansion
}

/// 每单位机制实际占用实体的持续供暖功率（W）。独立于工作速度、插件能耗
/// 和品质；在机制展开后叠加，避免被产出倍率缩放或覆盖已有热流。
fn mechanic_heating(ctx: &Context, mechanic: &Mechanic) -> f64 {
    if !ctx.game.entities_require_heating {
        return 0.0;
    }
    let entity = |name: &str| {
        entity_component(ctx, name).map_or(0.0, |entity| entity.heating_energy().amount * 60.0)
    };
    let beacons = |modules: &ModuleConfig| {
        modules
            .beacons
            .iter()
            .map(|beacon| entity(&beacon.beacon.id) * beacon.count as f64 / beacon.share.max(1.0))
            .sum::<f64>()
    };
    match mechanic {
        Mechanic::Recipe(mechanic) => {
            entity(&mechanic.machine.id) + beacons(&mechanic.module_config)
        }
        Mechanic::Mining(mechanic) => {
            entity(&mechanic.machine.id) + beacons(&mechanic.module_config)
        }
        Mechanic::TileExtract(mechanic) => entity(&mechanic.machine.id),
        Mechanic::Generator(mechanic) => entity(&mechanic.generator.id),
        Mechanic::Boiler(mechanic) => entity(&mechanic.boiler.id),
        Mechanic::Reactor(mechanic) | Mechanic::FusionReactor(mechanic) => {
            entity(&mechanic.reactor.id)
        }
        Mechanic::FusionGenerator(mechanic) => entity(&mechanic.generator.id),
        Mechanic::Solar(mechanic) => {
            entity(&mechanic.solar_panel.id)
                + solar_balance(ctx, mechanic).map_or(0.0, |balance| {
                    balance.recommended_accumulators * entity(&mechanic.accumulator.id)
                })
        }
        // 种植变量代表一株生长中的植物，没有额外建模农业塔或机械臂。
        Mechanic::Plant(mechanic) => item_record(ctx, &mechanic.seed.id)
            .and_then(|seed| seed.plant_result.as_deref())
            .map_or(0.0, entity),
        // 这些变量是物品/能量转换，不代表另一台实体。发射所消耗的运力
        // 已由火箭井配方生产，本体供暖也在那里计入，不能按发射次数重计。
        Mechanic::ItemLaunch(_)
        | Mechanic::ItemFuel(_)
        | Mechanic::FluidFuel(_)
        | Mechanic::FluidHeat(_)
        | Mechanic::Spoil(_)
        | Mechanic::TileDispose(_)
        | Mechanic::VirtualScience(_) => 0.0,
    }
}

/// 实体碰撞箱面积（用于成本，复科旧实现）。
fn entity_area(store: &PrototypeStore, name: &str) -> Option<f64> {
    let bb = store
        .entity(name)?
        .component::<EntityComponent>()?
        .collision_box
        .as_ref()?;
    Some((bb.1.0 - bb.0.0).ceil().abs() * (bb.1.1 - bb.0.1).ceil().abs())
}

/// 单台实例成本（复刻旧实现 + 插件塔占地）：
/// - 带机器/设备的机制：机器碰撞箱面积 + Σ(插件塔面积 × 插件塔数 / 共享比例)
///   （缺失回退 16.0）；
/// - 变质：spoil_ticks / stack_size / 16；
/// - 太阳能：太阳能板面积（蓄电器面积按表面倍率在 `expand` 单独叠加）；
/// - 其余（种植/物品燃料/发射）：固定 16.0。
pub fn instance_cost(store: &PrototypeStore, mechanic: &Mechanic) -> f64 {
    let area = |name: &str| entity_area(store, name).unwrap_or(16.0);
    let beacon_area = |config: &ModuleConfig| -> f64 {
        config
            .beacons
            .iter()
            .map(|beacon| area(&beacon.beacon.id) * beacon.count as f64 / beacon.share.max(1.0))
            .sum()
    };
    match mechanic {
        Mechanic::Recipe(mechanic) => {
            area(&mechanic.machine.id) + beacon_area(&mechanic.module_config)
        }
        Mechanic::Mining(mechanic) => {
            area(&mechanic.machine.id) + beacon_area(&mechanic.module_config)
        }
        Mechanic::Generator(mechanic) => area(&mechanic.generator.id),
        Mechanic::Boiler(mechanic) => area(&mechanic.boiler.id),
        Mechanic::TileExtract(mechanic) => area(&mechanic.machine.id),
        // 每秒销毁 1 个物品 ≈ 1/16 格（一台机械臂/一段传送带的吞吐量级）。
        // 纯估计值：真实吞吐依赖 mod 的机械臂与传送带数值。
        Mechanic::TileDispose(mechanic) => {
            let _ = mechanic;
            1.0 / 16.0
        }
        Mechanic::Reactor(mechanic) | Mechanic::FusionReactor(mechanic) => {
            area(&mechanic.reactor.id)
        }
        Mechanic::FusionGenerator(mechanic) => area(&mechanic.generator.id),
        Mechanic::Solar(mechanic) => area(&mechanic.solar_panel.id),
        Mechanic::Spoil(mechanic) => store
            .item(&mechanic.item.id)
            .and_then(|record| {
                let item = record.component::<ItemComponent>()?;
                Some(item.spoil_ticks? as f64 / item.stack_size.max(1) as f64 / 16.0)
            })
            .unwrap_or(16.0),
        // 流体燃料/流体热：转换机制，几乎无成本（复刻原版 cost()=0）。
        Mechanic::FluidFuel(_)
        | Mechanic::FluidHeat(_)
        | Mechanic::ItemFuel(_)
        | Mechanic::VirtualScience(_) => 0.0,
        _ => 16.0,
    }
}

/// 太阳能机制的单台成本：太阳能板面积 + 所需蓄电器面积。
/// 蓄电器数量依赖表面太阳能系数与昼夜周期（`solar_balance` 计算），故只能在
/// 展开处（有 `ctx`）求，`instance_cost` 拿不到表面系数。
fn solar_instance_cost(ctx: &Context, mechanic: &SolarMechanic) -> f64 {
    let panel_area = entity_area(ctx.prototype, &mechanic.solar_panel.id).unwrap_or(16.0);
    let accumulator_area = entity_area(ctx.prototype, &mechanic.accumulator.id).unwrap_or(16.0);
    let accumulators = solar_balance(ctx, mechanic)
        .map(|balance| balance.recommended_accumulators)
        .unwrap_or(0.0);
    panel_area + accumulators * accumulator_area
}

fn quality_name(ctx: &Context, level: usize) -> String {
    ctx.game
        .qualities
        .get(level)
        .cloned()
        .or_else(|| ctx.prototype.quality_order().get(level).cloned())
        .unwrap_or_else(|| NORMAL_QUALITY.to_string())
}

fn quality_level(ctx: &Context, name: &str) -> usize {
    ctx.game
        .qualities
        .iter()
        .position(|quality| quality == name)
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

fn default_quality_multiplier(ctx: &Context, quality: &str) -> f64 {
    quality_by_level(ctx, quality_level(ctx, quality))
        .map(|quality| quality.default_multiplier())
        .unwrap_or(1.0)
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
        .and_then(|record| record.component::<metatorio_data::FluidComponent>())
        .map(|fluid| fluid.default_temperature)
        .unwrap_or_default()
}

fn fluid_max_temperature(ctx: &Context, name: &str) -> f64 {
    ctx.prototype
        .get(PrototypeGroup::Fluid, name)
        .and_then(|record| record.component::<metatorio_data::FluidComponent>())
        .map(|fluid| fluid.max_temperature())
        .unwrap_or_default()
}

fn add_fluid_interval(temp: &mut TempFlow, name: &str, amount: f64, lower: f64, upper: f64) {
    temp.add(
        DualVar::Fluid {
            name: name.to_string(),
            temperature: [lower as i32, upper as i32],
        },
        amount,
    );
}

fn fluid_record<'a>(ctx: &'a Context, name: &str) -> Option<&'a metatorio_data::FluidComponent> {
    ctx.prototype
        .get(PrototypeGroup::Fluid, name)
        .and_then(|record| record.component())
}

fn item_record<'a>(ctx: &'a Context, name: &str) -> Option<&'a ItemComponent> {
    ctx.prototype
        .get(PrototypeGroup::Item, name)
        .and_then(|record| record.component())
}

fn entity_component<'a>(ctx: &'a Context, name: &str) -> Option<&'a EntityComponent> {
    ctx.prototype
        .entity(name)
        .and_then(|record| record.component())
}

/// 把明确燃料转换为 `FuelSpec`：`Fuel::Item` 用其自带品质，`Fuel::Fluid` 用
/// 名称 + 温度（None → 流体默认温度）。
fn explicit_fuel<'a>(ctx: &Context, fuel: Option<&'a Fuel>) -> Option<FuelSpec<'a>> {
    let fuel = fuel?;
    match fuel {
        Fuel::Item { item } => Some(FuelSpec::Item(ItemFuelSpec {
            name: item.id.as_str(),
            quality: item.quality.as_str(),
        })),
        Fuel::Fluid { fluid, temperature } => Some(FuelSpec::Fluid(FluidFuelSpec {
            fuel: fluid.as_str(),
            temperature: temperature
                .map(f64::from)
                .unwrap_or_else(|| fluid_temperature(ctx, fluid)),
        })),
    }
}

fn effective_energy_usage(usage: EnergyAmount, multiplier: f64) -> EnergyAmount {
    EnergyAmount {
        amount: usage.amount * multiplier,
    }
}

#[allow(clippy::too_many_arguments)]
fn add_energy(
    ctx: &Context,
    temp: &mut TempFlow,
    source: &EnergySource,
    usage: EnergyAmount,
    effects: &Effect,
    fuel: Option<&FuelSpec<'_>>,
    is_assembling_machine: bool,
    fulfillment: &mut f64,
) {
    for (key, value) in energy_source_as_flow(
        ctx,
        source,
        usage,
        effects,
        fuel,
        is_assembling_machine,
        fulfillment,
    ) {
        temp.add(key, value);
    }
}

fn add_machine_effects(effects: &mut Effect, receiver: Option<&metatorio_data::EffectReceiver>) {
    if let Some(receiver) = receiver {
        *effects = *effects + receiver.base_effect.unwrap_or_default();
    }
    *effects = effects.clamped();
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
        recipe.is_none_or(|recipe| recipe.allow_consumption),
    ) {
        effect.consumption = effect.consumption.max(0.0);
    }
    if !allowed(
        EffectType::Speed,
        recipe.is_none_or(|recipe| recipe.allow_speed),
    ) {
        effect.speed = effect.speed.min(0.0);
    }
    if !allowed(
        EffectType::Productivity,
        recipe.is_none_or(|recipe| recipe.allow_productivity),
    ) {
        effect.productivity = 0.0;
    }
    if !allowed(
        EffectType::Pollution,
        recipe.is_none_or(|recipe| recipe.allow_pollution),
    ) {
        effect.pollution = effect.pollution.max(0.0);
    }
    if !allowed(
        EffectType::Quality,
        recipe.is_none_or(|recipe| recipe.allow_quality),
    ) {
        effect.quality = effect.quality.min(0.0);
    }
    effect
}

fn recipe_output_quality(
    ctx: &Context,
    base: usize,
    item: &metatorio_data::types::ItemProduct,
    level: usize,
) -> usize {
    if !item.affected_by_quality {
        return bounded_quality(
            ctx,
            base,
            i32::from(item.quality_change),
            item.quality_min.as_ref(),
            item.quality_max.as_ref(),
        );
    }
    bounded_quality(
        ctx,
        level,
        i32::from(item.quality_change),
        item.quality_min.as_ref(),
        item.quality_max.as_ref(),
    )
}

fn expand_recipe(mechanic: &RecipeMechanic, ctx: &Context) -> Option<Flow> {
    let mut net = TempFlow::new();
    expand_recipe_into(mechanic, ctx, &mut net, None)?;
    Some(net.into_flow())
}

/// Physical machine ports before the solver cancels returned ingredients. The first
/// flow contains ingredients and energy, the second contains recipe products.
pub fn recipe_port_flows(mechanic: &RecipeMechanic, ctx: &Context) -> Option<(Flow, Flow)> {
    let mut inputs = TempFlow::new();
    let mut products = TempFlow::new();
    expand_recipe_into(mechanic, ctx, &mut inputs, Some(&mut products))?;
    Some((inputs.into_flow(), products.into_flow()))
}

fn expand_recipe_into(
    mechanic: &RecipeMechanic,
    ctx: &Context,
    temp: &mut TempFlow,
    products: Option<&mut TempFlow>,
) -> Option<()> {
    let recipe = ctx
        .prototype
        .get(PrototypeGroup::Recipe, &mechanic.recipe.id)
        .and_then(|record| record.component::<RecipeComponent>())?;
    let crafter = ctx.prototype.entity(&mechanic.machine.id)?;
    let machine = crafter.component::<CraftingMachineComponent>()?;
    if !machine.supports_recipe_fluid_input(recipe) {
        return None;
    }
    let recipe_time = if recipe.energy_required > 0.0 {
        recipe.energy_required
    } else {
        0.5
    };

    let recipe_quality = quality_level(ctx, &mechanic.recipe.quality);
    let mut effects = restrict_effect(
        mechanic
            .module_config
            .get_effect_for(ctx, machine.effect_receiver.as_ref()),
        machine.allowed_effects.as_ref(),
        Some(recipe),
    );
    effects.productivity += ctx
        .game
        .recipe_productivity
        .get(&mechanic.recipe.id)
        .copied()
        .unwrap_or_default();
    effects.pollution += recipe.emissions_multiplier - 1.0;
    add_machine_effects(&mut effects, machine.effect_receiver.as_ref());

    let speed_multiplier = machine
        .crafting_speed_quality_multiplier
        .get(&mechanic.machine.quality)
        .copied()
        .or_else(|| {
            quality_by_level(ctx, quality_level(ctx, &mechanic.machine.quality))
                .map(|q| q.crafting_machine_speed_multiplier())
        })
        .unwrap_or(1.0);
    let energy_multiplier = if machine.quality_affects_energy_usage {
        quality_by_level(ctx, quality_level(ctx, &mechanic.machine.quality))
            .map(|quality| quality.crafting_machine_energy_usage_multiplier)
            .unwrap_or(1.0)
    } else {
        1.0
    };

    let mut base_speed = machine.crafting_speed * speed_multiplier / recipe_time;
    let mut fulfillment = 1.0;
    let fuel = explicit_fuel(ctx, mechanic.fuel.as_ref());
    add_energy(
        ctx,
        temp,
        &machine.energy_source,
        effective_energy_usage(machine.energy_usage, energy_multiplier),
        &effects,
        fuel.as_ref(),
        true,
        &mut fulfillment,
    );

    let module_consumption = mechanic
        .module_config
        .get_consumption_for(ctx, machine.effect_receiver.as_ref());
    if module_consumption > 0.0 {
        temp.add(DualVar::Electricity, -module_consumption);
    }

    effects.productivity = effects.productivity.clamp(0.0, recipe.maximum_productivity);
    effects = effects.clamped();
    base_speed *= (1.0 + effects.speed).max(0.0);
    let scale = base_speed * fulfillment;

    for ingredient in &recipe.ingredients {
        match ingredient {
            Ingredient::Item(item) => {
                let item_quality = bounded_quality(
                    ctx,
                    recipe_quality,
                    i32::from(item.quality_change),
                    item.quality_min.as_ref(),
                    item.quality_max.as_ref(),
                );
                temp.add(
                    DualVar::Item(IdWithQuality::new(
                        &item.name,
                        quality_name(ctx, item_quality),
                    )),
                    -f64::from(item.amount) * scale,
                );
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
                add_fluid_interval(temp, &fluid.name, -fluid.amount * scale, lo, hi);
            }
        }
    }

    let temp = products.unwrap_or(temp);
    let quality_distribution =
        calc_quality_distribution(ctx, effects.quality, recipe_quality, quality_limit(ctx));
    if let Some(silo) = crafter.component::<RocketSiloComponent>() {
        let parts = silo.rocket_parts_required.max(1) as f64;
        if silo.launch_to_space_platforms {
            let lift_weight = if silo.lift_weight > 0.0 {
                silo.lift_weight
            } else {
                ctx.prototype.weight_constants().default_rocket_lift_weight
            };
            temp.add(DualVar::RocketWeightCapacity, lift_weight / parts * scale * (1.0 + effects.productivity));
        } else {
            let slots = silo
                .to_be_inserted_to_rocket_inventory_size
                .unwrap_or_default() as f64;
            temp.add(DualVar::RocketSlotCapacity, slots / parts * scale * (1.0 + effects.productivity));
        }
    } else {
        for result in &recipe.results {
            match result {
                Product::Item(item) => {
                    let output = item.normalized_output();
                    let amount = (output.base + output.productivity * effects.productivity) * scale;
                    for (level, probability) in quality_distribution.iter().copied().enumerate() {
                        if probability == 0.0 {
                            continue;
                        }
                        let output_quality =
                            recipe_output_quality(ctx, recipe_quality, item, level);
                        temp.add(
                            DualVar::Item(IdWithQuality::new(
                                &item.name,
                                quality_name(ctx, output_quality),
                            )),
                            amount * probability,
                        );
                    }
                }
                Product::Fluid(fluid) => {
                    let temperature = fluid
                        .temperature
                        .unwrap_or_else(|| fluid_temperature(ctx, &fluid.name));
                    let output = fluid.normalized_output();
                    add_fluid_interval(
                        temp,
                        &fluid.name,
                        (output.base + output.productivity * effects.productivity) * scale,
                        temperature,
                        temperature,
                    );
                }
            }
        }
    }
    Some(())
}

fn expand_mining(mechanic: &MiningMechanic, ctx: &Context) -> Option<Flow> {
    let machine_record = ctx.prototype.entity(&mechanic.machine.id)?;
    let machine = machine_record.component::<MiningDrillComponent>()?;
    let resource_record = ctx.prototype.entity(&mechanic.resource)?;
    let resource = resource_record.component::<EntityComponent>()?;
    if let Some(resource_type) = resource_record.component::<ResourceEntityComponent>()
        && !machine.resource_categories.is_empty()
        && !machine
            .resource_categories
            .contains(&resource_type.category)
    {
        return None;
    }
    let minable = resource.minable()?;
    if minable.mining_time <= 0.0 {
        return None;
    }

    let machine_quality = quality_level(ctx, &mechanic.machine.quality);
    let mut effects = restrict_effect(
        mechanic
            .module_config
            .get_effect_for(ctx, machine.effect_receiver.as_ref()),
        machine.allowed_effects.as_ref(),
        None,
    );
    effects.productivity += if machine.uses_force_mining_productivity_bonus {
        ctx.game.mining_productivity
    } else {
        0.0
    };
    add_machine_effects(&mut effects, machine.effect_receiver.as_ref());
    let drain_rate = machine.resource_drain_rate_percent.unwrap_or(100) as f64 / 100.0
        * quality_by_level(ctx, machine_quality)
            .map(|quality| quality.mining_drill_resource_drain_multiplier)
            .unwrap_or(1.0);

    let mut fulfillment = 1.0;
    let fuel = explicit_fuel(ctx, mechanic.fuel.as_ref());
    let mut temp = TempFlow::new();
    add_energy(
        ctx,
        &mut temp,
        &machine.energy_source,
        machine.energy_usage,
        &effects,
        fuel.as_ref(),
        false,
        &mut fulfillment,
    );

    let base_speed = machine.mining_speed / minable.mining_time;
    let scale = base_speed * (1.0 + effects.speed).max(0.0) * fulfillment;
    temp.add(
        DualVar::Entity(IdWithQuality::new(&mechanic.resource, NORMAL_QUALITY)),
        -scale * drain_rate,
    );

    let module_consumption = mechanic
        .module_config
        .get_consumption_for(ctx, machine.effect_receiver.as_ref());
    if module_consumption > 0.0 {
        temp.add(DualVar::Electricity, -module_consumption);
    }
    if let Some(fluid) = &minable.required_fluid {
        let amount = scale * minable.fluid_amount / 10.0;
        let default = fluid_temperature(ctx, fluid);
        let lower = machine
            .minimum_input_temperature
            .unwrap_or(default)
            .max(default);
        let upper = machine
            .maximum_input_temperature
            .unwrap_or_else(|| fluid_max_temperature(ctx, fluid));
        if upper < lower {
            return None;
        }
        add_fluid_interval(&mut temp, fluid, -amount, lower, upper);
    }

    let quality_distribution =
        calc_quality_distribution(ctx, effects.quality, 0, quality_limit(ctx));
    let add_item_output = |temp: &mut TempFlow, name: &str, amount: f64, distribution: &[f64]| {
        for (level, probability) in distribution.iter().copied().enumerate() {
            if probability > 0.0 {
                temp.add(
                    DualVar::Item(IdWithQuality::new(name, quality_name(ctx, level))),
                    amount * probability,
                );
            }
        }
    };

    if let Some(result) = &minable.result {
        let count = f64::from(minable.count.unwrap_or(1));
        add_item_output(
            &mut temp,
            result,
            scale * count * (1.0 + effects.productivity),
            &quality_distribution,
        );
    } else {
        for result in &minable.results {
            match result {
                Product::Item(item) => {
                    let output = item.normalized_output();
                    add_item_output(
                        &mut temp,
                        &item.name,
                        scale * (output.base + output.productivity * effects.productivity),
                        &quality_distribution,
                    );
                }
                Product::Fluid(fluid) => {
                    let output = fluid.normalized_output();
                    let temperature = fluid
                        .temperature
                        .unwrap_or_else(|| fluid_temperature(ctx, &fluid.name));
                    add_fluid_interval(
                        &mut temp,
                        &fluid.name,
                        scale * (output.base + output.productivity * effects.productivity),
                        temperature,
                        temperature,
                    );
                }
            }
        }
    }
    Some(temp.into_flow())
}

fn expand_spoil(mechanic: &SpoilMechanic, ctx: &Context) -> Option<Flow> {
    let item = item_record(ctx, &mechanic.item.id)?;
    if item.spoil_ticks.unwrap_or_default() == 0 {
        return None;
    }

    let base_quality = quality_level(ctx, &mechanic.item.quality);
    let spoil_rate = 60.0
        / (f64::from(item.spoil_ticks.unwrap_or_default())
            * quality_by_level(ctx, base_quality)
                .map(|quality| quality.spoil_ticks_multiplier())
                .unwrap_or(1.0));
    let output_quality = bounded_quality(
        ctx,
        base_quality,
        i32::from(item.spoil_quality_change.unwrap_or_default()),
        item.spoil_quality_min.as_ref(),
        item.spoil_quality_max.as_ref(),
    );
    let mut temp = TempFlow::new();
    temp.add(DualVar::Item(mechanic.item.clone()), -spoil_rate);
    if let Some(result) = &item.spoil_result {
        temp.add(
            DualVar::Item(IdWithQuality::new(
                result,
                quality_name(ctx, output_quality),
            )),
            spoil_rate,
        );
    }
    Some(temp.into_flow())
}

fn expand_tile_extract(mechanic: &TileExtractMechanic, ctx: &Context) -> Option<Flow> {
    // **地格决定产出什么流体，机械决定速率。** 原版 offshore-pump 的 `fluid_box`
    // 没有 filter——抽什么由地格决定（`TileComponent.fluid`），所以两者必须分开配。
    let tile = ctx
        .prototype
        .get(PrototypeGroup::Tile, &mechanic.tile)
        .and_then(|record| record.component::<TileComponent>())?;
    let fluid_name = tile.fluid.clone()?;
    let fluid = fluid_record(ctx, &fluid_name)?;
    let pump = ctx
        .prototype
        .entity(&mechanic.machine.id)
        .and_then(|record| record.component::<OffshorePumpComponent>())?;

    // `pumping_speed` 是「单位/刻」，×60 换成每秒；温度用该流体的默认温度。
    // 原版 offshore-pump 的 `energy_source` 是 `void`——它不耗电，所以这里不计能耗。
    let temperature = fluid.default_temperature as i32;
    let mut temp = TempFlow::new();
    add_fluid_interval(
        &mut temp,
        &fluid_name,
        pump.pumping_speed * 60.0,
        f64::from(temperature),
        f64::from(temperature),
    );
    temp.scale(default_quality_multiplier(ctx, &mechanic.machine.quality));
    Some(temp.into_flow())
}

fn expand_tile_dispose(mechanic: &TileDisposeMechanic, ctx: &Context) -> Option<Flow> {
    // 只有带 `destroys_dropped_items` 的地格能销毁东西（原版的岩浆），
    // 所以地格必须显式指定、且必须校验——不是随便找个地格就能扔。
    let tile = ctx
        .prototype
        .get(PrototypeGroup::Tile, &mechanic.tile)
        .and_then(|record| record.component::<TileComponent>())?;
    if mechanic.tile != "empty-space" && !tile.destroys_dropped_items {
        return None;
    }
    item_record(ctx, &mechanic.item.id)?;

    // 消耗 1 单位/秒的物品，没有产出。成本由 `instance_cost` 给
    // （1/16 格 每（个/秒），见那里的注释）。
    let mut temp = TempFlow::new();
    temp.add(DualVar::Item(mechanic.item.clone()), -1.0);
    Some(temp.into_flow())
}

fn expand_plant(mechanic: &PlantMechanic, ctx: &Context) -> Option<Flow> {
    let seed = item_record(ctx, &mechanic.seed.id)?;
    let plant_name = seed.plant_result.as_deref()?;
    let plant = ctx
        .prototype
        .entity(plant_name)
        .and_then(|record| record.component::<PlantComponent>())?;
    if plant.growth_ticks == 0 {
        return None;
    }
    let rate = 60.0 / plant.growth_ticks as f64;
    let mut temp = TempFlow::new();
    temp.add(DualVar::Item(mechanic.seed.clone()), -rate);
    for (name, amount) in &plant.harvest_emissions {
        temp.add(DualVar::Pollution { name: name.clone() }, amount * rate);
    }

    if let Some(entity) = entity_component(ctx, plant_name)
        && let Some(minable) = entity.minable()
    {
        add_minable_outputs(&mut temp, ctx, minable, rate, NORMAL_QUALITY);
    }
    Some(temp.into_flow())
}

fn add_minable_outputs(
    temp: &mut TempFlow,
    ctx: &Context,
    minable: &MinableProperties,
    scale: f64,
    quality: &str,
) {
    if let Some(result) = &minable.result {
        temp.add(
            DualVar::Item(IdWithQuality::new(result, quality)),
            scale * f64::from(minable.count.unwrap_or(1)),
        );
        return;
    }
    for result in &minable.results {
        match result {
            Product::Item(item) => temp.add(
                DualVar::Item(IdWithQuality::new(&item.name, quality)),
                scale * item.normalized_output().base,
            ),
            Product::Fluid(fluid) => {
                let temperature = fluid
                    .temperature
                    .unwrap_or_else(|| fluid_temperature(ctx, &fluid.name));
                add_fluid_interval(
                    temp,
                    &fluid.name,
                    scale * fluid.normalized_output().base,
                    temperature,
                    temperature,
                );
            }
        }
    }
}

fn expand_item_fuel(mechanic: &ItemFuelMechanic, ctx: &Context) -> Option<Flow> {
    let item = item_record(ctx, &mechanic.item.id)?;
    let fuel_value = item.fuel_value().amount;
    if fuel_value <= 0.0 || item.fuel_categories.is_empty() {
        return None;
    }
    let has_burnt_result = !item.burnt_result.is_empty();
    let mut temp = TempFlow::new();
    temp.add(DualVar::Item(mechanic.item.clone()), -1.0);
    // 燃料物品可声明多个燃料类别：以完整类别集合作为供给键。与 burner
    // 需求键的兼容性（两集合**有重叠**即兼容）由求解器的零成本转换流
    // 表达；供给与需求分列两种 DualVar，避免重叠关系被传递桥接。
    temp.add(
        DualVar::ItemFuelSupply {
            category: item.fuel_categories.clone(),
            has_burnt_result,
        },
        fuel_value,
    );
    if has_burnt_result {
        temp.add(
            DualVar::Item(IdWithQuality::new(
                &item.burnt_result,
                mechanic.item.quality.clone(),
            )),
            1.0,
        );
    }
    Some(temp.into_flow())
}

fn rocket_silo<'a>(ctx: &'a Context, weight_mode: bool) -> Option<&'a RocketSiloComponent> {
    ctx.prototype
        .group(PrototypeGroup::Entity)
        .find_map(|record| {
            let silo = record.component::<RocketSiloComponent>()?;
            (silo.launch_to_space_platforms == weight_mode).then_some(silo)
        })
}

fn expand_item_launch(mechanic: &ItemLaunchMechanic, ctx: &Context) -> Option<Flow> {
    let item = item_record(ctx, &mechanic.item.id)?;
    if item.rocket_launch_products.is_empty() {
        return None;
    }
    let silo = rocket_silo(ctx, mechanic.weight_mode)?;

    let (item_count, capacity, capacity_var) = if mechanic.weight_mode {
        let weight = ctx
            .prototype
            .item_weight(&mechanic.item.id)
            .map(|value| value.weight)
            .unwrap_or(ctx.prototype.weight_constants().default_item_weight);
        let lift_weight = if silo.lift_weight > 0.0 {
            silo.lift_weight
        } else {
            ctx.prototype.weight_constants().default_rocket_lift_weight
        };
        if weight <= 0.0 || lift_weight <= 0.0 {
            return None;
        }
        let item_count = (lift_weight / weight).floor();
        if item_count < 1.0 {
            return None;
        }
        (item_count, lift_weight, DualVar::RocketWeightCapacity)
    } else {
        let slots = silo
            .to_be_inserted_to_rocket_inventory_size
            .unwrap_or_default();
        if slots == 0 || item.stack_size == 0 {
            return None;
        }
        (
            f64::from(slots) * f64::from(item.stack_size),
            f64::from(slots),
            DualVar::RocketSlotCapacity,
        )
    };

    let mut temp = TempFlow::new();
    temp.add(DualVar::Item(mechanic.item.clone()), -item_count);
    temp.add(capacity_var, -capacity);
    for product in &item.rocket_launch_products {
        temp.add(
            DualVar::Item(IdWithQuality::new(
                &product.name,
                mechanic.item.quality.clone(),
            )),
            product.normalized_output().base * item_count,
        );
    }
    Some(temp.into_flow())
}

fn expand_generator(mechanic: &GeneratorMechanic, ctx: &Context) -> Option<Flow> {
    let generator = ctx
        .prototype
        .entity(&mechanic.generator.id)
        .and_then(|record| record.component::<GeneratorComponent>())?;
    let fluid_name = generator
        .fluid_box
        .filter
        .as_deref()
        .unwrap_or(&mechanic.fluid);
    let fluid = fluid_record(ctx, fluid_name)?;
    // 燃料型发电机（burns_fluid = true）的出力只取决于 fluid.fuel_value，与温度
    // **无关**：它的输入就是"任意温度的燃料流体"，所以用**一个覆盖整个可行温度
    // 区间**的变量，具体温度交给辅助的温度转换去挑（枚举层因此只需一个候选）。
    // 温度型发电机（burns_fluid = false）出力随温度变化，必须钉在一个点上。
    let (lower, upper) = match mechanic.temperature {
        Some(temperature) => (f64::from(temperature), f64::from(temperature)),
        None if generator.burns_fluid => (
            generator
                .minimum_input_temperature
                .unwrap_or(fluid.default_temperature)
                .max(fluid.default_temperature),
            generator
                .maximum_input_temperature
                .unwrap_or_else(|| fluid.max_temperature())
                .min(fluid.max_temperature()),
        ),
        None => (fluid.default_temperature, fluid.default_temperature),
    };
    if upper < lower {
        return None;
    }
    let output = generator.get_output(fluid_name, fluid, lower);
    let mut temp = TempFlow::new();
    add_fluid_interval(
        &mut temp,
        fluid_name,
        -output.fluid_used_per_second,
        lower,
        upper,
    );
    temp.add(DualVar::Electricity, output.power_per_second);
    add_generator_spent_fluid(
        &mut temp,
        ctx,
        generator,
        fluid,
        output.fluid_used_per_second,
    );
    for (name, amount) in &generator.energy_source.emissions_per_minute {
        temp.add(DualVar::Pollution { name: name.clone() }, amount / 60.0);
    }
    temp.scale(default_quality_multiplier(ctx, &mechanic.generator.quality));
    Some(temp.into_flow())
}

fn add_generator_spent_fluid(
    temp: &mut TempFlow,
    ctx: &Context,
    generator: &GeneratorComponent,
    input: &metatorio_data::FluidComponent,
    used: f64,
) {
    let spent = generator
        .spent_fluid
        .as_ref()
        .or(input.spent_fluid.as_ref());
    let Some(spent) = spent else {
        return;
    };
    if spent.amount <= 0.0 || spent.name.is_empty() {
        return;
    }
    let temperature = fluid_temperature(ctx, &spent.name);
    add_fluid_interval(
        temp,
        &spent.name,
        used * spent.amount,
        temperature,
        temperature,
    );
}

/// The grade and sustainable throughput for a heat-powered boiler.
/// A hot input fluid is independent of the heat network's temperature.
pub fn boiler_heat_load(
    ctx: &Context,
    boiler: &BoilerComponent,
    mechanic: &BoilerMechanic,
) -> Option<crate::energy::HeatLoad> {
    let EnergySource::Heat(source) = &boiler.energy_source else {
        return None;
    };
    Some(crate::energy::heat_load(
        source,
        boiler.energy_consumption.amount
            * default_quality_multiplier(ctx, &mechanic.boiler.quality),
        mechanic.heat_temperature,
    ))
}

fn expand_boiler(mechanic: &BoilerMechanic, ctx: &Context) -> Option<Flow> {
    let boiler = ctx
        .prototype
        .entity(&mechanic.boiler.id)
        .and_then(|record| record.component::<BoilerComponent>())?;
    let input_name = boiler
        .fluid_box
        .filter
        .as_deref()
        .unwrap_or(&mechanic.fluid);
    let input_fluid = fluid_record(ctx, input_name)?;
    let input_temperature = mechanic
        .temperature
        .map(f64::from)
        .unwrap_or(input_fluid.default_temperature);
    if boiler
        .minimum_input_temperature
        .is_some_and(|min| input_temperature < min)
        || boiler
            .maximum_input_temperature
            .is_some_and(|max| input_temperature > max)
    {
        return None;
    }
    let fuel = explicit_fuel(ctx, mechanic.fuel.as_ref());
    let mut fulfillment = 1.0;
    let mut temp = TempFlow::new();
    if let EnergySource::Heat(source) = &boiler.energy_source {
        let load = boiler_heat_load(ctx, boiler, mechanic)?;
        if load.fraction <= 0. {
            return None;
        }
        // Quality scales both the heat draw and steam output below. Apply the
        // fraction here, once, to the unscaled power and fluid rates.
        for (key, value) in crate::energy::heat_flow(
            source,
            boiler.energy_consumption.amount * 60.,
            &Effect::default(),
            load,
            &mut fulfillment,
        ) {
            temp.add(key, value);
        }
    } else {
        add_energy(
            ctx,
            &mut temp,
            &boiler.energy_source,
            boiler.energy_consumption,
            &Effect::default(),
            fuel.as_ref(),
            false,
            &mut fulfillment,
        );
    }

    match boiler.mode.unwrap_or(BoilerMode::HeatFluidInside) {
        BoilerMode::HeatFluidInside => {
            // 连续加热：**同一个流体**从输入温度升到输出温度（原型不换流体，
            // 也不声明 target_temperature）。输出温度可以任选——升得越高，
            // 同样的功率能推动的流量越小：流量 = 功率 / (比热容 × 温差)。
            // 未指定时用流体的最高温度（原版语义：fluid in the fluid box is
            // continuously heated up to its max_temperature）。
            let output_temperature = mechanic
                .output_temperature
                .map(f64::from)
                .unwrap_or_else(|| input_fluid.max_temperature());
            let temperature_difference = output_temperature - input_temperature;
            let capacity = input_fluid.heat_capacity().amount;
            if temperature_difference <= 0.0 || capacity <= 0.0 {
                return None;
            }
            let amount = boiler.energy_consumption.amount * 60.0 * fulfillment
                / capacity
                / temperature_difference;
            add_fluid_interval(
                &mut temp,
                input_name,
                -amount,
                input_temperature,
                input_temperature,
            );
            add_fluid_interval(
                &mut temp,
                input_name,
                amount,
                output_temperature,
                output_temperature,
            );
        }
        BoilerMode::OutputToSeparatePipe => {
            let output_name = boiler
                .output_fluid_box
                .filter
                .as_deref()
                .unwrap_or(input_name);
            let output_fluid = fluid_record(ctx, output_name)?;
            let output = boiler.heating_output(input_fluid, output_fluid, input_temperature)?;
            add_fluid_interval(
                &mut temp,
                input_name,
                -output.input_amount_per_second * fulfillment,
                input_temperature,
                input_temperature,
            );
            add_fluid_interval(
                &mut temp,
                output_name,
                output.output_amount_per_second * fulfillment,
                output.output_temperature,
                output.output_temperature,
            );
        }
    }
    temp.scale(default_quality_multiplier(ctx, &mechanic.boiler.quality));
    Some(temp.into_flow())
}

fn expand_solar(mechanic: &SolarMechanic, ctx: &Context) -> Option<Flow> {
    let balance = solar_balance(ctx, mechanic)?;
    if balance.average_power <= 0.0 {
        return None;
    }
    let mut temp = TempFlow::new();
    temp.add(DualVar::Electricity, balance.average_power);
    Some(temp.into_flow())
}

/// 太阳能配平信息：界面、LP 出力与设备成本共用同一计算。
///
/// 昼夜结构（[Factorio 官方默认](https://wiki.factorio.com/Game-day)，
/// 与实测 dawn=0.75/dusk=0.25/morning=0.55/evening=0.45 一致）：
/// 白天（满日照）50%、黄昏/黎明各 20%（性能线性渐变）、夜晚 10%。
/// sympy 精确积分（scripts/solar_balance_check.py）：
///   周期平均性能 = 7/10×performance_at_day + 3/10×performance_at_night
///   （默认 day=1/night=0 时为 0.7）
///   周期溢出总电量 = 21/125 × 峰值功率 × 周期秒 × (perf_day − perf_night)
///   即 0.168 × Δ。验证：60 kW × 420 s × 0.168 = 4.234 MJ ÷ 5 MJ ≈ 0.847，
///   与社区 25:21 ≈ 0.84 的配比吻合。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SolarBalance {
    /// 轨道持续满日照，无需蓄电器。
    pub continuous_daylight: bool,
    /// 满日照峰值功率（J/s，含星球太阳能系数与品质倍率）。
    pub peak_power: f64,
    /// 稳定出力（W）：地面按昼夜加权，轨道按白天性能。
    pub average_power: f64,
    /// 一个昼夜周期的秒数。
    pub cycle_seconds: f64,
    /// 一个周期溢出的总电量（J）——蓄电器需要储存的能量。
    pub surplus_per_cycle: f64,
    /// 单台蓄电器品质生效容量（J）；不需要储能时为 0。
    pub accumulator_capacity: f64,
    /// 推荐蓄电器数量（每块面板）= surplus / capacity。
    pub recommended_accumulators: f64,
}

/// 计算太阳能机制的配平信息；仅需要储能时才要求有效蓄电器。
pub fn solar_balance(ctx: &Context, mechanic: &SolarMechanic) -> Option<SolarBalance> {
    let panel = ctx
        .prototype
        .entity(&mechanic.solar_panel.id)
        .and_then(|record| record.component::<SolarPanelComponent>())?;
    let quality = default_quality_multiplier(ctx, &mechanic.solar_panel.quality);
    let coefficient = solar_coefficient(ctx, panel).max(0.0);
    let peak = panel.production.amount * 60.0 * coefficient * quality;
    // 自定义性能曲线：昼夜各段按 performance 加权（不能直接用 0.7）。
    let perf_day = panel.performance_at_day;
    let perf_night = panel.performance_at_night;
    let continuous = ctx.game.solar_continuous_daylight || ctx.game.day_night_cycle == 0.0;
    let average = peak
        * if continuous {
            perf_day
        } else {
            0.7 * perf_day + 0.3 * perf_night
        };
    let cycle_seconds = if continuous {
        0.0
    } else {
        ctx.game.day_night_cycle.max(0.0) / 60.0
    };
    // 蓄电器需储能量 = 21/125 × 峰值 × 周期 × |perf_day − perf_night|：
    // 无论白天还是夜晚性能更高，昼夜波动都需要储能（只取幅度）。
    let surplus = 0.168 * peak * cycle_seconds * (perf_day - perf_night).abs();
    let capacity = if surplus > 0.0 {
        let accumulator = ctx
            .prototype
            .entity(&mechanic.accumulator.id)
            .and_then(|record| record.component::<AccumulatorComponent>())?;
        let multiplier = ctx
            .prototype
            .get(PrototypeGroup::Quality, &mechanic.accumulator.quality)
            .and_then(|record| record.component::<metatorio_data::QualityComponent>())
            .map_or(1.0, |quality| quality.accumulator_capacity_multiplier());
        let capacity = accumulator
            .energy_source
            .buffer_capacity
            .map_or(0.0, |energy| energy.amount)
            * multiplier;
        if capacity <= 0.0 || !capacity.is_finite() {
            return None;
        }
        capacity
    } else {
        0.0
    };
    Some(SolarBalance {
        continuous_daylight: continuous,
        peak_power: peak,
        average_power: average,
        cycle_seconds,
        surplus_per_cycle: surplus,
        accumulator_capacity: capacity,
        recommended_accumulators: if capacity > 0.0 {
            surplus / capacity
        } else {
            0.0
        },
    })
}

/// 自定义面板属性会覆盖常规地面/轨道太阳能倍率。
fn solar_coefficient(ctx: &Context, panel: &SolarPanelComponent) -> f64 {
    if panel.solar_coefficient_property == "solar-power" {
        return ctx.game.solar_power_multiplier;
    }
    let default = ctx
        .prototype
        .get(
            PrototypeGroup::SurfaceProperty,
            &panel.solar_coefficient_property,
        )
        .and_then(|record| record.component::<metatorio_data::SurfacePropertyComponent>())
        .map(|property| property.default_value);
    match default {
        Some(default) if default > 0.0 => {
            ctx.game
                .surface_properties
                .get(&panel.solar_coefficient_property)
                .copied()
                .unwrap_or(default)
                / default
        }
        _ => 0.0,
    }
}

fn expand_reactor(mechanic: &ReactorMechanic, ctx: &Context) -> Option<Flow> {
    let reactor = ctx
        .prototype
        .entity(&mechanic.reactor.id)
        .and_then(|record| record.component::<ReactorComponent>())?;
    if !reactor.can_supply_heat() {
        return None;
    }
    let fuel = explicit_fuel(ctx, mechanic.fuel.as_ref());
    if let EnergySource::Burner(source) = &reactor.energy_source
        && !valid_burner_fuel(ctx, source, fuel.as_ref())
    {
        return None;
    }
    let mut temp = TempFlow::new();
    let mut fulfillment = 1.0;
    add_energy(
        ctx,
        &mut temp,
        &reactor.energy_source,
        reactor.consumption,
        &Effect::default(),
        fuel.as_ref(),
        false,
        &mut fulfillment,
    );

    let neighbour_multiplier = 1.0
        + f64::from(mechanic.neighbours.unwrap_or_else(|| {
            metatorio_data::fusion::reactor_neighbours(
                &ctx.game.reactor_neighbours,
                &mechanic.reactor.id,
            )
        })) * reactor.neighbour_bonus;
    let requested_heat = reactor.consumption.amount * 60.0 * neighbour_multiplier * fulfillment;
    let max_transfer = reactor.heat_buffer.max_transfer.amount * 60.0;
    let heat = if max_transfer > 0.0 {
        requested_heat.min(max_transfer)
    } else {
        requested_heat
    };
    temp.add(DualVar::heat_at(reactor.heat_buffer.max_temperature), heat);
    temp.scale(default_quality_multiplier(ctx, &mechanic.reactor.quality));
    Some(temp.into_flow())
}

/// 流体燃料机制：燃烧 1 单位热值流体 → `fluid_value` 焦耳的流体燃料
/// 抽象能量（数值单位 J/s，与 energy.rs 一致；复刻原版
/// FluidFuelInstance::as_flow 的语义，去掉其 ×60 时间刻度）。
fn expand_fluid_fuel(mechanic: &FluidFuelMechanic, ctx: &Context) -> Option<Flow> {
    let fluid = fluid_record(ctx, &mechanic.fluid)?;
    let fuel_value = fluid.fuel_value().amount;
    if fuel_value <= 0.0 {
        return None;
    }
    // 燃料只看热值、与温度**无关**：用一个覆盖整个可行温度区间的变量，
    // 具体温度交给辅助的温度转换去挑（与燃料型发电机同一范式）。
    let mut temp = TempFlow::new();
    add_fluid_interval(
        &mut temp,
        &mechanic.fluid,
        -1.0,
        fluid.default_temperature,
        fluid.max_temperature(),
    );
    temp.add(
        DualVar::FluidFuel {
            filter: mechanic.fluid.clone(),
        },
        fuel_value,
    );
    Some(temp.into_flow())
}

/// 流体热量机制：把 1 单位高于默认温度的流体提取为
/// `heat_capacity × (温度 - 默认温度)` 焦耳的流体热量抽象能量
/// （数值单位 J/s，与 energy.rs 一致；复刻原版 FluidHeatInstance::as_flow
/// 的语义，去掉其 ×60 时间刻度；温度不高于默认温度时不产热）。
fn expand_fluid_heat(mechanic: &FluidHeatMechanic, ctx: &Context) -> Option<Flow> {
    let fluid = fluid_record(ctx, &mechanic.fluid)?;
    let temperature = mechanic
        .temperature
        .map(f64::from)
        .unwrap_or(fluid.default_temperature);
    if temperature <= fluid.default_temperature {
        return None;
    }
    let heat_capacity = fluid.heat_capacity().amount;
    let mut temp = TempFlow::new();
    add_fluid_interval(&mut temp, &mechanic.fluid, -1.0, temperature, temperature);
    temp.add(
        DualVar::FluidHeat {
            filter: mechanic.fluid.clone(),
        },
        heat_capacity * (temperature - fluid.default_temperature),
    );
    Some(temp.into_flow())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solar_expands_to_average_day_night_power() {
        // 太阳能板 60 kW 峰值（60000 W → 1000 J/tick）；蓄电器 5 MJ。
        let dump = serde_json::json!({
            "solar-panel": {
                "solar-panel": {
                    "name": "solar-panel",
                    "production": "60kW",
                    "performance_at_day": 1.0,
                    "performance_at_night": 0.0
                }
            },
            "accumulator": {
                "accumulator": {
                    "name": "accumulator",
                    "energy_source": { "type": "electric", "buffer_capacity": "5MJ" }
                }
            },
            "quality": {
                "normal": { "name": "normal", "level": 0 }
            }
        });
        let store = metatorio_data::store::PrototypeStore::load(&dump).expect("dump 加载失败");
        let game = crate::context::GameState {
            qualities: vec!["normal".to_string()],
            max_quality: 0,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let mechanic = Mechanic::Solar(SolarMechanic {
            solar_panel: IdWithQuality::new("solar-panel", "normal"),
            accumulator: IdWithQuality::new("accumulator", "normal"),
        });
        let expansion = expand([(0u32, &mechanic)], &ctx);
        assert_eq!(expansion.variables.len(), 1);
        let electricity = expansion.variables[0]
            .flow
            .get(&DualVar::Electricity)
            .copied()
            .expect("太阳能展开应产出电力");
        // 60 kW 峰值 × 0.7 平均 = 42 kW = 42000 J/s
        assert!(
            (electricity - 42000.0).abs() < 1e-6,
            "electricity = {electricity}"
        );
    }

    #[test]
    fn solar_uses_planet_solar_multiplier() {
        let dump = serde_json::json!({
            "solar-panel": {
                "solar-panel": {
                    "name": "solar-panel",
                    "production": "60kW"
                }
            },
            "accumulator": {
                "accumulator": {
                    "name": "accumulator",
                    "energy_source": { "type": "electric", "buffer_capacity": "5MJ" }
                }
            },
            "quality": {
                "normal": { "name": "normal", "level": 0 }
            }
        });
        let store = metatorio_data::store::PrototypeStore::load(&dump).expect("dump 加载失败");
        // 模拟一颗太阳能系数 0.5 的星球（如昏暗地表）。
        let game = crate::context::GameState {
            qualities: vec!["normal".to_string()],
            max_quality: 0,
            solar_power_multiplier: 0.5,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let mechanic = Mechanic::Solar(SolarMechanic {
            solar_panel: IdWithQuality::new("solar-panel", "normal"),
            accumulator: IdWithQuality::new("accumulator", "normal"),
        });
        let expansion = expand([(0u32, &mechanic)], &ctx);
        let electricity = expansion.variables[0]
            .flow
            .get(&DualVar::Electricity)
            .copied()
            .expect("太阳能展开应产出电力");
        // 60 kW × 0.7 × 0.5 = 21 kW = 21000 J/s
        assert!(
            (electricity - 21000.0).abs() < 1e-6,
            "electricity = {electricity}"
        );
    }

    /// 太阳能单位成本 = 面板面积 + 所需蓄电器面积（依赖表面系数；不同表面不同）。
    #[test]
    fn solar_cost_includes_accumulators_and_follows_surface() {
        let dump = serde_json::json!({
            "solar-panel": {
                "solar-panel": {
                    "name": "solar-panel",
                    "production": "60kW",
                    "collision_box": [[-1, -1], [1, 1]]
                }
            },
            "accumulator": {
                "accumulator": {
                    "name": "accumulator",
                    "energy_source": { "type": "electric", "buffer_capacity": "5MJ" },
                    "collision_box": [[-0.5, -0.5], [0.5, 0.5]]
                }
            },
            "quality": {
                "normal": { "name": "normal", "level": 0 }
            }
        });
        let store = metatorio_data::store::PrototypeStore::load(&dump).expect("dump 加载失败");
        let sm = SolarMechanic {
            solar_panel: IdWithQuality::new("solar-panel", "normal"),
            accumulator: IdWithQuality::new("accumulator", "normal"),
        };
        let mechanic = Mechanic::Solar(sm.clone());
        let cost_at = |coefficient: f64| {
            let game = crate::context::GameState {
                qualities: vec!["normal".to_string()],
                max_quality: 0,
                solar_power_multiplier: coefficient,
                ..Default::default()
            };
            let ctx = Context::new(&store, &game);
            let expansion = expand([(0u32, &mechanic)], &ctx);
            let balance = solar_balance(&ctx, &sm).expect("配平应可计算");
            (
                expansion.variables[0].cost,
                balance.recommended_accumulators,
            )
        };
        // 面板面积 = 2×2 = 4，蓄电器面积 = 1×1 = 1；成本 = 面板面积 + 蓄电器数×蓄电器面积。
        let (c1, acc1) = cost_at(1.0);
        let expected1 = 4.0 + acc1 * 1.0;
        assert!(
            (c1 - expected1).abs() < 1e-6,
            "c1={c1} expected1={expected1}"
        );
        assert!(c1 > 4.0, "太阳能成本应含蓄电器面积（大于面板面积 4）");
        // 表面系数更低 → 每面板蓄电器需求更少（周期盈余随峰值同比缩小）→ 成本不同。
        let (c05, acc05) = cost_at(0.5);
        assert!(
            acc05 < acc1,
            "低倍率下每面板蓄电器需求应更少: {acc05} vs {acc1}"
        );
        assert!((c05 - (4.0 + acc05)).abs() < 1e-6, "c05={c05}");
        assert!((c05 - c1).abs() > 1e-6, "不同表面系数下太阳能成本应不同");
    }

    #[test]
    fn solar_balance_matches_community_accumulator_ratio() {
        let dump = serde_json::json!({
            "solar-panel": {
                "solar-panel": {
                    "name": "solar-panel",
                    "production": "60kW"
                }
            },
            "accumulator": {
                "accumulator": {
                    "name": "accumulator",
                    "energy_source": { "type": "electric", "buffer_capacity": "5MJ" }
                }
            },
            "quality": {
                "normal": { "name": "normal", "level": 0 }
            }
        });
        let store = metatorio_data::store::PrototypeStore::load(&dump).expect("dump 加载失败");
        let game = crate::context::GameState {
            qualities: vec!["normal".to_string()],
            max_quality: 0,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let mechanic = SolarMechanic {
            solar_panel: IdWithQuality::new("solar-panel", "normal"),
            accumulator: IdWithQuality::new("accumulator", "normal"),
        };
        let balance = solar_balance(&ctx, &mechanic).expect("配平信息应可计算");
        // 峰值 60 kW，平均 42 kW（默认 day=1/night=0 → 0.7）。
        assert!((balance.peak_power - 60000.0).abs() < 1e-6);
        assert!((balance.average_power - 42000.0).abs() < 1e-6);
        // 默认昼夜周期 25200 ticks = 420 s。
        assert!((balance.cycle_seconds - 420.0).abs() < 1e-9);
        // 周期溢出总电量 = 21/125 × 峰值 × 周期 = 4.2336 MJ。
        assert!((balance.surplus_per_cycle - 4_233_600.0).abs() < 1e-3);
        // 蓄电器 5 MJ → 每块面板约 0.847 个（社区标准 0.84）。
        assert!((balance.recommended_accumulators - 0.847).abs() < 0.01);
        assert!((balance.accumulator_capacity - 5_000_000.0).abs() < 1e-6);
    }

    #[test]
    fn solar_balance_respects_custom_performance_curve() {
        // 自定义原型：夜间仍保持 50% 出力（performance_at_night = 0.5）。
        let dump = serde_json::json!({
            "solar-panel": {
                "custom-solar-panel": {
                    "name": "custom-solar-panel",
                    "production": "60kW",
                    "performance_at_day": 1.0,
                    "performance_at_night": 0.5
                }
            },
            "accumulator": {
                "accumulator": {
                    "name": "accumulator",
                    "energy_source": { "type": "electric", "buffer_capacity": "5MJ" }
                }
            },
            "quality": {
                "normal": { "name": "normal", "level": 0 }
            }
        });
        let store = metatorio_data::store::PrototypeStore::load(&dump).expect("dump 加载失败");
        let game = crate::context::GameState {
            qualities: vec!["normal".to_string()],
            max_quality: 0,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let mechanic = SolarMechanic {
            solar_panel: IdWithQuality::new("custom-solar-panel", "normal"),
            accumulator: IdWithQuality::new("accumulator", "normal"),
        };
        let balance = solar_balance(&ctx, &mechanic).expect("配平信息应可计算");
        // 平均 = 峰值 × (0.7×1 + 0.3×0.5) = 0.85 × 60 kW = 51 kW。
        assert!((balance.average_power - 51000.0).abs() < 1e-6);
        // 盈余 = 21/125 × 60000 × 420 × (1 − 0.5) = 2.1168 MJ。
        assert!((balance.surplus_per_cycle - 2_116_800.0).abs() < 1e-3);
        // 推荐蓄电器数减半。
        assert!((balance.recommended_accumulators - 0.4234).abs() < 0.01);
    }

    #[test]
    fn solar_balance_handles_night_stronger_than_day() {
        // 反向性能曲线（performance_at_night > performance_at_day）：
        // 平均按加权仍正确，蓄电器储能只取波动幅度（|Δ|）。
        let dump = serde_json::json!({
            "solar-panel": {
                "night-solar-panel": {
                    "name": "night-solar-panel",
                    "production": "60kW",
                    "performance_at_day": 0.4,
                    "performance_at_night": 1.0
                }
            },
            "accumulator": {
                "accumulator": {
                    "name": "accumulator",
                    "energy_source": { "type": "electric", "buffer_capacity": "5MJ" }
                }
            },
            "quality": {
                "normal": { "name": "normal", "level": 0 }
            }
        });
        let store = metatorio_data::store::PrototypeStore::load(&dump).expect("dump 加载失败");
        let game = crate::context::GameState {
            qualities: vec!["normal".to_string()],
            max_quality: 0,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let mechanic = SolarMechanic {
            solar_panel: IdWithQuality::new("night-solar-panel", "normal"),
            accumulator: IdWithQuality::new("accumulator", "normal"),
        };
        let balance = solar_balance(&ctx, &mechanic).expect("配平信息应可计算");
        // 平均 = 峰值 × (0.7×0.4 + 0.3×1.0) = 0.58 × 60 kW = 34.8 kW。
        assert!((balance.average_power - 34800.0).abs() < 1e-6);
        // 盈余 = 21/125 × 60000 × 420 × |0.4 − 1.0| = 2.54016 MJ。
        assert!((balance.surplus_per_cycle - 2_540_160.0).abs() < 1e-3);
        assert!(balance.surplus_per_cycle > 0.0, "波动幅度应产生正储能需求");
    }

    #[test]
    fn solar_expands_with_custom_performance_curve() {
        let dump = serde_json::json!({
            "solar-panel": {
                "custom-solar-panel": {
                    "name": "custom-solar-panel",
                    "production": "60kW",
                    "performance_at_day": 1.0,
                    "performance_at_night": 0.5
                }
            },
            "accumulator": {
                "accumulator": {
                    "name": "accumulator",
                    "energy_source": { "type": "electric", "buffer_capacity": "5MJ" }
                }
            },
            "quality": {
                "normal": { "name": "normal", "level": 0 }
            }
        });
        let store = metatorio_data::store::PrototypeStore::load(&dump).expect("dump 加载失败");
        let game = crate::context::GameState {
            qualities: vec!["normal".to_string()],
            max_quality: 0,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);
        let mechanic = Mechanic::Solar(SolarMechanic {
            solar_panel: IdWithQuality::new("custom-solar-panel", "normal"),
            accumulator: IdWithQuality::new("accumulator", "normal"),
        });
        let expansion = expand([(0u32, &mechanic)], &ctx);
        let electricity = expansion.variables[0]
            .flow
            .get(&DualVar::Electricity)
            .copied()
            .expect("太阳能展开应产出电力");
        // 60 kW × (0.7×1 + 0.3×0.5) = 51 kW = 51000 J/s。
        assert!(
            (electricity - 51000.0).abs() < 1e-6,
            "electricity = {electricity}"
        );
    }

    #[test]
    fn single_flow_preserves_intervals_and_cancels_sparse_coefficients() {
        let mut flow = TempFlow::new();
        let water = DualVar::Fluid {
            name: "water".into(),
            temperature: [15, 500],
        };
        flow.add(water.clone(), 2.0);
        flow.add(DualVar::Heat, -10.0);
        flow.add(DualVar::Heat, 10.0);
        flow.scale(3.0);
        let flow = flow.into_flow();
        assert_eq!(flow.len(), 1);
        assert_eq!(flow.get(&water), Some(&6.0));
    }
}

/// 无效的显式燃料绝不能让反应堆变成免费产热/等离子体。
fn valid_burner_fuel(
    ctx: &Context,
    source: &metatorio_data::types::BurnerEnergySource,
    fuel: Option<&FuelSpec<'_>>,
) -> bool {
    match fuel {
        None => true,
        Some(FuelSpec::Item(spec)) => item_record(ctx, spec.name).is_some_and(|item| {
            item.fuel_value().amount > 0.0
                && source
                    .fuel_categories
                    .iter()
                    .any(|c| item.fuel_categories.contains(c))
                && (item.burnt_result.is_empty() || source.burnt_inventory_size.unwrap_or(0) > 0)
        }),
        Some(FuelSpec::Fluid(_)) => false,
    }
}

fn expand_fusion_reactor(mechanic: &ReactorMechanic, ctx: &Context) -> Option<Flow> {
    let reactor = ctx
        .prototype
        .entity(&mechanic.reactor.id)
        .and_then(|r| r.component::<FusionReactorComponent>())?;
    let (Some(input), Some(output)) = (
        reactor.input_fluid_box.filter.as_deref(),
        reactor.output_fluid_box.filter.as_deref(),
    ) else {
        return None;
    };
    let (Some(input_fluid), Some(output_fluid)) =
        (fluid_record(ctx, input), fluid_record(ctx, output))
    else {
        return None;
    };
    let neighbours = mechanic.neighbours.unwrap_or_else(|| {
        metatorio_data::fusion::reactor_neighbours(
            &ctx.game.reactor_neighbours,
            &mechanic.reactor.id,
        )
    });
    let temperature =
        metatorio_data::fusion::fusion_temperature(reactor, output_fluid, neighbours)?;
    let base_temperature = reactor
        .target_temperature
        .unwrap_or(output_fluid.default_temperature);
    let rate = reactor.max_fluid_usage * 60.0;
    let base_power = rate * output_fluid.heat_capacity().amount * base_temperature;
    if !base_power.is_finite() || base_power <= 0.0 || rate <= 0.0 {
        return None;
    }
    let fuel = explicit_fuel(ctx, mechanic.fuel.as_ref());
    if !valid_burner_fuel(ctx, &reactor.burner, fuel.as_ref()) {
        return None;
    }
    let lower = reactor
        .minimum_input_temperature
        .unwrap_or(input_fluid.default_temperature)
        .max(input_fluid.default_temperature);
    let upper = reactor
        .maximum_input_temperature
        .unwrap_or_else(|| input_fluid.max_temperature())
        .min(input_fluid.max_temperature());
    if lower > upper {
        return None;
    }
    let mut temp = TempFlow::new();
    let mut fulfillment = 1.0;
    add_energy(
        ctx,
        &mut temp,
        &EnergySource::Burner(reactor.burner.clone()),
        EnergyAmount {
            amount: base_power / 60.0,
        },
        &Effect::default(),
        fuel.as_ref(),
        false,
        &mut fulfillment,
    );
    add_fluid_interval(&mut temp, input, -rate, lower, upper);
    add_fluid_interval(
        &mut temp,
        output,
        rate,
        f64::from(temperature),
        f64::from(temperature),
    );
    // 品质缩放等离子体/冷却液流量与聚变燃料消耗，但不缩放维持运行的基础电耗。
    temp.scale(default_quality_multiplier(ctx, &mechanic.reactor.quality));
    add_energy(
        ctx,
        &mut temp,
        &EnergySource::Electric(reactor.energy_source.clone()),
        reactor.power_input,
        &Effect::default(),
        None,
        false,
        &mut fulfillment,
    );
    Some(temp.into_flow())
}

fn expand_fusion_generator(mechanic: &FusionGeneratorMechanic, ctx: &Context) -> Option<Flow> {
    let generator = ctx
        .prototype
        .entity(&mechanic.generator.id)
        .and_then(|r| r.component::<FusionGeneratorComponent>())?;
    let (Some(input), Some(output)) = (
        generator.input_fluid_box.filter.as_deref(),
        generator.output_fluid_box.filter.as_deref(),
    ) else {
        return None;
    };
    let (Some(fluid), Some(spent)) = (fluid_record(ctx, input), fluid_record(ctx, output)) else {
        return None;
    };
    let minimum = generator
        .minimum_input_temperature
        .unwrap_or(fluid.default_temperature)
        .max(fluid.default_temperature);
    let maximum = generator
        .maximum_input_temperature
        .unwrap_or_else(|| fluid.max_temperature())
        .min(fluid.max_temperature());
    let (lower, upper) = match mechanic.temperature {
        Some(t) => (f64::from(t), f64::from(t)),
        None if generator.burns_fluid => (minimum, maximum),
        None => (fluid.default_temperature, fluid.default_temperature),
    };
    if lower < minimum || upper > maximum || lower > upper {
        return None;
    }
    // 与普通蒸汽发电机不同，聚变发电机按绝对温度（而非温差 ΔT）核算能量。
    let energy = if generator.burns_fluid {
        fluid.fuel_value().amount
    } else {
        fluid.heat_capacity().amount * lower
    };
    let energy = energy * generator.effectivity;
    let limit = generator
        .energy_source
        .output_flow_limit
        .map_or(0.0, |p| p.amount * 60.0);
    if !energy.is_finite() || energy <= 0.0 || limit <= 0.0 {
        return None;
    }
    let rate = (generator.max_fluid_usage * 60.0).min(limit / energy);
    if !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    let mut temp = TempFlow::new();
    add_fluid_interval(&mut temp, input, -rate, lower, upper);
    add_fluid_interval(
        &mut temp,
        output,
        rate,
        spent.default_temperature,
        spent.default_temperature,
    );
    temp.add(DualVar::Electricity, rate * energy);
    for (name, amount) in &generator.energy_source.emissions_per_minute {
        temp.add(DualVar::Pollution { name: name.clone() }, amount / 60.0);
    }
    temp.scale(default_quality_multiplier(ctx, &mechanic.generator.quality));
    if let Some(drain) = generator.energy_source.drain {
        temp.add(DualVar::Electricity, -drain.amount * 60.0);
    }
    Some(temp.into_flow())
}
