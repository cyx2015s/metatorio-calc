//! 工厂组件（Mechanic）枚举与插件配置。
//!
//! **`Mechanic` 表示工厂的 1 个组件（单个生产单元）**，不是列表：
//! 如 `Mechanic::Recipe(RecipeMechanic)` 即 1 个配方 + 1 个机器 + 可选燃料 +
//! 可选插件配置；工厂整体是用户层的 `Vec<Mechanic>`。
//!
//! 纯数据层：求解逻辑（AsFlow）与偏好配置（machine_preferences/enumerate_*）
//! 均不在此层。

use metatorio_data::store::PrototypeStore;
use metatorio_data::types::BoilerMode;
use metatorio_data::{
    BoilerComponent, CraftingMachineComponent, MiningDrillComponent, ReactorComponent,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::id::IdWithQuality;

// ── 插件配置（ModuleConfig 体系，纯数据）─────────────────────────

/// 一个机器实例的插件/插件塔配置。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ModuleConfig {
    pub modules: Vec<IdWithQuality>,
    pub beacons: Vec<BeaconConfig>,
}

// 插件/插件塔效果与耗电（迁移自 metatorio-egui ModuleConfig::get_effect/get_consumption）

use crate::context::Context;
use metatorio_data::types::{BeaconCounter, Effect, EnergySource};
use metatorio_data::{BeaconComponent, ModuleComponent, QualityComponent};

fn module_prototype<'a>(
    ctx: &'a Context,
    name: &str,
) -> Option<&'a metatorio_data::store::PrototypeRecord> {
    // module 原型含 ItemComponent → Item 组
    ctx.prototype.item(name)
}

fn beacon_prototype<'a>(
    ctx: &'a Context,
    name: &str,
) -> Option<&'a metatorio_data::store::PrototypeRecord> {
    // beacon 原型含 EntityComponent → Entity 组
    ctx.prototype.entity(name)
}

/// 品质组件按 order 排序后的第 `level` 个。
pub(crate) fn quality_by_level<'a>(
    ctx: &'a Context,
    level: usize,
) -> Option<&'a metatorio_data::QualityComponent> {
    let name = ctx.prototype.quality_order().get(level)?;
    ctx.prototype
        .get(metatorio_data::store::PrototypeGroup::Quality, name)
        .and_then(|record| record.component::<QualityComponent>())
}

pub fn module_effect_at_quality(module: &ModuleComponent, quality: &QualityComponent) -> Effect {
    let raw_effect = module.effect;
    let scale = |value: f64, module_factor: f64, quality_factor: f64| {
        value * (1.0 - module_factor + quality_factor * module_factor)
    };
    Effect {
        consumption: scale(
            raw_effect.consumption,
            module.consumption_quality_multiplier(),
            quality.module_consumption_multiplier(),
        ),
        pollution: scale(
            raw_effect.pollution,
            module.pollution_quality_multiplier(),
            quality.module_pollution_multiplier(),
        ),
        productivity: scale(
            raw_effect.productivity,
            module.productivity_quality_multiplier(),
            quality.module_productivity_multiplier(),
        ),
        quality: scale(
            raw_effect.quality,
            module.quality_quality_multiplier(),
            quality.module_quality_multiplier(),
        ),
        speed: scale(
            raw_effect.speed,
            module.speed_quality_multiplier(),
            quality.module_speed_multiplier(),
        ),
    }
}

/// The same quality adjustment is used by direct expansion and by the
/// planner when it prepares a table of module effects for a machine.
pub fn module_effect(ctx: &Context, module: &IdWithQuality) -> Option<Effect> {
    let proto = module_prototype(ctx, &module.id)?.component::<ModuleComponent>()?;
    let quality = ctx.game.quality_level(&module.quality);
    Some(
        quality_by_level(ctx, quality)
            .map(|q| module_effect_at_quality(proto, q))
            .unwrap_or(proto.effect),
    )
}

impl ModuleConfig {
    /// All explicit qualities, including the tower and zero-count modules
    /// which can be enabled without selecting their prototype again.
    pub fn quality_ids(&self) -> impl Iterator<Item = &IdWithQuality> {
        self.modules
            .iter()
            .chain(self.beacons.iter().flat_map(|beacon| {
                std::iter::once(&beacon.beacon)
                    .chain(beacon.modules.iter().map(|(module, _)| module))
            }))
    }

    /// 插件与插件塔的效果汇总（迁移自 egui ModuleConfig::get_effect）。
    ///
    /// **不区分目标机器**：等价于 [`Self::get_effect_for`] 的 `receiver = None`。
    /// 制造机的生产路径请用 [`Self::get_effect_on`]，同时考虑接收器和脚本塔。
    pub fn get_effect(&self, ctx: &Context) -> Effect {
        self.get_effect_for(ctx, None)
    }

    /// 仅汇总显式配置的插件和塔，考虑接收器的开关。
    /// - `receiver.uses_module_effects == false` → 机器自身插件无效（忽略 `modules`）；
    /// - `receiver.uses_beacon_effects == false` → 插件塔对该机器无效（忽略 `beacons`）。
    ///
    /// `None` = 不做限制（等价于两者都为 true）。
    pub fn get_effect_for(
        &self,
        ctx: &Context,
        receiver: Option<&metatorio_data::EffectReceiver>,
    ) -> Effect {
        self.combined_effect(ctx, None, receiver)
    }

    /// Include the force's scripted tower for this specific machine. The
    /// receiver alone cannot identify a machine with a script-owned bonus.
    pub fn get_effect_on(
        &self,
        ctx: &Context,
        machine: &str,
        receiver: Option<&metatorio_data::EffectReceiver>,
    ) -> Effect {
        self.combined_effect(ctx, Some(machine), receiver)
    }

    fn combined_effect(
        &self,
        ctx: &Context,
        machine: Option<&str>,
        receiver: Option<&metatorio_data::EffectReceiver>,
    ) -> Effect {
        let uses_modules = receiver.is_none_or(|receiver| receiver.uses_module_effects);
        let mut total_effect = Effect::default();
        if uses_modules {
            for module in &self.modules {
                if let Some(effect) = module_effect(ctx, module) {
                    total_effect = total_effect + effect;
                }
            }
        }
        Self::visit_beacon_effects(ctx, machine, receiver, &self.beacons, |effect| {
            total_effect = total_effect + effect;
        });
        total_effect
    }

    /// Explicit towers only, as in [`Self::get_effect_for`].
    pub fn for_each_beacon_effect(
        &self,
        ctx: &Context,
        receiver: Option<&metatorio_data::EffectReceiver>,
        add: impl FnMut(Effect),
    ) {
        Self::visit_beacon_effects(ctx, None, receiver, &self.beacons, add);
    }

    /// Report tower contributions in application order, after machine
    /// modules. Pricing must preserve that order, including when the list
    /// of player-built towers is empty. A scripted tower is pre-resolved
    /// and belongs to a distinct, non-buildable type. Its single hit affects
    /// total-count profiles, never another tower's sockets or type count.
    pub fn visit_beacon_effects(
        ctx: &Context,
        machine: Option<&str>,
        receiver: Option<&metatorio_data::EffectReceiver>,
        beacons: &[BeaconConfig],
        mut add: impl FnMut(Effect),
    ) {
        if receiver.is_some_and(|r| !r.uses_beacon_effects) {
            return;
        }
        let scripted = machine.and_then(|id| ctx.prototype.scripted_beacon_effect(id));
        if let Some(effect) = scripted {
            add(effect);
        }
        if beacons.is_empty() {
            return;
        }
        let mut beacon_count = 0usize;
        let mut beacon_count_by_type: crate::prim_var::AIndexMap<String, usize> =
            Default::default();
        for bc in beacons {
            if beacon_prototype(ctx, &bc.beacon.id)
                .and_then(|record| record.component::<BeaconComponent>())
                .is_some()
            {
                beacon_count += bc.count;
                *beacon_count_by_type
                    .entry(bc.beacon.id.clone())
                    .or_insert(0) += bc.count;
            }
        }
        let total_hits = beacon_count.saturating_add(usize::from(scripted.is_some()));
        for bc in beacons {
            if bc.count == 0 || beacon_count == 0 {
                continue;
            }
            if let Some(record) = beacon_prototype(ctx, &bc.beacon.id)
                && let Some(bp) = record.component::<BeaconComponent>()
            {
                let beacon_quality = ctx.game.quality_level(&bc.beacon.quality);
                let effective_module_slots =
                    crate::modules::ModuleHost::Beacon(bp).slots(ctx.prototype, &bc.beacon.quality);
                let profile_multiplier = match bp.beacon_counter {
                    Some(BeaconCounter::SameType) => {
                        let count = beacon_count_by_type
                            .get(&bc.beacon.id)
                            .copied()
                            .unwrap_or(0);
                        bp.get_profile(count)
                    }
                    _ => bp.get_profile(total_hits),
                };
                let base_efficiency = bp.distribution_effectivity
                    + bp.distribution_effectivity_bonus_per_quality_level
                        .unwrap_or(0.0)
                        * quality_by_level(ctx, beacon_quality)
                            .map(|q| q.level as f64)
                            .unwrap_or(0.0);
                for (module, count) in &bc.modules {
                    if let Some(module_effect) = module_effect(ctx, module) {
                        let count =
                            (*count).min(effective_module_slots.saturating_mul(beacon_count));
                        let total_module_effect =
                            module_effect * count as f64 * base_efficiency * profile_multiplier;
                        add(total_module_effect);
                    }
                }
            }
        }
    }

    /// 插件塔耗电量（考虑共享比例均摊），单位 W（每秒）。
    ///
    /// **不区分目标机器**：等价于 [`Self::get_consumption_for`] 的 `receiver = None`。
    pub fn get_consumption(&self, ctx: &Context) -> f64 {
        self.get_consumption_for(ctx, None)
    }

    /// 目标机器感知的插件塔耗电量：机器 `uses_beacon_effects == false` 时
    /// 插件塔对它完全无效（既无效果也不计能耗），返回 0。
    pub fn get_consumption_for(
        &self,
        ctx: &Context,
        receiver: Option<&metatorio_data::EffectReceiver>,
    ) -> f64 {
        if receiver.is_some_and(|receiver| !receiver.uses_beacon_effects) {
            return 0.0;
        }
        let mut total_consumption = 0.0;
        for bc in &self.beacons {
            if let Some(record) = beacon_prototype(ctx, &bc.beacon.id)
                && let Some(bp) = record.component::<BeaconComponent>()
            {
                let energy_usage = match &bp.energy_source {
                    EnergySource::Electric(_) => bp.energy_usage.amount * 60.0,
                    EnergySource::Void => 0.0,
                    _ => 0.0,
                };
                let quality = ctx.game.quality_level(&bc.beacon.quality);
                let quality_multiplier = quality_by_level(ctx, quality)
                    .map(|q| q.beacon_power_usage_multiplier)
                    .unwrap_or(1.0);
                let consumption_per_beacon = energy_usage / bc.share.max(1.0);
                total_consumption += consumption_per_beacon * bc.count as f64 * quality_multiplier;
            }
        }
        total_consumption
    }
}

/// 太阳能发电组件：用太阳能板 + 蓄电器按昼夜周期提供稳定平均电力。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SolarMechanic {
    pub solar_panel: IdWithQuality,
    pub accumulator: IdWithQuality,
}

/// 流体燃料机制：把热值流体燃烧为"流体燃料"抽象能量流。
/// 复刻原版 FluidFuelMechanic（fluid.rs）——擦除具体流体，减少 LP 空间膨胀；
/// 代价是流体污染倍率等属性无法体现（边缘需求）。
///
/// **只看热值，与温度无关**：输入是"任意温度的该流体"，用覆盖整个可行温度
/// 区间的变量表达，具体温度交给辅助的温度转换去挑——所以没有温度字段。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FluidFuelMechanic {
    pub fluid: String,
}

/// 流体热量机制：把高于默认温度的流体提取为"流体热量"抽象能量流。
/// 复刻原版 FluidHeatMechanic（fluid.rs）；温度不高于默认温度时不产热。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FluidHeatMechanic {
    pub fluid: String,
    /// 流体温度；None = 流体默认温度（不高于默认温度时不产热）。
    pub temperature: Option<i32>,
}

/// 单个插件塔（插件塔）的配置。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct BeaconConfig {
    /// 这种插件塔中的插件（数量是塔内插件数，不是塔数量）。
    pub modules: Vec<(IdWithQuality, usize)>,
    /// 插件塔本身。
    pub beacon: IdWithQuality,
    /// 插件塔的数量。
    pub count: usize,
    /// 插件塔共享比例：值为 x 表示平均一个插件塔能覆盖到 x 个机器，
    /// 计算插件塔的耗电时需要除以相应的数量。
    pub share: f64,
}

/// "添加插件塔"推入的默认配置：1 座插件塔、覆盖 1 台机器、normal 品质。
/// count = 0 会让插件塔行完全无效（无加成/无耗电），share = 0 会被
/// `max(1.0)` 静默掩盖成 1——两个默认值都不该是 0。
impl Default for BeaconConfig {
    fn default() -> Self {
        Self {
            modules: Vec::new(),
            beacon: IdWithQuality::default(),
            count: 1,
            share: 1.0,
        }
    }
}

// ── Mechanic 枚举 ────────────────────────────────────────────────
// 工厂的一个组件（单例配置）。每个变体持有 1 个 struct（不内联）。
// #[non_exhaustive]：机制集合会继续扩展，禁止外部穷尽匹配。

/// 明确燃料：语义上直接区分**物品燃料**（带品质）与**流体燃料**（名称 + 温度）。
///
/// 替代旧的 `fuel: Option<String>` + `fuel_temperature: Option<i32>` 二字段——
/// 旧形态把"物品燃料的品质"与"流体燃料的温度"挤在一个 i32 里，靠上下文（仓库
/// 里是流体还是物品）猜测；现在由枚举显式表达，无需猜。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Fuel {
    /// 物品燃料（如 burner 煤炭），带品质。
    Item { item: IdWithQuality },
    /// 流体燃料（热值流体）；`temperature` 为 None 时用流体默认温度。
    ///
    /// **烧燃料（burns_fluid）时该温度会被忽略**：燃料只看热值，输入取整个可行
    /// 温度区间。它只在"利用流体热"（burns_fluid = false，热量随温度变化）时生效。
    Fluid {
        fluid: String,
        #[serde(default)]
        temperature: Option<i32>,
    },
}

#[non_exhaustive]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Mechanic {
    Recipe(RecipeMechanic),
    Mining(MiningMechanic),
    Spoil(SpoilMechanic),
    Plant(PlantMechanic),
    ItemFuel(ItemFuelMechanic),
    ItemLaunch(ItemLaunchMechanic),
    Generator(GeneratorMechanic),
    Boiler(BoilerMechanic),
    Reactor(ReactorMechanic),
    FusionReactor(FusionReactorMechanic),
    FusionGenerator(FusionGeneratorMechanic),
    Solar(SolarMechanic),
    FluidFuel(FluidFuelMechanic),
    FluidHeat(FluidHeatMechanic),
    TileExtract(TileExtractMechanic),
    TileDispose(TileDisposeMechanic),
    VirtualScience(VirtualScienceMechanic),
}

/// References chosen on one document entry. The primary machine is the one
/// counted by a continuous activity. Beacons and accumulators can contribute
/// to cost and heating, but are not additional instances of that machine.
/// No prototype lookup, allocation or second copy of the document is needed.
#[derive(Clone, Copy, Default)]
pub struct MechanicRefs<'a> {
    pub machine: Option<&'a IdWithQuality>,
    pub recipe: Option<&'a IdWithQuality>,
    pub modules: Option<&'a ModuleConfig>,
    pub fuel: Option<&'a Fuel>,
    pub item: Option<&'a IdWithQuality>,
    pub accumulator: Option<&'a IdWithQuality>,
}

impl<'a> MechanicRefs<'a> {
    /// Include explicitly selected items even when a setting disables their
    /// contribution to the current LP. A subsequent plan can enable them again.
    pub fn quality_ids(self) -> impl Iterator<Item = &'a IdWithQuality> {
        let fuel = match self.fuel {
            Some(Fuel::Item { item }) => Some(item),
            _ => None,
        };
        [self.machine, self.recipe, self.item, self.accumulator, fuel]
            .into_iter()
            .flatten()
            .chain(self.modules.into_iter().flat_map(ModuleConfig::quality_ids))
    }
}

impl Mechanic {
    /// Keep this match exhaustive here. Outside core, matching the
    /// non-exhaustive enum would silently omit new kinds of equipment.
    pub fn references(&self) -> MechanicRefs<'_> {
        let mut refs = MechanicRefs::default();
        match self {
            Self::Recipe(m) => {
                refs.machine = Some(&m.machine);
                refs.recipe = Some(&m.recipe);
                refs.modules = Some(&m.module_config);
                refs.fuel = m.fuel.as_ref();
            }
            Self::Mining(m) => {
                refs.machine = Some(&m.machine);
                refs.modules = Some(&m.module_config);
                refs.fuel = m.fuel.as_ref();
            }
            Self::TileExtract(m) => refs.machine = Some(&m.machine),
            Self::Generator(m) => refs.machine = Some(&m.generator),
            Self::Boiler(m) => {
                refs.machine = Some(&m.boiler);
                refs.fuel = m.fuel.as_ref();
            }
            Self::Reactor(m) | Self::FusionReactor(m) => {
                refs.machine = Some(&m.reactor);
                refs.fuel = m.fuel.as_ref();
            }
            Self::FusionGenerator(m) => refs.machine = Some(&m.generator),
            Self::Solar(m) => {
                refs.machine = Some(&m.solar_panel);
                refs.accumulator = Some(&m.accumulator);
            }
            Self::Plant(m) => refs.item = Some(&m.seed),
            Self::Spoil(m) => refs.item = Some(&m.item),
            Self::TileDispose(m) => refs.item = Some(&m.item),
            Self::ItemFuel(m) => refs.item = Some(&m.item),
            Self::VirtualScience(m) => refs.item = Some(&m.item),
            Self::ItemLaunch(m) => refs.item = Some(&m.item),
            Self::FluidHeat(_) | Self::FluidFuel(_) => {}
        }
        refs
    }
}

/// Editable temperatures in °C. An absent slot and a present slot set to
/// `None` are different: only the latter requests the mechanism's default.
/// This borrows the document fields, including the temperature *inside*
/// an explicit fluid fuel. No second mutable representation is maintained.
#[derive(Default)]
pub struct TemperatureFields<'a> {
    pub input: Option<&'a mut Option<i32>>,
    pub output: Option<&'a mut Option<i32>>,
    pub fuel: Option<&'a mut Option<i32>>,
    /// Heat networks use fractional temperatures and an exclusive lower bound.
    pub heat: Option<(&'a mut Option<f64>, f64)>,
}

impl Mechanic {
    /// Resolve the available slots directly on the target. Drafts without a
    /// loaded machine prototype still support edits to their stored fields.
    pub fn temperature_fields_mut(
        &mut self,
        store: Option<&PrototypeStore>,
    ) -> TemperatureFields<'_> {
        let mut fields = TemperatureFields::default();
        let entity = |id: &str| store?.entity(id);
        let (fuel, source) = match self {
            Self::Boiler(m) => {
                let boiler = entity(&m.boiler.id).and_then(|r| r.component::<BoilerComponent>());
                let source = boiler.map(|b| &b.energy_source);
                fields.input = Some(&mut m.temperature);
                if boiler.is_none_or(|b| b.mode() == BoilerMode::HeatFluidInside) {
                    fields.output = Some(&mut m.output_temperature);
                }
                fields.heat = match source {
                    Some(EnergySource::Heat(h)) => {
                        Some((&mut m.heat_temperature, h.min_working_temperature.max(15.)))
                    }
                    None => Some((&mut m.heat_temperature, 15.)),
                    _ => None,
                };
                (&mut m.fuel, source)
            }
            Self::Generator(m) => {
                if !entity(&m.generator.id).is_some_and(|r| {
                    r.component::<metatorio_data::BurnerGeneratorComponent>()
                        .is_some()
                }) {
                    fields.input = Some(&mut m.temperature);
                }
                return fields;
            }
            Self::FusionGenerator(m) => {
                fields.input = Some(&mut m.temperature);
                return fields;
            }
            Self::FluidHeat(m) => {
                fields.input = Some(&mut m.temperature);
                return fields;
            }
            Self::Recipe(m) => (
                &mut m.fuel,
                entity(&m.machine.id)
                    .and_then(|r| r.component::<CraftingMachineComponent>())
                    .map(|m| &m.energy_source),
            ),
            Self::Mining(m) => (
                &mut m.fuel,
                entity(&m.machine.id)
                    .and_then(|r| r.component::<MiningDrillComponent>())
                    .map(|m| &m.energy_source),
            ),
            Self::Reactor(m) => (
                &mut m.fuel,
                entity(&m.reactor.id)
                    .and_then(|r| r.component::<ReactorComponent>())
                    .map(|m| &m.energy_source),
            ),
            // Fusion reactors use a burner. Their plasma temperature is
            // derived from neighbours and cannot be set as a fuel value.
            _ => return fields,
        };
        if let Some(Fuel::Fluid { fluid, temperature }) = fuel {
            let supported = match source {
                None => true,
                Some(EnergySource::Fluid(s)) => {
                    !s.burns_fluid()
                        && s.fluid_box
                            .filter
                            .as_deref()
                            .is_none_or(|f| f.is_empty() || f == fluid.as_str())
                }
                _ => false,
            };
            if supported {
                fields.fuel = Some(temperature);
            }
        }
        fields
    }
}

/// 将带品质的科研包兑换为同名、不带品质的科研价值。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VirtualScienceMechanic {
    pub item: IdWithQuality,
}

/// 地格抽取组件：在指定地格上放抽取机械，产出**该地格对应的流体**。
///
/// 地格决定产出什么（`TileComponent.fluid`：water / lava / heavy-oil / …），
/// 机械决定产出多少（`OffshorePumpComponent.pumping_speed`）。原版里
/// offshore-pump 的 `fluid_box` 没有 filter——抽什么由地格决定——所以这两件事
/// 必须分开配置。原版 offshore-pump 的 `energy_source` 是 `void`（不耗电）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TileExtractMechanic {
    /// 地格名（决定产出的流体）。
    pub tile: String,
    /// 抽取机械（决定速率）。
    pub machine: IdWithQuality,
}

/// 地格销毁组件：把物品扔到指定地格上销毁（原版的岩浆）。
///
/// 判据是地格的 `TileComponent.destroys_dropped_items`——不是所有地格都能销毁，
/// 所以地格必须显式指定。任何物品都可以扔进去。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TileDisposeMechanic {
    /// 地格名（必须有 `destroys_dropped_items`）。
    pub tile: String,
    /// 被销毁的物品。
    pub item: IdWithQuality,
}

// ── 组件配置 struct（迁移自 metatorio-egui 的 XxxInstance，单例语义）──

/// 配方组件：在机器中按插件配置生产指定配方。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecipeMechanic {
    pub recipe: IdWithQuality,
    pub machine: IdWithQuality,
    pub module_config: ModuleConfig,
    /// 明确燃料。流体能量源用 `Fuel::Fluid`，Burner 能量源用 `Fuel::Item`；
    /// Electric/Heat/Void 时无效（None）。
    pub fuel: Option<Fuel>,
}

/// 采矿组件。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MiningMechanic {
    pub resource: String,
    pub machine: IdWithQuality,
    pub module_config: ModuleConfig,
    /// 明确燃料；None = 自动选择/无需燃料。
    pub fuel: Option<Fuel>,
}

/// 变质组件。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpoilMechanic {
    pub item: IdWithQuality,
}

/// 种植组件。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlantMechanic {
    pub seed: IdWithQuality,
}

/// 物品燃料组件。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemFuelMechanic {
    pub item: IdWithQuality,
}

/// 物品发射（火箭运力）组件。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemLaunchMechanic {
    pub item: IdWithQuality,
    /// true = 重量火箭（RocketWeightCapacity），false = 堆叠火箭（RocketSlotCapacity）。
    pub weight_mode: bool,
}

/// 发电机组件。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneratorMechanic {
    pub generator: IdWithQuality,
    pub fluid: String,
    /// 输入流体温度；None 使用流体默认温度。
    pub temperature: Option<i32>,
}

/// 锅炉组件。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoilerMechanic {
    pub boiler: IdWithQuality,
    pub fluid: String,
    /// 输入流体温度；None 使用流体默认温度。
    pub temperature: Option<i32>,
    /// `HeatFluidInside` 模式的**输出**温度；None 使用流体最高温度。
    ///
    /// 该模式连续加热同一流体（原型不换流体、也没有 `target_temperature`），
    /// 所以输出温度可以任选：升得越高，同样的功率能推动的流量越小。
    /// `OutputToSeparatePipe` 模式忽略它（输出温度由原型 `target_temperature` 决定）。
    pub output_temperature: Option<i32>,
    /// 热源到达换热器时可维持的温度上限。None 按额定负荷运行。
    /// 仅影响热网设备，与进、出流体温度独立。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heat_temperature: Option<f64>,
    /// 明确燃料；None = 自动选择/无需燃料。
    pub fuel: Option<Fuel>,
}

/// 反应堆组件。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReactorMechanic {
    pub reactor: IdWithQuality,
    /// 为 `None` 时继承项目级邻居估算，缺省回退为 3。
    pub neighbours: Option<u8>,
    /// 明确燃料（反应堆通常使用物品）；None = 自动选择/无需燃料。
    pub fuel: Option<Fuel>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{Context, GameState};
    use metatorio_data::store::PrototypeStore;

    #[test]
    fn beacon_modules_contribute_to_effect() {
        let dump = serde_json::json!({
            "module": {
                "speed-module-3": {
                    "name": "speed-module-3",
                    "category": "speed",
                    "tier": 3,
                    "effect": { "speed": 0.5, "consumption": 0.5, "productivity": 0.0, "pollution": 0.0, "quality": 0.0 }
                }
            },
            "beacon": {
                "beacon": {
                    "name": "beacon",
                    "distribution_effectivity": 1.0,
                    "module_slots": 2,
                    "energy_usage": "480kW",
                    "energy_source": { "type": "electric" }
                }
            },
            "quality": {
                "normal": { "name": "normal", "level": 0 }
            }
        });
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");
        let game = GameState {
            qualities: vec!["normal".to_string()],
            max_quality: 0,
            ..Default::default()
        };
        let ctx = Context::new(&store, &game);

        // 无插件塔：速度为 0。
        let without = ModuleConfig {
            modules: vec![],
            beacons: vec![],
        };
        assert_eq!(without.get_effect(&ctx).speed, 0.0);
        // 一个插件塔 + 2 个速度插件 → 速度 > 0。
        let with_beacon = ModuleConfig {
            modules: vec![],
            beacons: vec![BeaconConfig {
                beacon: IdWithQuality::new("beacon", "normal"),
                count: 1,
                share: 1.0,
                modules: vec![(IdWithQuality::new("speed-module-3", "normal"), 2)],
            }],
        };
        let effect = with_beacon.get_effect(&ctx);
        assert!(
            effect.speed > 0.0,
            "插件塔中的插件应计入产出加成：{effect:?}"
        );
        // 插件塔耗电（均摊）> 0。
        assert!(with_beacon.get_consumption(&ctx) > 0.0);
    }

    /// 目标机器的 EffectReceiver 决定插件/插件塔是否生效：
    /// 不吃插件塔效果的机器（如熔炉）不应因插件塔获得加成，也不应为插件塔耗电。
    #[test]
    fn effect_receiver_flags_gate_modules_and_beacons() {
        let dump = serde_json::json!({
            "module": {
                "speed-module-3": {
                    "name": "speed-module-3",
                    "category": "speed",
                    "tier": 3,
                    "effect": { "speed": 0.5, "consumption": 0.5, "productivity": 0.0, "pollution": 0.0, "quality": 0.0 }
                }
            },
            "beacon": {
                "beacon": {
                    "name": "beacon",
                    "distribution_effectivity": 1.0,
                    "module_slots": 2,
                    "energy_usage": "480kW",
                    "energy_source": { "type": "electric" }
                }
            },
            "quality": { "normal": { "name": "normal", "level": 0 } }
        });
        let store = PrototypeStore::load(&dump).expect("dump 加载失败");
        let game = GameState::default();
        let ctx = Context::new(&store, &game);
        let config = ModuleConfig {
            modules: vec![IdWithQuality::new("speed-module-3", "normal")],
            beacons: vec![BeaconConfig {
                beacon: IdWithQuality::new("beacon", "normal"),
                count: 1,
                share: 1.0,
                modules: vec![(IdWithQuality::new("speed-module-3", "normal"), 2)],
            }],
        };
        // 注意：EffectReceiver 的 bool 字段 serde 默认 true，但 `Default` 派生
        // 给的是 false，所以必须显式写全关心的两个字段。
        let receiver = |modules: bool, beacons: bool| metatorio_data::EffectReceiver {
            uses_module_effects: modules,
            uses_beacon_effects: beacons,
            ..Default::default()
        };

        let full = config.get_effect(&ctx);
        assert!(full.speed > 0.0);
        assert!(config.get_consumption(&ctx) > 0.0);

        // 不吃插件塔：塔效果被忽略，只剩机器自身插件。
        let no_beacon = config.get_effect_for(&ctx, Some(&receiver(true, false)));
        assert!(no_beacon.speed > 0.0, "机器自身插件仍应生效");
        assert!(
            no_beacon.speed < full.speed,
            "忽略插件塔后速度应低于完整值：{no_beacon:?} vs {full:?}"
        );
        assert_eq!(
            config.get_consumption_for(&ctx, Some(&receiver(true, false))),
            0.0,
            "不吃插件塔效果的机器不应为插件塔计耗电"
        );

        // 不吃自身插件：只剩插件塔效果。
        let no_module = config.get_effect_for(&ctx, Some(&receiver(false, true)));
        assert!(no_module.speed > 0.0, "插件塔效果仍应生效");
        assert!(no_module.speed < full.speed);

        // 两者都不吃：完全没有效果。
        let neither = config.get_effect_for(&ctx, Some(&receiver(false, false)));
        assert_eq!(neither.speed, 0.0);
    }
}

/// 聚变反应堆复用反应堆的建筑身份、燃料与邻居数编辑语义。
pub type FusionReactorMechanic = ReactorMechanic;
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FusionGeneratorMechanic {
    pub generator: IdWithQuality,
    pub temperature: Option<i32>,
}
