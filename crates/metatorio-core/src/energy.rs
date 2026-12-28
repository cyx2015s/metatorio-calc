//! 能量源到流的转换。
//!
//! 这里仅计算一秒内的能量与污染流。机器的运行速度由调用方计算，
//! `fulfillment` 用来表达燃料流量或热缓冲器每刻可用能量对机器速度的限制。

use crate::context::Context;
use crate::dual_var::DualVar;
use crate::prim_var::Flow;
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_data::types::{
    BurnerEnergySource, Effect, ElectricEnergySource, EnergyAmount, EnergySource,
    FluidEnergySource, HeatEnergySource,
};
use metatorio_data::{
    BurnerGeneratorComponent, FluidComponent, ItemComponent, OffshorePumpComponent,
};

/// 明确选择的燃料。
///
/// 未明确选择燃料时，能量源会生成 `ItemFuel` 或 `FluidHeat` 筛选流，
/// 由求解器从其它机制提供的燃料中选择可行项。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FuelSpec<'a> {
    Item(ItemFuelSpec<'a>),
    Fluid(FluidFuelSpec<'a>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemFuelSpec<'a> {
    pub name: &'a str,
    pub quality: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FluidFuelSpec<'a> {
    pub fuel: &'a str,
    pub temperature: f64,
}

fn add(flow: &mut Flow, key: DualVar, value: f64) {
    if value == 0.0 {
        return;
    }
    let new_value = flow.get(&key).copied().unwrap_or_default() + value;
    if new_value == 0.0 {
        flow.shift_remove(&key);
    } else {
        flow.insert(key, new_value);
    }
}

fn effective_effectivity(effectivity: f64) -> f64 {
    if effectivity > 0.0 { effectivity } else { 1.0 }
}

fn effective_scale_fluid_usage(scale_fluid_usage: Option<bool>) -> bool {
    scale_fluid_usage.unwrap_or(false)
}

/// Can this named fluid provide the source's kind of energy, before applying
/// inlet limits? Abstract conversions can only see this first criterion.
pub fn fluid_energy_carrier(
    source: &FluidEnergySource,
    name: &str,
    fluid: &FluidComponent,
) -> bool {
    if source
        .fluid_box
        .filter
        .as_deref()
        .is_some_and(|f| !f.is_empty() && f != name)
    {
        return false;
    }
    if source.burns_fluid() {
        fluid.fuel_value().amount > 0.
    } else {
        fluid.heat_capacity().amount > 0. && fluid.max_temperature() > fluid.default_temperature
    }
}

/// Intersect an inclusive prototype interval with the temperature domain of
/// DualVar::Fluid. Truncating either endpoint may admit an out-of-range input,
/// including at negative temperatures. A singleton remains a singleton.
pub fn integer_temperature_range([lo, hi]: [f64; 2]) -> Option<[i32; 2]> {
    if !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    let lo = lo.ceil().max(f64::from(i32::MIN));
    let hi = hi.floor().min(f64::from(i32::MAX));
    (lo <= hi).then_some([lo as i32, hi as i32])
}

/// The named conversion rows use exactly the same integer temperature
/// domain as a physical inlet. A fuel can be burnt at its default grade.
pub fn fluid_fuel_grades(fluid: &FluidComponent) -> Result<[i32; 2], &'static str> {
    let energy = fluid.fuel_value().amount;
    if energy <= 0. || !energy.is_finite() {
        return Err("没有有效的正热值");
    }
    integer_temperature_range(fluid.input_bounds(None, None)).ok_or("没有可用的整数燃料温度")
}

/// Extracting sensible heat requires a temperature *above* the default.
pub fn fluid_heat_grades(fluid: &FluidComponent) -> Result<[i32; 2], &'static str> {
    let cap = fluid.heat_capacity().amount;
    if cap <= 0. || !cap.is_finite() {
        return Err("没有有效的正比热容");
    }
    let empty = "没有高于默认温度的可用整数温度";
    let [mut lo, hi] = integer_temperature_range(fluid.input_bounds(None, None)).ok_or(empty)?;
    if f64::from(lo) <= fluid.default_temperature {
        lo = lo.checked_add(1).ok_or(empty)?;
    }
    (lo <= hi).then_some([lo, hi]).ok_or(empty)
}

/// Admissible input temperatures of a fluid power source. Burning uses the
/// entire interval. Drawing sensible heat also needs a point above the fluid's
/// default temperature. Keep the admission rule common to planning and replay.
pub fn fluid_energy_bounds(
    source: &FluidEnergySource,
    name: &str,
    fluid: &FluidComponent,
) -> Option<[f64; 2]> {
    if !fluid_energy_carrier(source, name, fluid) {
        return None;
    }
    let [lower, upper] = fluid.input_bounds(
        source.minimum_input_temperature,
        source.maximum_input_temperature,
    );
    (lower <= upper && (source.burns_fluid() || upper > fluid.default_temperature))
        .then_some([lower, upper])
}

fn fluid_record<'a>(ctx: &'a Context, name: &str) -> Option<&'a FluidComponent> {
    ctx.prototype
        .get(PrototypeGroup::Fluid, name)
        .and_then(|record| record.component::<FluidComponent>())
}

/// 显式选择的物品须能在这个燃烧室中使用。自动供能走 ItemFuel 转换流，
/// 由供需两侧的类别和燃尽产物约束匹配，不在此处指定物品。
pub fn burner_item<'a>(
    store: &'a PrototypeStore,
    source: &BurnerEnergySource,
    name: &str,
) -> Result<&'a ItemComponent, &'static str> {
    let item = store
        .get(PrototypeGroup::Item, name)
        .and_then(|record| record.component::<ItemComponent>())
        .ok_or("找不到燃料物品")?;
    check_burner_item(source, item)?;
    Ok(item)
}

/// Same physical check for an already borrowed item during a catalogue scan.
pub fn check_burner_item(
    source: &BurnerEnergySource,
    item: &ItemComponent,
) -> Result<(), &'static str> {
    let value = item.fuel_value().amount;
    if !value.is_finite() || value <= 0. {
        return Err("物品没有有效热值");
    }
    if !source
        .fuel_categories
        .iter()
        .any(|c| item.fuel_categories.contains(c))
    {
        return Err("燃料类别与燃烧室不匹配");
    }
    if !item.burnt_result.is_empty() && source.burnt_inventory_size.unwrap_or(0) == 0 {
        return Err("设备没有燃尽产物槽");
    }
    Ok(())
}

fn burner_demand(source: &BurnerEnergySource) -> DualVar {
    DualVar::ItemFuel {
        category: source.fuel_categories.clone(),
        has_burnt_result: source.burnt_inventory_size.is_some_and(|size| size > 0),
    }
}

/// One pump at the maximum sustained rate of its electrical connection.
/// Rate is in fluid units/s. Watts include any explicit drain.
#[derive(Debug, Clone, Copy)]
pub struct PumpLoad<'a> {
    pub rate: f64,
    pub watts: f64,
    fraction: f64,
    source: Option<&'a ElectricEnergySource>,
}

impl PumpLoad<'_> {
    pub(crate) fn add_energy(self, flow: &mut Flow) {
        if let Some(source) = self.source {
            add_electric_load(flow, source, &Effect::default(), self.watts, self.fraction);
        }
    }
}

/// Factorio 2.1.28: quality scales both the intake limit and the nominal
/// pumping speed, not the rated work power. A restricted inlet first
/// supplies the work, then any explicit drain. The implicit drain is zero
/// even though the 2.1 prototype documentation says otherwise.
pub fn pump_load(pump: &OffshorePumpComponent, quality: f64) -> Result<PumpLoad<'_>, &'static str> {
    let rate = pump.pumping_speed * 60. * quality;
    if !rate.is_finite() || rate <= 0. {
        return Err("抽取速率必须为有限正数");
    }
    let source = match &pump.energy_source {
        EnergySource::Void => {
            return Ok(PumpLoad {
                rate,
                watts: 0.,
                fraction: 1.,
                source: None,
            });
        }
        EnergySource::Electric(source) => source,
        EnergySource::Burner(_) => return Err("暂不支持固体燃料供能的海上泵"),
        EnergySource::Fluid(_) => return Err("暂不支持流体供能的海上泵"),
        EnergySource::Heat(_) => return Err("暂不支持热量供能的海上泵"),
    };
    let rated = pump.energy_usage.amount * 60.;
    if !rated.is_finite() || rated <= 0. {
        return Err("额定用电功率必须为有限正数");
    }
    let drain = electric_drain_watts(&pump.energy_source, pump.energy_usage, false);
    if drain < 0. || !(rated + drain).is_finite() {
        return Err("待机功耗或总功率无效");
    }
    let watts = match source.input_flow_limit {
        None => rated + drain,
        Some(limit) => {
            let cap = limit.amount * 60. * quality;
            if !cap.is_finite() || cap <= 0. {
                return Err("电力输入上限须为有限正数，零输入时无法抽取流体");
            }
            cap.min(rated + drain)
        }
    };
    let fraction = (watts / rated).min(1.);
    Ok(PumpLoad {
        rate: rate * fraction,
        watts,
        fraction,
        source: Some(source),
    })
}

fn add_electric_load(
    flow: &mut Flow,
    source: &ElectricEnergySource,
    effects: &Effect,
    watts: f64,
    fraction: f64,
) {
    add(flow, DualVar::Electricity, -watts);
    add_emissions(flow, &source.emissions_per_minute, effects, fraction);
}

/// Check the generator itself, independent of the fuels installed in the
/// catalog. Expansion emits nominal pollution; a metered item conversion
/// adjusts only the share of fuel actually assigned to this burner.
pub fn validate_burner_generator(generator: &BurnerGeneratorComponent) -> Result<(), &'static str> {
    burner_generator_watts(generator).map(|_| ())
}

fn burner_generator_watts(generator: &BurnerGeneratorComponent) -> Result<f64, &'static str> {
    let source = &generator.burner;
    let rated = generator.max_power_output.amount * 60.;
    if !rated.is_finite() || rated <= 0. {
        return Err("额定发电功率必须为有限正数");
    }
    let watts = match generator.energy_source.output_flow_limit {
        Some(limit) if !limit.amount.is_finite() || limit.amount <= 0. => {
            return Err("发电机电力输出上限必须为有限正数");
        }
        Some(limit) => rated.min(limit.amount * 60.),
        None => rated,
    };
    let demand = watts / source.effectivity;
    if !demand.is_finite() || demand <= 0. {
        return Err("燃烧效率或所需燃料功率无效");
    }
    if source.fuel_inventory_size == Some(0)
        || source.fuel_categories.is_empty()
        || source.fuel_categories.iter().any(String::is_empty)
    {
        return Err("没有有效的燃料槽或燃料类别");
    }
    Ok(watts)
}

/// Factorio 2.1.28 中品质同时缩放输出、燃烧室消耗和排放。
/// 电口限流在品质之前生效，燃烧室排放随实际负载变化，电侧排放不生效。
pub(crate) fn burner_generator_flow(
    generator: &BurnerGeneratorComponent,
    quality: f64,
) -> Option<Flow> {
    let base = burner_generator_watts(generator).ok()?;
    let source = &generator.burner;
    let watts = base * quality;
    let demand = watts / source.effectivity;
    if !watts.is_finite() || watts <= 0. || !demand.is_finite() || demand <= 0. {
        return None;
    }
    let mut flow = Flow::default();
    add(&mut flow, DualVar::Electricity, watts);
    add(&mut flow, burner_demand(source), -demand);
    add_emissions(
        &mut flow,
        &source.emissions_per_minute,
        &Effect::default(),
        watts / (generator.max_power_output.amount * 60.),
    );
    Some(flow)
}

fn add_emissions(
    flow: &mut Flow,
    emissions_per_minute: &std::collections::BTreeMap<String, f64>,
    effects: &Effect,
    scale: f64,
) {
    let multiplier = (1.0 + effects.pollution) * (1.0 + effects.consumption);
    for (name, amount) in emissions_per_minute {
        add(
            flow,
            DualVar::Pollution { name: name.clone() },
            amount * multiplier * scale / 60.0,
        );
    }
}

/// 应用流体能源的每 tick 消耗规则。
fn fluid_usage(requested: f64, maximum: f64, scale_usage: bool, fulfillment: &mut f64) -> f64 {
    if requested <= 0.0 {
        return 0.0;
    }
    if maximum <= 0.0 {
        return requested;
    }

    let mut used = requested;
    if used > maximum {
        *fulfillment = (*fulfillment).min(maximum / used);
        used = maximum;
    } else if !scale_usage {
        // 不随负载缩放消耗时，流体来源固定按声明的最大速率消耗。
        used = maximum;
    }
    used
}

/// Heat below min_working_temperature is reserved in the buffer. Each
/// tick only the excess C * (T - Tmin) can be drawn. This is the steady
/// state at the consumer, before any pipe losses or distance constraints.
#[derive(Clone, Copy, Debug)]
pub struct HeatLoad {
    pub temperature: f64,
    pub fraction: f64,
}

pub fn heat_load(source: &HeatEnergySource, joules_per_tick: f64, limit: Option<f64>) -> HeatLoad {
    let floor = source.min_working_temperature;
    let capacity = source.specific_heat.amount;
    let mut ceiling = limit.unwrap_or(f64::INFINITY);
    if source.max_temperature > 0. {
        ceiling = ceiling.min(source.max_temperature);
    }
    // Incomplete older data may lack the heat capacity. In that case the
    // working threshold remains strict, without inventing a temperature drop.
    let rated = if capacity > 0. && joules_per_tick > 0. {
        (floor + joules_per_tick / capacity).max(floor.next_up())
    } else if floor > 15. {
        floor.next_up()
    } else {
        floor
    };
    let fraction = if ceiling <= floor {
        0.
    } else if ceiling >= rated {
        1.
    } else {
        ((ceiling - floor) * capacity / joules_per_tick).clamp(0., 1.)
    };
    HeatLoad {
        temperature: rated.min(ceiling),
        fraction,
    }
}

pub(crate) fn heat_flow(
    source: &HeatEnergySource,
    usage: f64,
    effects: &Effect,
    load: HeatLoad,
    fulfillment: &mut f64,
) -> Flow {
    let mut flow = Flow::default();
    *fulfillment = fulfillment.min(load.fraction);
    add(
        &mut flow,
        DualVar::heat_at(load.temperature),
        -usage * load.fraction,
    );
    add_emissions(
        &mut flow,
        &source.emissions_per_minute,
        effects,
        load.fraction,
    );
    flow
}

/// 将能源配置转换为每秒流量系数。
///
/// 未选流体燃料时只知道能量需求。抽象能源行无法确定某台设备实际
/// 消耗的流体与体积，核算该设备的废液收支前须指定燃料。
pub fn energy_source_as_flow(
    ctx: &Context,
    energy_source: &EnergySource,
    energy_usage: EnergyAmount,
    effects: &Effect,
    fuel: Option<&FuelSpec<'_>>,
    is_assembling_machine: bool,
    fulfillment: &mut f64,
) -> Flow {
    checked_energy_flow(
        ctx,
        energy_source,
        energy_usage,
        effects,
        fuel,
        is_assembling_machine,
        fulfillment,
    )
    .unwrap_or_else(|| {
        *fulfillment = 0.;
        Flow::default()
    })
}

/// 展开需要区分不兼容的燃料与正常的空能源流（例如 Void）。
/// 无效的燃烧室配置不能产生任何列，包括不按 fulfillment 缩放的聚变产物。
pub(crate) fn checked_energy_flow(
    ctx: &Context,
    energy_source: &EnergySource,
    energy_usage: EnergyAmount,
    effects: &Effect,
    fuel: Option<&FuelSpec<'_>>,
    is_assembling_machine: bool,
    fulfillment: &mut f64,
) -> Option<Flow> {
    let mut flow =
        checked_operating_flow(ctx, energy_source, energy_usage, effects, fuel, fulfillment)?;
    let drain = electric_drain_watts(energy_source, energy_usage, is_assembling_machine);
    add(&mut flow, DualVar::Electricity, -drain);
    Some(flow)
}

/// The energy source draws this even while the machine is idle. In
/// Factorio a consumption effect changes only working power. Keep the
/// fixed term separate so pricing never needs to subtract it back out.
pub(crate) fn electric_drain_watts(
    source: &EnergySource,
    rated: EnergyAmount,
    crafting: bool,
) -> f64 {
    let EnergySource::Electric(source) = source else {
        return 0.;
    };
    match source.drain {
        Some(drain) => drain.amount * 60.,
        None if crafting => rated.amount * 60. / 30.,
        None => 0.,
    }
}

pub(crate) fn checked_operating_flow(
    ctx: &Context,
    energy_source: &EnergySource,
    energy_usage: EnergyAmount,
    effects: &Effect,
    fuel: Option<&FuelSpec<'_>>,
    fulfillment: &mut f64,
) -> Option<Flow> {
    let mut flow = Flow::default();
    let usage = energy_usage.amount * 60.0 * (1.0 + effects.consumption);

    match energy_source {
        EnergySource::Void => {}
        EnergySource::Electric(source) => {
            add_electric_load(&mut flow, source, effects, usage, 1.0);
        }
        EnergySource::Heat(source) => {
            let load = heat_load(source, usage / 60., None);
            return Some(heat_flow(source, usage, effects, load, fulfillment));
        }
        EnergySource::Burner(source) => {
            let usage = usage / effective_effectivity(source.effectivity);
            let mut fuel_emissions_multiplier = 1.0;

            match fuel {
                Some(FuelSpec::Item(item_spec)) => {
                    let item = burner_item(ctx.prototype, source, item_spec.name).ok()?;
                    let burn_rate = usage / item.fuel_value().amount;
                    add(
                        &mut flow,
                        DualVar::Item(crate::id::IdWithQuality::new(
                            item_spec.name,
                            item_spec.quality,
                        )),
                        -burn_rate,
                    );
                    if !item.burnt_result.is_empty() {
                        add(
                            &mut flow,
                            DualVar::Item(crate::id::IdWithQuality::new(
                                item.burnt_result.clone(),
                                item_spec.quality,
                            )),
                            burn_rate,
                        );
                    }
                    fuel_emissions_multiplier = item.fuel_emissions_multiplier;
                }
                Some(FuelSpec::Fluid(_)) => return None,
                None => add(&mut flow, burner_demand(source), -usage),
            }

            add_emissions(
                &mut flow,
                &source.emissions_per_minute,
                effects,
                fuel_emissions_multiplier,
            );
        }
        EnergySource::Fluid(source) => {
            let usage = usage / effective_effectivity(source.effectivity);
            let maximum = source.fluid_usage_per_tick * 60.0;
            let scale_usage = effective_scale_fluid_usage(source.scale_fluid_usage);
            let burns_fluid = source.burns_fluid();

            match fuel {
                Some(FuelSpec::Fluid(spec)) => {
                    let Some(fluid) = fluid_record(ctx, spec.fuel) else {
                        *fulfillment = 0.;
                        return Some(flow);
                    };
                    let Some([lower, upper]) = fluid_energy_bounds(source, spec.fuel, fluid) else {
                        *fulfillment = 0.;
                        return Some(flow);
                    };
                    // 烧燃料（burns_fluid）：出力只取决于 fuel_value，**与温度无关**，
                    // 所以消耗"任意温度"的该流体——用覆盖整个可行温度区间的变量，
                    // 具体温度交给辅助的温度转换去挑（与燃料型发电机同一范式）。
                    // 利用流体热（burns_fluid = false）：热量随温度变化，必须钉在一点。
                    if !burns_fluid && !(lower..=upper).contains(&spec.temperature) {
                        *fulfillment = 0.0;
                        return Some(flow);
                    }
                    let Some(temperature) = integer_temperature_range(if burns_fluid {
                        [lower, upper]
                    } else {
                        [spec.temperature; 2]
                    }) else {
                        *fulfillment = 0.;
                        return Some(flow);
                    };
                    let (requested, fuel_emissions_multiplier) = if burns_fluid {
                        (
                            usage / fluid.fuel_value().amount,
                            fluid.emissions_multiplier,
                        )
                    } else {
                        let temperature_difference = spec.temperature - fluid.default_temperature;
                        if temperature_difference <= 0.0 {
                            *fulfillment = 0.0;
                            return Some(flow);
                        }
                        (
                            usage / fluid.heat_capacity().amount / temperature_difference,
                            fluid.emissions_multiplier,
                        )
                    };
                    let used = fluid_usage(requested, maximum, scale_usage, fulfillment);
                    // The selected hot fluid already supplies its sensible heat:
                    // requested = usage / (capacity * temperature_difference).
                    // A separate FluidHeat demand would require a *second* batch
                    // of fluid. Only the unspecified-fuel branch needs that row.
                    add(
                        &mut flow,
                        DualVar::Fluid {
                            name: spec.fuel.to_string(),
                            temperature,
                        },
                        -used,
                    );
                    if let Some(spent) = source.effective_spent_fluid(fluid) {
                        add(&mut flow, spent_fluid_key(ctx, spent), used * spent.amount);
                    }
                    add_emissions(
                        &mut flow,
                        &source.emissions_per_minute,
                        effects,
                        fuel_emissions_multiplier,
                    );
                }
                Some(FuelSpec::Item(_)) => *fulfillment = 0.,
                None => {
                    // 未指定具体流体时，求解器只记录能量缺口；
                    // 由具体供给机制（流体燃料/锅炉等）在后续转换流步骤补齐匹配的抽象流。
                    let filter = source.fluid_box.filter.clone().unwrap_or_default();
                    if burns_fluid {
                        // 燃烧流体：消耗"流体燃料"抽象能量（热值流体被燃烧）。
                        add(&mut flow, DualVar::FluidFuel { filter }, -usage);
                    } else {
                        // 利用流体热源：消耗"流体热量"抽象能量。
                        add(&mut flow, DualVar::FluidHeat { filter }, -usage);
                    }
                    add_emissions(&mut flow, &source.emissions_per_minute, effects, 1.0);
                }
            }
        }
    }
    Some(flow)
}

pub(crate) fn spent_fluid_key(
    ctx: &Context,
    spent: &metatorio_data::SpentFluidSpecification,
) -> DualVar {
    let temperature = ctx.prototype.spent_fluid_temperature(spent);
    DualVar::Fluid {
        name: spent.name.clone(),
        temperature: [temperature as i32; 2],
    }
}
