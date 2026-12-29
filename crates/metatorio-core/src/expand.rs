//! 游戏机制到原始变量与流系数的展开。
//!
//! 每个有效机制生成单个代数变量，流体温度区间保留为流键，由转换流匹配。
//! 所有流量均以“每秒”计，负值表示消耗，正值表示产出。

use serde::{Deserialize, Serialize};

use crate::context::Context;
use crate::dual_var::DualVar;
use crate::energy::{FluidFuelSpec, FuelSpec, ItemFuelSpec, checked_energy_flow, fluid_inlet};
use crate::id::IdWithQuality;
use crate::mechanic::{
    BoilerMechanic, Fuel, LaunchChoice, LocalActivity, MechanicComponents, MechanicKind,
    ModuleConfig, ModuleEffects, RecipeMechanic, SolarMechanic, quality_by_level,
};
use crate::prim_var::{ExpandedVariable, Expansion, Flow};
use crate::quality::calc_quality_distribution;
use crate::temp_flow::TempFlow;
use crate::{NORMAL_QUALITY, Temperature};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::types::{
    BoilerMode, Effect, EffectType, EffectTypeLimitation, EnergyAmount, EnergySource, Ingredient,
    Product,
};
use metatorio_data::{
    AccumulatorComponent, BoilerComponent, CraftingMachineComponent, EntityComponent,
    FusionGeneratorComponent, FusionReactorComponent, GeneratorComponent, ItemComponent,
    MinableProperties, MiningDrillComponent, PlantComponent, ReactorComponent, RecipeComponent,
    ResourceEntityComponent, RocketSiloComponent, SolarPanelComponent, TileComponent,
};

/// Compatibility entry point for the file representation.
pub fn expand<'a, C>(
    mechanics: impl IntoIterator<Item = (C, &'a LocalActivity)>,
    ctx: &Context,
) -> Expansion<C> {
    expand_components(
        mechanics.into_iter().map(|(id, m)| (id, m.components())),
        ctx,
    )
}

/// Expand directly from borrowed roles, retaining the caller's row order.
/// An invalid shape produces no variable, just like an unavailable operation.
/// A present slot with an automatic value is not an absent role.
pub fn expand_components<'a, C>(
    mechanics: impl IntoIterator<Item = (C, MechanicComponents<'a>)>,
    ctx: &Context,
) -> Expansion<C> {
    let mut expansion = Expansion::default();
    for (config, fields) in mechanics {
        if let Some(variable) = expand_one(config, fields, ctx) {
            expansion.variables.push(variable);
        }
    }
    expansion
}

/// Expand a preview or pricing probe without allocating a one-row batch.
#[inline]
pub fn expand_one<C>(
    config: C,
    fields: MechanicComponents<'_>,
    ctx: &Context,
) -> Option<ExpandedVariable<C>> {
    if !fields.valid_shape() {
        return None;
    }
    let (flow, cost) = expand_row(&fields, ctx)?;
    Some(ExpandedVariable { config, flow, cost })
}

/// Every caller has checked the role set. Physical helpers borrow their
/// exact inputs. Only the resulting flow owns copies of resource keys.
fn expand_row(fields: &MechanicComponents<'_>, ctx: &Context) -> Option<(Flow, f64)> {
    use MechanicKind::*;
    let mut cells = 0.;
    let mut flow = match fields.kind {
        Process => fields
            .process?
            .resolve(ctx.prototype, fields.machine?)
            .ok()?
            .net()
            .clone(),
        VirtualScience => {
            let item = fields.item?;
            if !ctx.prototype.is_science_pack(&item.id) {
                return None;
            }
            let value = crate::science::science_value(ctx.prototype, item)?;
            let mut temp = TempFlow::new();
            temp.add(DualVar::Item(item.clone()), -1.0);
            temp.add(DualVar::VirtualScience(item.id.clone()), value);
            temp.into_flow()
        }
        Recipe => expand_recipe(fields, ctx)?,
        Mining => expand_mining(
            fields.machine?,
            fields.resource?,
            fields.modules?,
            fields.fuel?.as_ref(),
            ctx,
        )?,
        Spoil => expand_spoil(fields.item?, ctx)?,
        TileDispose => expand_tile_dispose(fields.item?, fields.tile?, ctx)?,
        Plant => expand_plant(fields.item?, ctx)?,
        ItemFuel => expand_item_fuel(fields.item?, ctx)?,
        ItemLaunch => expand_item_launch(fields.item?, fields.launch?, ctx)?,
        Generator => expand_generator(fields.machine?, fields.fluid?, *fields.input?, ctx)?,
        Boiler => expand_boiler(fields, ctx)?,
        Reactor => expand_reactor(
            fields.machine?,
            *fields.neighbours?,
            fields.fuel?.as_ref(),
            ctx,
        )?,
        FusionReactor => expand_fusion_reactor(
            fields.machine?,
            *fields.neighbours?,
            fields.fuel?.as_ref(),
            ctx,
        )?,
        FusionGenerator => expand_fusion_generator(fields.machine?, *fields.input?, ctx)?,
        Solar => {
            let balance = solar_balance_for(ctx, fields.machine?, fields.accumulator?)?;
            cells = balance.recommended_accumulators;
            expand_solar(balance)?
        }
        FluidFuel => expand_fluid_fuel(fields.fluid?, ctx)?,
        FluidHeat => expand_fluid_heat(fields.fluid?, (*fields.input?)?, ctx)?,
        Unsupported => return None,
    };
    let cost = unit_cost(ctx.prototype, fields, cells);
    let heating = heating_load(ctx, fields, cells);
    if heating > 0.0 {
        *flow.entry(DualVar::Heat).or_default() -= heating;
    }
    Some((flow, cost))
}

/// Include installed auxiliary devices at their actual share. The same
/// physical multiplicities apply to footprint and ambient heating.
fn equipment_load(
    store: &PrototypeStore,
    fields: &MechanicComponents<'_>,
    cells: f64,
    value: impl Fn(&str) -> f64,
) -> Option<f64> {
    let machine = &fields.machine?.id;
    let mut total = value(machine);
    if let Some(modules) = fields.modules {
        total += modules
            .placed_beacons(store, machine)
            .map(|b| value(&b.beacon.id) * b.count as f64 / b.share.max(1.))
            .sum::<f64>();
    }
    if cells > 0.
        && let Some(accumulator) = fields.accumulator
    {
        total += cells * value(&accumulator.id);
    }
    Some(total)
}

/// 每单位机制实际占用实体的持续供暖功率（W）。独立于工作速度、插件能耗
/// 和品质；在机制展开后叠加，避免被产出倍率缩放或覆盖已有热流。
pub fn mechanic_heating(ctx: &Context, mechanic: &LocalActivity) -> f64 {
    mechanic_heating_components(ctx, mechanic.components()).expect("complete mechanic")
}

pub fn mechanic_heating_components(ctx: &Context, fields: MechanicComponents<'_>) -> Option<f64> {
    if !fields.valid_shape() {
        return None;
    }
    let cells = if ctx.game.entities_require_heating
        && let Some(cell) = fields.accumulator
    {
        solar_balance_for(ctx, fields.machine?, cell).map_or(0., |b| b.recommended_accumulators)
    } else {
        0.
    };
    Some(heating_load(ctx, &fields, cells))
}

fn heating_load(ctx: &Context, fields: &MechanicComponents<'_>, cells: f64) -> f64 {
    if !ctx.game.entities_require_heating {
        return 0.;
    }
    let entity = |name: &str| {
        entity_component(ctx, name).map_or(0., |entity| entity.heating_energy().amount * 60.)
    };
    if let Some(heat) = equipment_load(ctx.prototype, fields, cells, entity) {
        return heat;
    }
    // A growing plant is heated, not an extra tower. Commodity conversions
    // and launches have no additional equipment. Silo costs belong to its recipe.
    if let (MechanicKind::Plant, Some(seed)) = (fields.kind, fields.item) {
        return item_record(ctx, &seed.id)
            .and_then(|seed| seed.plant_result.as_deref())
            .map_or(0., entity);
    }
    0.
}

/// 实体碰撞箱面积（用于成本）。
pub(crate) fn entity_area(
    store: &metatorio_data::store::PrototypeCatalog,
    name: &str,
) -> Option<f64> {
    let bb = store
        .entity(name)?
        .component::<EntityComponent>()?
        .collision_box
        .as_ref()?;
    Some((bb.1.0 - bb.0.0).ceil().abs() * (bb.1.1 - bb.0.1).ceil().abs())
}

/// 单台实例成本，不含依赖表面环境的蓄电器配置。
pub fn instance_cost(store: &PrototypeStore, mechanic: &LocalActivity) -> f64 {
    unit_cost(store, &mechanic.components(), 0.)
}

/// A panel by itself costs its own area. Expansion has a site and can
/// include the exact accumulator count from the same solar balance.
pub fn instance_cost_components(
    store: &PrototypeStore,
    fields: MechanicComponents<'_>,
) -> Option<f64> {
    fields.valid_shape().then(|| unit_cost(store, &fields, 0.))
}

fn unit_cost(store: &PrototypeStore, fields: &MechanicComponents<'_>, cells: f64) -> f64 {
    if let Some(cost) = equipment_load(store, fields, cells, |name| {
        entity_area(store, name).unwrap_or(16.)
    }) {
        return cost;
    }
    match fields.kind {
        // 每秒销毁 1 个物品 ≈ 1/16 格（一台机械臂/一段传送带的吞吐量级）。
        // 纯估计值：真实吞吐依赖 mod 的机械臂与传送带数值。
        MechanicKind::TileDispose => 1.0 / 16.0,
        MechanicKind::Spoil => fields
            .item
            .and_then(|item| store.item(&item.id))
            .and_then(|record| {
                let item = record.component::<ItemComponent>()?;
                Some(item.spoil_ticks? as f64 / item.stack_size.max(1) as f64 / 16.0)
            })
            .unwrap_or(16.0),
        MechanicKind::FluidFuel
        | MechanicKind::FluidHeat
        | MechanicKind::ItemFuel
        | MechanicKind::VirtualScience => 0.0,
        _ => 16.0,
    }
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

/// Number of quality levels addressable by this game and its prototypes.
pub fn quality_count(ctx: &Context) -> usize {
    ctx.prototype
        .quality_order()
        .len()
        .max(ctx.game.qualities.len())
}

/// Inclusive quality ceiling applied to every production distribution.
pub fn quality_limit(ctx: &Context) -> usize {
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

fn add_fluid_interval(
    temp: &mut TempFlow,
    name: &str,
    amount: f64,
    lower: f64,
    upper: f64,
) -> Option<()> {
    temp.add(
        DualVar::Fluid {
            name: name.to_string(),
            temperature: Temperature::range([lower, upper])?,
        },
        amount,
    );
    Some(())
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

/// A named fluid with an open inlet is distinct from no selected fuel.
fn explicit_fuel(fuel: Option<&Fuel>) -> Option<FuelSpec<'_>> {
    match fuel? {
        Fuel::Item { item } => Some(FuelSpec::Item(ItemFuelSpec {
            name: item.id.as_str(),
            quality: item.quality.as_str(),
        })),
        Fuel::Fluid { fluid, temperature } => Some(FuelSpec::Fluid(FluidFuelSpec {
            fuel: fluid.as_str(),
            temperature: *temperature,
        })),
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
) -> Option<()> {
    for (key, value) in checked_energy_flow(
        ctx,
        source,
        usage,
        effects,
        fuel,
        is_assembling_machine,
        fulfillment,
    )? {
        temp.add(key, value);
    }
    Some(())
}

/// Apply the receiver only after aggregating modules, beacons and base effects.
/// With no custom productivity limits, preserve the original addition order
/// (including its exact bits) for existing projects and pricing deduplication.
fn machine_effects(
    mut effects: Effect,
    raw: ModuleEffects,
    receiver: Option<&metatorio_data::EffectReceiver>,
    research: f64,
) -> Effect {
    if receiver.is_none_or(|r| r.productivity_limits.is_none()) {
        effects.productivity += research;
    }
    let Some(receiver) = receiver else {
        return effects.clamped();
    };
    let base = receiver.base_effect.unwrap_or_default();
    let mut total = effects + base;
    if effects.quality != 0. && base.quality != 0. {
        // A disallowed positive bonus was already discarded. Otherwise
        // include any remainder that becomes visible after cancellation.
        total.quality = (raw + base).total().quality;
    }
    let mut result = total.clamped();
    // PrototypeStore checks the bounds at load time. Avoid a panicking clamp
    // for callers constructing components directly.
    let limit = |value: f64, range: metatorio_data::ext::EffectValueRange| {
        value.max(range.low).min(range.high)
    };
    if receiver.speed_limits.is_some() {
        result.speed = limit(total.speed, receiver.speed_limits());
    }
    if receiver.consumption_limits.is_some() {
        result.consumption = limit(total.consumption, receiver.consumption_limits());
    }
    if receiver.pollution_limits.is_some() {
        result.pollution = limit(total.pollution, receiver.pollution_limits());
    }
    if receiver.quality_limits.is_some() {
        result.quality = limit(total.quality, receiver.quality_limits());
    }
    if receiver.productivity_limits.is_some() {
        // EffectReceiver.productivity_limits precedes research. The recipe
        // maximum, where applicable, bounds the final result.
        result.productivity =
            (limit(total.productivity, receiver.productivity_limits()) + research).max(0.);
    }
    result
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

/// Apply the craft's and the machine's effect limits in simulation order.
/// Accept a precomputed raw module sum so candidate deduplication uses the
/// exact same transformation as physical expansion.
pub fn recipe_effects(
    machine: &CraftingMachineComponent,
    recipe: &RecipeComponent,
    technology_productivity: f64,
    raw: ModuleEffects,
) -> Effect {
    let mut effects = restrict_effect(raw.total(), machine.allowed_effects.as_ref(), Some(recipe));
    effects.pollution += recipe.emissions_multiplier - 1.0;
    let mut effects = machine_effects(
        effects,
        raw,
        machine.effect_receiver.as_ref(),
        technology_productivity,
    );
    effects.productivity = effects.productivity.clamp(0.0, recipe.maximum_productivity);
    effects
}

/// As for recipes, mining productivity is applied after module restrictions.
pub fn mining_effects(
    machine: &MiningDrillComponent,
    mining_productivity: f64,
    raw: ModuleEffects,
) -> Effect {
    let effects = restrict_effect(raw.total(), machine.allowed_effects.as_ref(), None);
    let research = if machine.uses_force_mining_productivity_bonus {
        mining_productivity
    } else {
        0.0
    };
    machine_effects(effects, raw, machine.effect_receiver.as_ref(), research)
}

/// 配方输入端口的品质等级，含配方等级偏移与上下限。
pub fn recipe_ingredient_quality(
    ctx: &Context,
    base: usize,
    item: &metatorio_data::types::ItemIngredient,
) -> usize {
    bounded_quality(
        ctx,
        base,
        i32::from(item.quality_change),
        item.quality_min.as_ref(),
        item.quality_max.as_ref(),
    )
}

/// 配方产出端口的品质等级。base 为配方品质，level 为品质加成分布中的等级。
pub fn recipe_output_quality(
    ctx: &Context,
    base: usize,
    item: &metatorio_data::types::ItemProduct,
    level: usize,
) -> usize {
    bounded_quality(
        ctx,
        if item.affected_by_quality {
            level
        } else {
            base
        },
        i32::from(item.quality_change),
        item.quality_min.as_ref(),
        item.quality_max.as_ref(),
    )
}

mod recipe;
use recipe::expand_recipe_into;
pub use recipe::{RecipeProduct, RecipeTerms, recipe_fluid_inlet, recipe_fluid_outlet};

fn expand_recipe(fields: &MechanicComponents<'_>, ctx: &Context) -> Option<Flow> {
    let mut net = TempFlow::new();
    expand_recipe_into(fields, ctx, &mut net, None)?;
    Some(net.into_flow())
}

pub fn port_flows(mechanic: &LocalActivity, ctx: &Context) -> Option<Vec<Flow>> {
    port_flows_components(mechanic.components(), ctx)
}

/// Recover physical ports for delivery without cancelling catalysts.
/// Recipe ports keep their existing material/equipment convention
/// (ambient room heating is audited separately by the layout adapter).
/// A declared process includes the full operating bill of its device.
pub fn port_flows_components(fields: MechanicComponents<'_>, ctx: &Context) -> Option<Vec<Flow>> {
    if !fields.valid_shape() {
        return None;
    }
    match fields.kind {
        MechanicKind::Recipe => {
            let (inputs, outputs) = recipe_ports(&fields, ctx)?;
            Some(vec![inputs, outputs])
        }
        MechanicKind::Process => {
            let mode = fields
                .process?
                .resolve(ctx.prototype, fields.machine?)
                .ok()?;
            let (mut inputs, outputs) = mode.ports();
            let heat = heating_load(ctx, &fields, 0.);
            if heat > 0. {
                inputs.insert(DualVar::Heat, -heat);
            }
            Some(vec![inputs, outputs])
        }
        _ => Some(vec![expand_row(&fields, ctx)?.0]),
    }
}

pub fn recipe_port_flows(mechanic: &RecipeMechanic, ctx: &Context) -> Option<(Flow, Flow)> {
    recipe_ports(&MechanicComponents::recipe(mechanic), ctx)
}

/// Physical machine ports before the solver cancels returned ingredients. The first
/// flow contains ingredients and energy, the second contains recipe products.
pub fn recipe_port_flows_components(
    fields: MechanicComponents<'_>,
    ctx: &Context,
) -> Option<(Flow, Flow)> {
    if fields.kind != MechanicKind::Recipe || !fields.valid_shape() {
        return None;
    }
    recipe_ports(&fields, ctx)
}

fn recipe_ports(fields: &MechanicComponents<'_>, ctx: &Context) -> Option<(Flow, Flow)> {
    let mut inputs = TempFlow::new();
    let mut products = TempFlow::new();
    expand_recipe_into(fields, ctx, &mut inputs, Some(&mut products))?;
    Some((inputs.into_flow(), products.into_flow()))
}

fn expand_mining(
    device: &IdWithQuality,
    deposit: &str,
    modules: &ModuleConfig,
    fuel: Option<&Fuel>,
    ctx: &Context,
) -> Option<Flow> {
    let machine_record = ctx.prototype.entity(&device.id)?;
    let machine = machine_record.component::<MiningDrillComponent>()?;
    crate::modules::ModuleHost::Drill(machine)
        .check_installed(ctx.prototype, device, modules)
        .ok()?;
    let resource_record = ctx.prototype.entity(deposit)?;
    let resource = resource_record.component::<EntityComponent>()?;
    if let Some(resource_type) = resource_record.component::<ResourceEntityComponent>()
        && machine.supports_resource(resource_type) == Some(false)
    {
        return None;
    }
    let minable = resource.minable()?;
    if minable.mining_time <= 0.0 {
        return None;
    }

    let machine_quality = quality_level(ctx, &device.quality);
    let effects = mining_effects(
        machine,
        ctx.game.mining_productivity,
        modules.combined_effect(ctx, None, machine.effect_receiver.as_ref()),
    );
    let drain_rate = machine.resource_drain_rate_percent.unwrap_or(100) as f64 / 100.0
        * quality_by_level(ctx, machine_quality)
            .map(|quality| quality.mining_drill_resource_drain_multiplier)
            .unwrap_or(1.0);

    let mut fulfillment = 1.0;
    let fuel = explicit_fuel(fuel);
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
    )?;

    let base_speed = machine.mining_speed / minable.mining_time;
    let scale = base_speed * (1.0 + effects.speed).max(0.0) * fulfillment;
    temp.add(
        DualVar::Entity(IdWithQuality::new(deposit, NORMAL_QUALITY)),
        -scale * drain_rate,
    );

    let module_consumption = modules.get_consumption_for(ctx, machine.effect_receiver.as_ref());
    if module_consumption > 0.0 {
        temp.add(DualVar::Electricity, -module_consumption);
    }
    if let Some(fluid) = &minable.required_fluid {
        let amount = scale * minable.fluid_amount / 10.0;
        let minimum = machine.minimum_input_temperature;
        let maximum = machine.maximum_input_temperature;
        let [lower, upper] = match fluid_record(ctx, fluid) {
            Some(input) => input.input_bounds(minimum, maximum),
            None => [
                minimum.unwrap_or_default().max(0.),
                maximum.unwrap_or_default(),
            ],
        };
        add_fluid_interval(&mut temp, fluid, -amount, lower, upper)?;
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
                    )?;
                }
            }
        }
    }
    Some(temp.into_flow())
}

fn expand_spoil(selection: &IdWithQuality, ctx: &Context) -> Option<Flow> {
    let item = item_record(ctx, &selection.id)?;
    if item.spoil_ticks.unwrap_or_default() == 0 {
        return None;
    }

    let base_quality = quality_level(ctx, &selection.quality);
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
    temp.add(DualVar::Item(selection.clone()), -spoil_rate);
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

fn expand_tile_dispose(selection: &IdWithQuality, site: &str, ctx: &Context) -> Option<Flow> {
    let tile = ctx
        .prototype
        .get(PrototypeGroup::Tile, site)
        .and_then(|record| record.component::<TileComponent>())?;
    crate::planet::tile_disposal(site, tile)?;
    item_record(ctx, &selection.id)?;

    // 消耗 1 单位/秒的物品，没有产出。成本由 `instance_cost` 给
    // （1/16 格 每（个/秒），见那里的注释）。
    let mut temp = TempFlow::new();
    temp.add(DualVar::Item(selection.clone()), -1.0);
    Some(temp.into_flow())
}

fn expand_plant(selection: &IdWithQuality, ctx: &Context) -> Option<Flow> {
    let seed = item_record(ctx, &selection.id)?;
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
    temp.add(DualVar::Item(selection.clone()), -rate);
    for (name, amount) in &plant.harvest_emissions {
        temp.add(DualVar::Pollution { name: name.clone() }, amount * rate);
    }

    if let Some(entity) = entity_component(ctx, plant_name)
        && let Some(minable) = entity.minable()
    {
        add_minable_outputs(&mut temp, ctx, minable, rate, NORMAL_QUALITY)?;
    }
    Some(temp.into_flow())
}

fn add_minable_outputs(
    temp: &mut TempFlow,
    ctx: &Context,
    minable: &MinableProperties,
    scale: f64,
    quality: &str,
) -> Option<()> {
    if let Some(result) = &minable.result {
        temp.add(
            DualVar::Item(IdWithQuality::new(result, quality)),
            scale * f64::from(minable.count.unwrap_or(1)),
        );
        return Some(());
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
                )?;
            }
        }
    }
    Some(())
}

/// Physical supply key and energy for one item, before converting to a
/// compatible burner demand. The category vector is part of row identity.
pub fn item_fuel_supply(item: &ItemComponent) -> Option<(DualVar, f64)> {
    let fuel_value = item.fuel_value().amount;
    if fuel_value <= 0.0 || item.fuel_categories.is_empty() {
        return None;
    }
    Some((
        DualVar::ItemFuelSupply {
            category: item.fuel_categories.clone(),
            has_burnt_result: !item.burnt_result.is_empty(),
        },
        fuel_value,
    ))
}

fn expand_item_fuel(selection: &IdWithQuality, ctx: &Context) -> Option<Flow> {
    let item = item_record(ctx, &selection.id)?;
    let (supply, fuel_value) = item_fuel_supply(item)?;
    let mut temp = TempFlow::new();
    temp.add(DualVar::Item(selection.clone()), -1.0);
    // 燃料物品可声明多个燃料类别：以完整类别集合作为供给键。与 burner
    // 需求键的兼容性（两集合**有重叠**即兼容）由求解器的零成本转换流
    // 表达；供给与需求分列两种 DualVar，避免重叠关系被传递桥接。
    temp.add(supply, fuel_value);
    if !item.burnt_result.is_empty() {
        temp.add(
            DualVar::Item(IdWithQuality::new(
                &item.burnt_result,
                selection.quality.clone(),
            )),
            1.0,
        );
    }
    Some(temp.into_flow())
}

pub mod launch;
pub use launch::{LaunchBatch, launch_batch, launch_capacity};

fn expand_item_launch(
    selection: &IdWithQuality,
    launch: &LaunchChoice,
    ctx: &Context,
) -> Option<Flow> {
    let item = item_record(ctx, &selection.id)?;
    let LaunchBatch {
        items: item_count,
        capacity,
        weight_mode,
    } = launch::resolve(ctx, &selection.id, launch)?;
    let capacity_var = if weight_mode {
        DualVar::RocketWeightCapacity
    } else {
        DualVar::RocketSlotCapacity
    };

    let mut temp = TempFlow::new();
    temp.add(DualVar::Item(selection.clone()), -item_count);
    temp.add(capacity_var, -capacity);
    if ctx.batch_balances {
        temp.add(launch::batch_port(weight_mode, capacity), -capacity);
    }
    for product in &item.rocket_launch_products {
        temp.add(
            DualVar::Item(IdWithQuality::new(&product.name, selection.quality.clone())),
            product.normalized_output().base * item_count,
        );
    }
    Some(temp.into_flow())
}

fn expand_generator(
    device: &IdWithQuality,
    fluid: &str,
    input: Option<Temperature>,
    ctx: &Context,
) -> Option<Flow> {
    let record = ctx.prototype.entity(&device.id)?;
    if let Some(generator) = record.component::<metatorio_data::BurnerGeneratorComponent>() {
        if !fluid.is_empty() || input.is_some() {
            return None;
        }
        return crate::energy::burner_generator_flow(
            generator,
            default_quality_multiplier(ctx, &device.quality),
        );
    }
    let generator = record.component::<GeneratorComponent>()?;
    let fluid_name = generator.fluid_box.filter.as_deref().unwrap_or(fluid);
    let fluid = fluid_record(ctx, fluid_name)?;
    let temperature = fluid_inlet(
        fluid,
        fluid.input_bounds(
            generator.minimum_input_temperature,
            generator.maximum_input_temperature,
        ),
        generator.burns_fluid,
        input,
    )?;
    let output = generator.get_output(fluid_name, fluid, f64::from(temperature[0]));
    let mut temp = TempFlow::new();
    temp.add(
        DualVar::Fluid {
            name: fluid_name.to_owned(),
            temperature,
        },
        -output.fluid_used_per_second,
    );
    temp.add(DualVar::Electricity, output.power_per_second);
    if output.power_per_second > 0.
        && let Some(spent) = generator.effective_spent_fluid(fluid)
    {
        temp.add(
            crate::energy::spent_fluid_key(ctx, spent)?,
            output.fluid_used_per_second * spent.amount,
        );
    }
    for (name, amount) in &generator.energy_source.emissions_per_minute {
        temp.add(
            DualVar::Pollution { name: name.clone() },
            amount / 60. * fluid.emissions_multiplier * output.relative_load,
        );
    }
    temp.scale(default_quality_multiplier(ctx, &device.quality));
    Some(temp.into_flow())
}

pub fn boiler_heat_load(
    ctx: &Context,
    boiler: &BoilerComponent,
    mechanic: &BoilerMechanic,
) -> Option<crate::energy::HeatLoad> {
    heat_load_for(ctx, boiler, &mechanic.boiler, mechanic.heat_temperature)
}

/// The grade and sustainable throughput for a heat-powered boiler.
/// A hot input fluid is independent of the heat network's temperature.
pub fn boiler_heat_load_components(
    ctx: &Context,
    boiler: &BoilerComponent,
    fields: MechanicComponents<'_>,
) -> Option<crate::energy::HeatLoad> {
    if fields.kind != MechanicKind::Boiler || !fields.valid_shape() {
        return None;
    }
    heat_load_for(ctx, boiler, fields.machine?, *fields.heat?)
}

fn heat_load_for(
    ctx: &Context,
    boiler: &BoilerComponent,
    device: &IdWithQuality,
    heat_temperature: Option<f64>,
) -> Option<crate::energy::HeatLoad> {
    let EnergySource::Heat(source) = &boiler.energy_source else {
        return None;
    };
    Some(crate::energy::heat_load(
        source,
        boiler.energy_consumption.amount * default_quality_multiplier(ctx, &device.quality),
        heat_temperature,
    ))
}

fn expand_boiler(fields: &MechanicComponents<'_>, ctx: &Context) -> Option<Flow> {
    let device = fields.machine?;
    let boiler = ctx
        .prototype
        .entity(&device.id)
        .and_then(|record| record.component::<BoilerComponent>())?;
    let input_name = boiler.fluid_box.filter.as_deref().unwrap_or(fields.fluid?);
    let input_fluid = fluid_record(ctx, input_name)?;
    let input_temperature = fields
        .input?
        .map(f64::from)
        .unwrap_or(input_fluid.default_temperature);
    let fuel = explicit_fuel(fields.fuel?.as_ref());
    let mut fulfillment = 1.0;
    let mut temp = TempFlow::new();
    if let EnergySource::Heat(source) = &boiler.energy_source {
        let load = heat_load_for(ctx, boiler, device, *fields.heat?)?;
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
        )?;
    }

    match boiler.mode() {
        BoilerMode::HeatFluidInside => {
            // The same fluid box receives and heats the fluid. Heating
            // stops at its working ceiling, even if the fluid can be hotter.
            let [lo, hi] = input_fluid.input_bounds(
                boiler.minimum_input_temperature,
                boiler.maximum_input_temperature,
            );
            let output_temperature = fields.output?.map(f64::from).unwrap_or(hi);
            if input_temperature < lo || output_temperature > hi {
                return None;
            }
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
            )?;
            add_fluid_interval(
                &mut temp,
                input_name,
                amount,
                output_temperature,
                output_temperature,
            )?;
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
            )?;
            add_fluid_interval(
                &mut temp,
                output_name,
                output.output_amount_per_second * fulfillment,
                output.output_temperature,
                output.output_temperature,
            )?;
        }
    }
    temp.scale(default_quality_multiplier(ctx, &device.quality));
    Some(temp.into_flow())
}

fn expand_solar(balance: SolarBalance) -> Option<Flow> {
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

pub fn solar_balance(ctx: &Context, mechanic: &SolarMechanic) -> Option<SolarBalance> {
    solar_balance_for(ctx, &mechanic.solar_panel, &mechanic.accumulator)
}

/// 计算太阳能机制的配平信息；仅需要储能时才要求有效蓄电器。
pub fn solar_balance_components(
    ctx: &Context,
    fields: MechanicComponents<'_>,
) -> Option<SolarBalance> {
    if fields.kind != MechanicKind::Solar || !fields.valid_shape() {
        return None;
    }
    solar_balance_for(ctx, fields.machine?, fields.accumulator?)
}

fn solar_balance_for(
    ctx: &Context,
    device: &IdWithQuality,
    accumulator: &IdWithQuality,
) -> Option<SolarBalance> {
    let panel = ctx
        .prototype
        .entity(&device.id)
        .and_then(|record| record.component::<SolarPanelComponent>())?;
    let quality = default_quality_multiplier(ctx, &device.quality);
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
        let cell = ctx
            .prototype
            .entity(&accumulator.id)?
            .component::<AccumulatorComponent>()?;
        accumulator_capacity(ctx, cell, &accumulator.quality)?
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

/// Usable joules of storage. Enumeration must reject an unusable cell
/// before ranking, even if another device in the catalogue is valid.
pub fn accumulator_capacity(
    ctx: &Context,
    cell: &AccumulatorComponent,
    quality: &str,
) -> Option<f64> {
    let multiplier = ctx
        .prototype
        .get(PrototypeGroup::Quality, quality)
        .and_then(|r| r.component::<metatorio_data::QualityComponent>())
        .map_or(1., |q| q.accumulator_capacity_multiplier());
    let capacity = cell.energy_source.buffer_capacity?.amount * multiplier;
    (capacity.is_finite() && capacity > 0.).then_some(capacity)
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

fn expand_reactor(
    device: &IdWithQuality,
    neighbours: Option<u8>,
    fuel: Option<&Fuel>,
    ctx: &Context,
) -> Option<Flow> {
    let reactor = ctx
        .prototype
        .entity(&device.id)
        .and_then(|record| record.component::<ReactorComponent>())?;
    if !reactor.can_supply_heat() {
        return None;
    }
    let fuel = explicit_fuel(fuel);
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
    )?;

    let neighbour_multiplier = 1.0
        + f64::from(neighbours.unwrap_or_else(|| {
            metatorio_data::fusion::reactor_neighbours(&ctx.game.reactor_neighbours, &device.id)
        })) * reactor.neighbour_bonus;
    let requested_heat = reactor.consumption.amount * 60.0 * neighbour_multiplier * fulfillment;
    let max_transfer = reactor.heat_buffer.max_transfer.amount * 60.0;
    let heat = if max_transfer > 0.0 {
        requested_heat.min(max_transfer)
    } else {
        requested_heat
    };
    temp.add(DualVar::heat_at(reactor.heat_buffer.max_temperature), heat);
    temp.scale(default_quality_multiplier(ctx, &device.quality));
    Some(temp.into_flow())
}

/// 流体燃料机制：燃烧 1 单位热值流体 → `fluid_value` 焦耳的流体燃料
/// 抽象能量（数值单位 J/s，与 energy.rs 一致；复刻原版
/// FluidFuelInstance::as_flow 的语义，去掉其 ×60 时间刻度）。
fn expand_fluid_fuel(name: &str, ctx: &Context) -> Option<Flow> {
    let fluid = fluid_record(ctx, name)?;
    let temperature = crate::energy::fluid_fuel_grades(fluid).ok()?;
    let fuel_value = fluid.fuel_value().amount;
    let mut temp = TempFlow::new();
    temp.add(
        DualVar::Fluid {
            name: name.to_owned(),
            temperature,
        },
        -1.,
    );
    temp.add(
        DualVar::FluidFuel {
            filter: name.to_owned(),
        },
        fuel_value,
    );
    Some(temp.into_flow())
}

/// 流体热量机制：把 1 单位高于默认温度的流体提取为
/// `heat_capacity × (温度 - 默认温度)` 焦耳的流体热量抽象能量
/// （数值单位 J/s，与 energy.rs 一致；复刻原版 FluidHeatInstance::as_flow
/// 的语义，去掉其 ×60 时间刻度；温度不高于默认温度时不产热）。
fn expand_fluid_heat(name: &str, temperature: Temperature, ctx: &Context) -> Option<Flow> {
    let fluid = fluid_record(ctx, name)?;
    let [lo, hi] = crate::energy::fluid_heat_grades(fluid).ok()?;
    if temperature <= lo || temperature > hi {
        return None;
    }
    let heat_capacity = fluid.heat_capacity().amount;
    let mut temp = TempFlow::new();
    temp.add(
        DualVar::Fluid {
            name: name.to_owned(),
            temperature: temperature.point(),
        },
        -1.,
    );
    temp.add(
        DualVar::FluidHeat {
            filter: name.to_owned(),
        },
        heat_capacity * (f64::from(temperature) - fluid.default_temperature),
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
        let mechanic = LocalActivity::solar(SolarMechanic {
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
        let mechanic = LocalActivity::solar(SolarMechanic {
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
        let mechanic = LocalActivity::solar(sm.clone());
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
        let mechanic = LocalActivity::solar(SolarMechanic {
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
            temperature: [15, 500].map(Into::into),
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

fn expand_fusion_reactor(
    device: &IdWithQuality,
    neighbours: Option<u8>,
    fuel: Option<&Fuel>,
    ctx: &Context,
) -> Option<Flow> {
    let reactor = ctx
        .prototype
        .entity(&device.id)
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
    let neighbours = neighbours.unwrap_or_else(|| {
        metatorio_data::fusion::reactor_neighbours(&ctx.game.reactor_neighbours, &device.id)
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
    let fuel = explicit_fuel(fuel);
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
    )?;
    add_fluid_interval(&mut temp, input, -rate, lower, upper)?;
    add_fluid_interval(
        &mut temp,
        output,
        rate,
        f64::from(temperature),
        f64::from(temperature),
    )?;
    // 品质缩放等离子体/冷却液流量与聚变燃料消耗，但不缩放维持运行的基础电耗。
    temp.scale(default_quality_multiplier(ctx, &device.quality));
    add_energy(
        ctx,
        &mut temp,
        &EnergySource::Electric(reactor.energy_source.clone()),
        reactor.power_input,
        &Effect::default(),
        None,
        false,
        &mut fulfillment,
    )?;
    Some(temp.into_flow())
}

fn expand_fusion_generator(
    device: &IdWithQuality,
    temperature: Option<Temperature>,
    ctx: &Context,
) -> Option<Flow> {
    let generator = ctx
        .prototype
        .entity(&device.id)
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
    let temperature = fluid_inlet(
        fluid,
        fluid.input_bounds(
            generator.minimum_input_temperature,
            generator.maximum_input_temperature,
        ),
        generator.burns_fluid,
        temperature,
    )?;
    // 与普通蒸汽发电机不同，聚变发电机按绝对温度（而非温差 ΔT）核算能量。
    let energy = if generator.burns_fluid {
        fluid.fuel_value().amount
    } else {
        fluid.heat_capacity().amount * f64::from(temperature[0])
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
    temp.add(
        DualVar::Fluid {
            name: input.to_owned(),
            temperature,
        },
        -rate,
    );
    add_fluid_interval(
        &mut temp,
        output,
        rate,
        spent.default_temperature,
        spent.default_temperature,
    )?;
    temp.add(DualVar::Electricity, rate * energy);
    for (name, amount) in &generator.energy_source.emissions_per_minute {
        temp.add(DualVar::Pollution { name: name.clone() }, amount / 60.0);
    }
    temp.scale(default_quality_multiplier(ctx, &device.quality));
    if let Some(drain) = generator.energy_source.drain {
        temp.add(DualVar::Electricity, -drain.amount * 60.0);
    }
    Some(temp.into_flow())
}
