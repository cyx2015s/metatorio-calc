//! 生成组件的扩展方法。
//!
//! 补充生成代码中带 `默认(schema):` 注释的字段——这些默认值无法由 codegen
//! 直接推断（非字面量、依赖其他字段或外部数据），只在注释中记录。
//!
//! 方法约定：**与字段同名**的方法返回该字段的**生效值**（effective value）——
//! 字段已设置则返回字段值，未设置（None）时回落到 schema 注释中的默认值。
//! 返回类型按字段形态分三档：
//! - Copy 标量/容器（f64/bool/u16/Color/Vector 等）→ `Option<T>` 值返回；
//! - 非 Copy 结构且默认值总是有语义（如 `EffectValueRange`/`BoundingBox`）→ `&T`，
//!   默认值用 `static`/`const` 提升为 `&'static`（含 Vec 的 Drop 类型必须 `static`，
//!   纯字面量可 `const`）；
//! - `Vec<T>` 字段 → `&[T]`（`as_deref()`）；默认值本身为 None 且 None 语义真实
//!   （如 `autoplace`=不可自动放置、`allowed_module_categories`=全部允许）→ 保留 `Option`。
//!
//! 需要组件外数据（name、其他组件、UtilityConstants 等）的默认值暂缺，以
//! `TODO(defaults):` 注释标注。

use std::sync::LazyLock;

use crate::types::{
    BoundingBox, Color, EffectTypeLimitation, EffectValueRangeOpt, EnergyAmount, Vector,
};

pub use crate::generated_components::*;

/// `{r=1, g=1, b=1, a=1}` 白色
const WHITE: Color = Color(255, 255, 255, 255);

/// 空碰撞盒（`{{0, 0}, {0, 0}}`，无碰撞）
const EMPTY_BOUNDING_BOX: BoundingBox = BoundingBox(Vector(0.0, 0.0), Vector(0.0, 0.0));

/// 默认(schema): No effects are allowed（含 Vec 有 Drop，const 不可提升为 `&'static`，用 static）
const NO_EFFECTS: EffectTypeLimitation = EffectTypeLimitation {
    allowed: [false; 5],
};

/// 默认(schema): All effects except quality are allowed
const LAB_EFFECTS: EffectTypeLimitation = EffectTypeLimitation {
    allowed: [true, true, true, true, false],
};

/// 默认(schema): All effects are allowed
const MINING_EFFECTS: EffectTypeLimitation = EffectTypeLimitation { allowed: [true; 5] };

/// 默认(schema): `{"crafting"}`（String 元素不可 const，惰性初始化）
static CRAFTING_CATEGORIES: LazyLock<Vec<String>> = LazyLock::new(|| vec!["crafting".to_string()]);

// ── EffectReceiver ────────────────────────────────────────────────

pub struct EffectValueRange {
    pub low: f64,
    pub high: f64,
}

const DEFAULT_EFFECT_VALUE_RANGE: EffectValueRange = EffectValueRange {
    low: -0.8,
    high: 1000.0,
};

const DEFAULT_QUALITY_VALUE_RANGE: EffectValueRange = EffectValueRange {
    low: 0.0,
    high: 1000.0,
};
trait EffectValueRangeExt {
    fn update(&self, other: EffectValueRange) -> EffectValueRange;
}
impl EffectValueRangeExt for Option<EffectValueRangeOpt> {
    fn update(&self, other: EffectValueRange) -> EffectValueRange {
        self.as_ref()
            .map(|r| EffectValueRange {
                low: r.low.unwrap_or(other.low),
                high: r.high.unwrap_or(other.high),
            })
            .unwrap_or(other)
    }
}

impl EffectReceiver {
    /// 默认(schema): `{ low = -0.8, high = 1000 }`
    pub fn consumption_limits(&self) -> EffectValueRange {
        self.consumption_limits.update(DEFAULT_EFFECT_VALUE_RANGE)
    }

    /// 默认(schema): `{ low = -0.8, high = 1000 }`
    pub fn pollution_limits(&self) -> EffectValueRange {
        self.pollution_limits.update(DEFAULT_EFFECT_VALUE_RANGE)
    }

    /// 默认(schema): `{ low = -0.8, high = 1000 }`
    pub fn productivity_limits(&self) -> EffectValueRange {
        self.productivity_limits.update(DEFAULT_EFFECT_VALUE_RANGE)
    }

    /// 默认(schema): `{ low = 0, high = 1000 }`
    pub fn quality_limits(&self) -> EffectValueRange {
        self.quality_limits.update(DEFAULT_QUALITY_VALUE_RANGE)
    }

    /// 默认(schema): `{ low = -0.8, high = 1000 }`
    pub fn speed_limits(&self) -> EffectValueRange {
        self.speed_limits.update(DEFAULT_EFFECT_VALUE_RANGE)
    }
}

// ── SurfaceCondition ──────────────────────────────────────────────

impl SurfaceCondition {
    /// 默认(schema): Max double
    pub fn max(&self) -> f64 {
        self.max.unwrap_or(f64::MAX)
    }

    /// 默认(schema): Lowest double
    pub fn min(&self) -> f64 {
        self.min.unwrap_or(f64::MIN)
    }
}

// ── IconData ──────────────────────────────────────────────────────

impl IconData {
    /// 默认(schema): `{0, 0}`
    pub fn shift(&self) -> Vector {
        self.shift.unwrap_or(Vector(0.0, 0.0))
    }

    /// 默认(schema): `{r=1, g=1, b=1, a=1}`
    pub fn tint(&self) -> Color {
        self.tint.unwrap_or(WHITE)
    }
}

// ── PrototypeBaseComponent ────────────────────────────────────────

impl PrototypeBaseComponent {
    /// 默认(schema): Value of `hidden`
    pub fn hidden_in_factoriopedia(&self) -> bool {
        self.hidden_in_factoriopedia.unwrap_or(self.hidden)
    }
}

// ── EntityComponent ───────────────────────────────────────────────

impl EntityComponent {
    /// 默认(schema): nil (entity is not autoplacable)——None 语义真实，保留
    pub fn autoplace(&self) -> Option<&AutoplaceSpecification> {
        self.autoplace.as_ref()
    }

    /// 默认(schema): Empty = `{{0, 0}, {0, 0}}`
    pub fn collision_box(&self) -> BoundingBox {
        self.collision_box.unwrap_or(EMPTY_BOUNDING_BOX)
    }

    /// 默认(schema): not minable——None 语义真实，保留
    pub fn minable(&self) -> Option<&MinableProperties> {
        self.minable.as_ref()
    }

    /// 默认(schema): calculated by the collision box height rounded up.
    pub fn tile_height(&self) -> i32 {
        self.tile_height.unwrap_or_else(|| {
            let height = self
                .collision_box
                .as_ref()
                .map_or(0.0, |b| (b.1).1 - (b.0).1);
            height.ceil() as i32
        })
    }

    /// 默认(schema): calculated by the collision box width rounded up.
    pub fn tile_width(&self) -> i32 {
        self.tile_width.unwrap_or_else(|| {
            let width = self
                .collision_box
                .as_ref()
                .map_or(0.0, |b| (b.1).0 - (b.0).0);
            width.ceil() as i32
        })
    }

    /// Physical footprint in north orientation. Each declared axis wins
    /// independently. A missing or empty box cannot imply a one-tile entity.
    pub fn tile_footprint(&self) -> Option<(i32, i32)> {
        let (width, height) = (self.tile_width(), self.tile_height());
        (width > 0 && height > 0).then_some((width, height))
    }

    pub fn tile_area(&self) -> Option<f64> {
        let (width, height) = self.tile_footprint()?;
        Some(f64::from(width) * f64::from(height))
    }
}

impl ReactorComponent {
    /// 无接口的缓冲区可能只供脚本读写，不能当作热源。
    pub fn can_supply_heat(&self) -> bool {
        !self.heat_buffer.connections.is_empty()
            && !matches!(&self.energy_source, crate::types::EnergySource::Heat(_))
    }
}

// ── 效果类型机器（AgriculturalTower/CraftingMachine/Beacon/Lab/MiningDrill）──

impl AgriculturalTowerComponent {
    /// 默认(schema): No effects are allowed
    pub fn allowed_effects(&self) -> EffectTypeLimitation {
        self.allowed_effects.unwrap_or(NO_EFFECTS)
    }

    /// 默认(schema): All module categories are allowed——None = 全部允许，语义真实，保留
    pub fn allowed_module_categories(&self) -> Option<&[String]> {
        self.allowed_module_categories.as_deref()
    }
}

impl CraftingMachineComponent {
    pub fn speed_at_quality(&self, name: &str, quality: Option<&QualityComponent>) -> f64 {
        self.crafting_speed
            * self
                .crafting_speed_quality_multiplier
                .get(name)
                .copied()
                .or_else(|| quality.map(QualityComponent::crafting_machine_speed_multiplier))
                .unwrap_or(1.)
    }

    /// Rated working energy per tick, before consumption effects. The
    /// electric source's default drain is based on the original rating.
    pub fn energy_at_quality(
        &self,
        name: &str,
        quality: Option<&QualityComponent>,
    ) -> EnergyAmount {
        if !self.quality_affects_energy_usage {
            return self.energy_usage;
        }
        let multiplier = self
            .energy_usage_quality_multiplier
            .get(name)
            .copied()
            .or_else(|| quality.map(|q| q.crafting_machine_energy_usage_multiplier))
            .unwrap_or(1.);
        EnergyAmount {
            amount: self.energy_usage.amount * multiplier,
        }
    }

    /// 默认(schema): No effects are allowed
    pub fn allowed_effects(&self) -> EffectTypeLimitation {
        self.allowed_effects.unwrap_or(NO_EFFECTS)
    }

    /// 默认(schema): All module categories are allowed——None = 全部允许，语义真实，保留
    pub fn allowed_module_categories(&self) -> Option<&[String]> {
        self.allowed_module_categories.as_deref()
    }
}

impl BeaconComponent {
    /// 默认(schema): No effects are allowed
    pub fn allowed_effects(&self) -> EffectTypeLimitation {
        self.allowed_effects.unwrap_or(NO_EFFECTS)
    }

    /// 默认(schema): All module categories are allowed——None = 全部允许，语义真实，保留
    pub fn allowed_module_categories(&self) -> Option<&[String]> {
        self.allowed_module_categories.as_deref()
    }

    pub fn get_profile(&self, beacon_count: usize) -> f64 {
        if self.profile.is_empty() {
            return 1.0;
        }
        let index = beacon_count.saturating_sub(1);
        if index < self.profile.len() {
            self.profile[index]
        } else {
            *self.profile.last().unwrap()
        }
    }
}

impl LabComponent {
    /// 默认(schema): All effects except quality are allowed
    pub fn allowed_effects(&self) -> EffectTypeLimitation {
        self.allowed_effects.unwrap_or(LAB_EFFECTS)
    }

    /// 默认(schema): All module categories are allowed——None = 全部允许，语义真实，保留
    pub fn allowed_module_categories(&self) -> Option<&[String]> {
        self.allowed_module_categories.as_deref()
    }
}

impl MiningDrillComponent {
    /// 默认(schema): All effects are allowed
    pub fn allowed_effects(&self) -> EffectTypeLimitation {
        self.allowed_effects.unwrap_or(MINING_EFFECTS)
    }

    /// 默认(schema): All module categories are allowed——None = 全部允许，语义真实，保留
    pub fn allowed_module_categories(&self) -> Option<&[String]> {
        self.allowed_module_categories.as_deref()
    }
}

impl crate::FluidBox {
    /// An empty optional filter in a partial dump names no fluid. Treat
    /// it consistently in row inspection, enumeration and physical output.
    pub fn filter(&self) -> Option<&str> {
        self.filter.as_deref().filter(|id| !id.is_empty())
    }
}

// ── FluidComponent ────────────────────────────────────────────────
impl FluidComponent {
    /// 默认(schema): value of `default_temperature`
    pub fn max_temperature(&self) -> f64 {
        self.max_temperature.unwrap_or(self.default_temperature)
    }

    /// Intersect a consumer's inlet with the fluid's inclusive physical
    /// range. The machine's *rated* temperature is not an inlet constraint.
    pub fn input_bounds(&self, minimum: Option<f64>, maximum: Option<f64>) -> [f64; 2] {
        let default = self.default_temperature;
        let max = self.max_temperature();
        [
            minimum.unwrap_or(default).max(default),
            maximum.unwrap_or(max).min(max),
        ]
    }
}

impl crate::types::FluidEnergySource {
    /// 缺省按显热提取，只有显式燃烧才使用燃料热值。
    pub fn burns_fluid(&self) -> bool {
        self.burns_fluid.unwrap_or(false)
    }

    /// Per unit of the actual input fluid, when the device has a spent-fluid outlet.
    pub fn effective_spent_fluid<'a>(
        &'a self,
        input: &'a FluidComponent,
    ) -> Option<&'a SpentFluidSpecification> {
        self.output_fluid_box.as_ref()?;
        // This field is not an Option. A missing declaration deserializes
        // to the empty-name default.
        let specified = (!self.spent_fluid.name.is_empty()).then_some(&self.spent_fluid);
        spent_fluid(specified, input)
    }
}

// Factorio 2.1.22, FluidPrototype.spent_fluid. An explicit zero yield
// overrides the input default just like a positive yield.
fn spent_fluid<'a>(
    specified: Option<&'a SpentFluidSpecification>,
    input: &'a FluidComponent,
) -> Option<&'a SpentFluidSpecification> {
    specified
        .or(input.spent_fluid.as_ref())
        .filter(|s| !s.name.is_empty() && s.amount.is_finite() && s.amount > 0.)
}

// ── TransportBeltConnectable ──────────────────────────────────────

impl TransportBeltConnectableComponent {
    /// 默认(schema): Empty = `{{0, 0}, {0, 0}}`
    pub fn collision_box(&self) -> BoundingBox {
        self.collision_box.unwrap_or(EMPTY_BOUNDING_BOX)
    }
}

// ── QualityComponent ──────────────────────────────────────────────
// 公式见 schema 注释；`level` 默认 0，`next_probability`/`previous_probability`
// 默认 0（生成代码 default fn），`default_multiplier`/`inventory_size_multiplier`
// 未设置时沿依赖链回落（`default_multiplier` → `1 + 0.3 * level`）。

impl QualityComponent {
    /// 默认(schema): 1 + `level`
    pub fn accumulator_capacity_multiplier(&self) -> f64 {
        self.accumulator_capacity_multiplier
            .unwrap_or(1.0 + self.level as f64)
    }

    /// 默认(schema): Value of `level`
    pub fn asteroid_collector_collection_radius_bonus(&self) -> f64 {
        self.asteroid_collector_collection_radius_bonus
            .unwrap_or(self.level as f64)
    }

    /// 默认(schema): Value of `level`
    pub fn beacon_module_slots_bonus(&self) -> u16 {
        self.beacon_module_slots_bonus.unwrap_or(self.level as u16)
    }

    /// 默认(schema): clamp(`level`, 0, 64)
    pub fn beacon_supply_area_distance_bonus(&self) -> f64 {
        self.beacon_supply_area_distance_bonus
            .unwrap_or_else(|| (self.level as f64).clamp(0.0, 64.0))
    }

    /// 默认(schema): Value of `inventory_size_multiplier`
    pub fn cargo_wagon_inventory_size_multiplier(&self) -> f64 {
        self.cargo_wagon_inventory_size_multiplier
            .unwrap_or_else(|| self.inventory_size_multiplier())
    }

    /// 默认(schema): clamp(`next_probability * 0.1, 0, 1)`
    pub fn chain_probability(&self) -> f64 {
        self.chain_probability
            .unwrap_or_else(|| (self.next_probability * 0.1).clamp(0.0, 1.0))
    }

    /// 默认(schema): Value of `level`
    pub fn crafting_machine_module_slots_bonus(&self) -> u16 {
        self.crafting_machine_module_slots_bonus
            .unwrap_or(self.level as u16)
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn crafting_machine_speed_multiplier(&self) -> f64 {
        self.crafting_machine_speed_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): 1 + 0.3 * `level`
    pub fn default_multiplier(&self) -> f64 {
        self.default_multiplier
            .unwrap_or(1.0 + 0.3 * self.level as f64)
    }

    /// 默认(schema): Value of `level`
    pub fn electric_pole_supply_area_distance_bonus(&self) -> f64 {
        self.electric_pole_supply_area_distance_bonus
            .unwrap_or(self.level as f64)
    }

    /// 默认(schema): 2 * `level`
    pub fn electric_pole_wire_reach_bonus(&self) -> f64 {
        self.electric_pole_wire_reach_bonus
            .unwrap_or(2.0 * self.level as f64)
    }

    /// 默认(schema): Value of `level`
    pub fn equipment_grid_height_bonus(&self) -> i16 {
        self.equipment_grid_height_bonus
            .unwrap_or(self.level as i16)
    }

    /// 默认(schema): Value of `level`
    pub fn equipment_grid_width_bonus(&self) -> i16 {
        self.equipment_grid_width_bonus.unwrap_or(self.level as i16)
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn fluid_wagon_capacity_multiplier(&self) -> f64 {
        self.fluid_wagon_capacity_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): 1 + `level`
    pub fn flying_robot_max_energy_multiplier(&self) -> f64 {
        self.flying_robot_max_energy_multiplier
            .unwrap_or(1.0 + self.level as f64)
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn inserter_speed_multiplier(&self) -> f64 {
        self.inserter_speed_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn inventory_size_multiplier(&self) -> f64 {
        self.inventory_size_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): Value of `level`
    pub fn lab_module_slots_bonus(&self) -> u16 {
        self.lab_module_slots_bonus.unwrap_or(self.level as u16)
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn lab_research_speed_multiplier(&self) -> f64 {
        self.lab_research_speed_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): 1 + 0.01 * `level`
    pub fn locomotive_power_multiplier(&self) -> f64 {
        self.locomotive_power_multiplier
            .unwrap_or(1.0 + 0.01 * self.level as f64)
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn logistic_cell_charging_energy_multiplier(&self) -> f64 {
        self.logistic_cell_charging_energy_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): Value of `level`
    pub fn logistic_cell_charging_station_count_bonus(&self) -> u32 {
        self.logistic_cell_charging_station_count_bonus
            .unwrap_or(self.level)
    }

    /// 默认(schema): Value of `level`
    pub fn mining_drill_mining_radius_bonus(&self) -> f64 {
        self.mining_drill_mining_radius_bonus
            .unwrap_or(self.level as f64)
    }

    /// 默认(schema): Value of `level`
    pub fn mining_drill_module_slots_bonus(&self) -> u16 {
        self.mining_drill_module_slots_bonus
            .unwrap_or(self.level as u16)
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn module_consumption_multiplier(&self) -> f64 {
        self.module_consumption_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn module_pollution_multiplier(&self) -> f64 {
        self.module_pollution_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn module_productivity_multiplier(&self) -> f64 {
        self.module_productivity_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn module_quality_multiplier(&self) -> f64 {
        self.module_quality_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn module_speed_multiplier(&self) -> f64 {
        self.module_speed_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): clamp(`previous_probability * 0.1, 0, 1)`
    pub fn previous_chain_probability(&self) -> f64 {
        self.previous_chain_probability
            .unwrap_or((self.previous_probability * 0.1).clamp(0.0, 1.0))
    }

    /// 默认(schema): min(1 + 0.1 * `level`, 3)
    pub fn range_multiplier(&self) -> f64 {
        self.range_multiplier
            .unwrap_or((1.0 + 0.1 * self.level as f64).min(3.0))
    }

    /// 默认(schema): 1 + 0.01 * `level`
    pub fn rolling_stock_max_speed_multiplier(&self) -> f64 {
        self.rolling_stock_max_speed_multiplier
            .unwrap_or(1.0 + 0.01 * self.level as f64)
    }

    /// 默认(schema): Value of `default_multiplier`
    pub fn spoil_ticks_multiplier(&self) -> f64 {
        self.spoil_ticks_multiplier
            .unwrap_or_else(|| self.default_multiplier())
    }

    /// 默认(schema): 1 + `level`
    pub fn tool_durability_multiplier(&self) -> f64 {
        self.tool_durability_multiplier
            .unwrap_or(1.0 + self.level as f64)
    }

    pub fn science_capacity_multiplier(&self) -> f64 {
        self.science_capacity_multiplier
            .unwrap_or_else(|| self.tool_durability_multiplier())
    }
}

// ── Recipe ────────────────────────────────────────────────────────

impl RecipeComponent {
    /// 默认(schema): All module categories are allowed——None = 全部允许，语义真实，保留
    pub fn allowed_module_categories(&self) -> Option<&[String]> {
        self.allowed_module_categories.as_deref()
    }

    /// 默认(schema): `{"crafting"}`
    pub fn categories(&self) -> &[String] {
        self.categories
            .as_deref()
            .unwrap_or(&CRAFTING_CATEGORIES[..])
    }

    /// 默认(schema): Value of `hidden`
    pub fn requires_ingredients_to_unlock_results(&self) -> bool {
        self.requires_ingredients_to_unlock_results
            .unwrap_or(self.hidden)
    }
}

// ── RocketSilo ────────────────────────────────────────────────────

impl RocketSiloComponent {
    /// 默认(schema): Value of `rocket_parts_required`
    pub fn rocket_parts_storage_cap(&self) -> u32 {
        self.rocket_parts_storage_cap
            .unwrap_or(self.rocket_parts_required)
    }
}

impl ModuleComponent {
    /// Decide whether the *whole* module participates. Beneficial effects
    /// need permission. Penalties travel with an admitted module. Absent
    /// category lists are open, explicit empty lists accept no categories.
    pub fn fits(
        &self,
        categories: Option<&[String]>,
        effects: EffectTypeLimitation,
        recipe: Option<&RecipeComponent>,
    ) -> bool {
        use crate::types::EffectType::*;
        let category = |list: &[String]| list.contains(&self.category);
        let e = self.effect;
        categories.is_none_or(category)
            && recipe
                .and_then(RecipeComponent::allowed_module_categories)
                .is_none_or(category)
            && (e.speed <= 0. || effects[Speed] && recipe.is_none_or(|r| r.allow_speed))
            && (e.productivity <= 0.
                || effects[Productivity] && recipe.is_none_or(|r| r.allow_productivity))
            && (e.quality <= 0. || effects[Quality] && recipe.is_none_or(|r| r.allow_quality))
            && (e.consumption >= 0.
                || effects[Consumption] && recipe.is_none_or(|r| r.allow_consumption))
            && (e.pollution >= 0. || effects[Pollution] && recipe.is_none_or(|r| r.allow_pollution))
    }

    pub fn consumption_quality_multiplier(&self) -> f64 {
        self.consumption_quality_multiplier
            .unwrap_or(if self.effect.consumption < 0.0 {
                1.0
            } else {
                0.0
            })
    }

    pub fn pollution_quality_multiplier(&self) -> f64 {
        self.pollution_quality_multiplier
            .unwrap_or(if self.effect.pollution < 0.0 {
                1.0
            } else {
                0.0
            })
    }

    pub fn productivity_quality_multiplier(&self) -> f64 {
        self.productivity_quality_multiplier
            .unwrap_or(if self.effect.productivity > 0.0 {
                1.0
            } else {
                0.0
            })
    }

    pub fn speed_quality_multiplier(&self) -> f64 {
        self.speed_quality_multiplier
            .unwrap_or(if self.effect.speed > 0.0 { 1.0 } else { 0.0 })
    }

    pub fn quality_quality_multiplier(&self) -> f64 {
        self.quality_quality_multiplier
            .unwrap_or(if self.effect.quality > 0.0 { 1.0 } else { 0.0 })
    }
}

// ── literal 默认值（schema literal 默认；初扫只扫 Text 注释，这些被漏掉）──

const ZERO_ENERGY: EnergyAmount = EnergyAmount { amount: 0.0 };
/// 1kJ = 1000 J（一单位流体上升一摄氏度所需的能量）。
const KILOJOUL: EnergyAmount = EnergyAmount { amount: 1000.0 };

impl EntityComponent {
    /// 默认(literal): "0W"——该实体冻结需要的加热能量，0 表示不可冻结。
    pub fn heating_energy(&self) -> EnergyAmount {
        self.heating_energy.unwrap_or(ZERO_ENERGY)
    }
}

impl FluidComponent {
    /// 默认(literal): "0J"——不作为燃料。
    pub fn fuel_value(&self) -> EnergyAmount {
        self.fuel_value.unwrap_or(ZERO_ENERGY)
    }

    /// 默认(literal): "1kJ"——每单位流体每摄氏度。
    pub fn heat_capacity(&self) -> EnergyAmount {
        self.heat_capacity.unwrap_or(KILOJOUL)
    }
}

/// Per-item facts cached separately from quality and route. An item can
/// opt out of quality scaling even when it has a positive spoil time.
#[derive(Debug, Clone, Copy)]
pub struct Spoilage {
    base_ticks: std::num::NonZeroU32,
    scales_with_quality: bool,
}

impl Spoilage {
    pub fn ticks(self, quality_multiplier: f64) -> Option<f64> {
        let base = f64::from(self.base_ticks.get());
        if !self.scales_with_quality {
            return Some(base);
        }
        // The prototype stores a float. The game then widens it, truncates
        // the product to ticks and keeps a minimum of one tick (60 × 1.3 → 77).
        let duration = base * f64::from(quality_multiplier as f32);
        (duration.is_finite() && duration > 0.).then(|| duration.floor().max(1.))
    }
}

impl ItemComponent {
    /// Cursor tools exist as prototypes but cannot occupy an inventory slot.
    pub fn cursor_only(&self) -> bool {
        self.flags.iter().any(|flag| flag == "only-in-cursor")
    }

    pub fn spoilage(&self) -> Option<Spoilage> {
        Some(Spoilage {
            base_ticks: std::num::NonZeroU32::new(self.spoil_ticks?)?,
            scales_with_quality: self.quality_affects_spoil_ticks,
        })
    }

    /// 默认(literal): "0J"——不作为燃料。
    pub fn fuel_value(&self) -> EnergyAmount {
        self.fuel_value.unwrap_or(ZERO_ENERGY)
    }
}

impl LoaderComponent {
    /// 默认(literal): 0——每件物品所需能量。
    pub fn energy_per_item(&self) -> EnergyAmount {
        self.energy_per_item.unwrap_or(ZERO_ENERGY)
    }
}

// ── 发电机：流体 → 电量（迁移自 metatorio-egui GeneratorPrototype::get_output）──

/// 发电机的每秒输出。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GeneratorOutput {
    /// 每秒消耗的流体量。
    pub fluid_used_per_second: f64,
    /// 每秒产生的电量（焦耳）。
    pub power_per_second: f64,
    /// 电口输出相对于普通品质额定功率的比例，决定主动排放。
    pub relative_load: f64,
}

impl GeneratorComponent {
    /// A generator follows the same outlet and override rules as a fluid energy source.
    pub fn effective_spent_fluid<'a>(
        &'a self,
        input: &'a FluidComponent,
    ) -> Option<&'a SpentFluidSpecification> {
        self.output_fluid_box.as_ref()?;
        spent_fluid(self.spent_fluid.as_ref(), input)
    }

    /// 输入指定温度的流体时，流体的消耗量和电量产出（每秒）。
    ///
    /// `fluid_name` 用于与 `fluid_box.filter` 匹配（Component 不含 name，name 在 record 层）。
    pub fn get_output(
        &self,
        fluid_name: &str,
        fluid: &FluidComponent,
        temperature: f64,
    ) -> GeneratorOutput {
        let [lo, hi] = fluid.input_bounds(
            self.minimum_input_temperature,
            self.maximum_input_temperature,
        );
        if self
            .fluid_box
            .filter()
            .is_some_and(|name| name != fluid_name)
            || !(lo..=hi).contains(&temperature)
        {
            return GeneratorOutput::default();
        }

        let usage = self.fluid_usage_per_tick;
        let effectivity = if self.effectivity > 0.0 {
            self.effectivity
        } else {
            1.0
        };
        // All power values here use Factorio's internal joules per tick.
        let (available, natural_rating) = if self.burns_fluid {
            let power = usage * fluid.fuel_value().amount * effectivity;
            (power, power)
        } else {
            let power = |t: f64| {
                (t - fluid.default_temperature).max(0.)
                    * usage
                    * fluid.heat_capacity().amount
                    * effectivity
            };
            (
                power(temperature),
                power(fluid.max_temperature().min(self.maximum_temperature)),
            )
        };
        if available <= 0. {
            // Inert fluid can be discarded even with the electric outlet shut.
            // This is not generation and does not produce a spent fluid.
            return GeneratorOutput {
                fluid_used_per_second: if self.destroy_non_fuel_fluid {
                    usage * 60.
                } else {
                    0.
                },
                ..Default::default()
            };
        }

        let rated = self.max_power_output.map_or(natural_rating, |p| p.amount);
        let full = available.min(rated);
        if full <= 0. {
            return GeneratorOutput::default();
        }
        // scale_fluid_usage only controls excess energy at full load. The
        // electric port throttles actual throughput in *both* modes.
        let delivered = self
            .energy_source
            .output_flow_limit
            .map_or(full, |p| p.amount.clamp(0., full));
        let fraction = if self.scale_fluid_usage {
            delivered / available
        } else {
            delivered / full
        };
        GeneratorOutput {
            fluid_used_per_second: usage * 60. * fraction,
            power_per_second: delivered * 60.,
            relative_load: delivered / rated,
        }
    }
}

// ── 锅炉：加热输出量（不与流类型绑定，调用方手动转换为流）──

/// 锅炉加热输出（`output-to-separate-pipe` 模式）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FluidHeatingOutput {
    /// 输入流体每秒消耗量（转换为流时为负向）。
    pub input_amount_per_second: f64,
    /// 输出流体每秒产出量（转换为流时为正向）。
    pub output_amount_per_second: f64,
    /// 输出流体温度。
    pub output_temperature: f64,
}

impl BoilerComponent {
    /// 缺省在流体箱内加热。展开、自动规划和编辑都使用同一模式。
    pub fn mode(&self) -> crate::types::BoilerMode {
        self.mode.unwrap_or_default()
    }

    /// Factorio 2.1 validates a fixed product at prototype load. Only a
    /// completely open box that heats the selected medium in a second pipe
    /// clamps the target to the chosen fluid at run time.
    pub fn separate_target(&self, output: &FluidComponent) -> Option<f64> {
        let target = self.target_temperature?;
        if self.fluid_box.filter().is_none() && self.output_fluid_box.filter().is_none() {
            return Some(target.min(output.max_temperature()));
        }
        // Some archived, partial dumps omit the product's maximum entirely.
        if target < output.default_temperature
            || output.max_temperature.is_some_and(|hi| target > hi)
        {
            return None;
        }
        Some(target)
    }

    /// `output-to-separate-pipe` 模式：每秒加热的流体量。
    ///
    /// 输入/输出流体名与 `output_fluid_box.filter` 逻辑由调用方决定（数据层只做计算）。
    /// 迁移自 metatorio-egui BoilerPrototype::get_flow 的核心公式。
    /// 实际使用时，需要给流体温度添加对应流体类型的虚拟温度流
    /// heat-fluid-inside 模式则是始终产生同种流体的对应温度流，不需要特殊处理
    pub fn heating_output(
        &self,
        input_fluid: &FluidComponent,
        output_fluid: &FluidComponent,
        input_temperature: f64,
    ) -> Option<FluidHeatingOutput> {
        let [lo, hi] = input_fluid.input_bounds(
            self.minimum_input_temperature,
            self.maximum_input_temperature,
        );
        if !(lo..=hi).contains(&input_temperature) {
            return None;
        }
        let target_temperature = self.separate_target(output_fluid)?;
        let temperature_difference = target_temperature - input_temperature;
        if temperature_difference <= 0.0 {
            return None;
        }
        let source_capacity = input_fluid.heat_capacity().amount;
        let target_capacity = output_fluid.heat_capacity().amount;
        if source_capacity <= 0. || target_capacity <= 0. {
            return None;
        }
        let amount = self.energy_consumption.amount * 60.0 // 功率
            / source_capacity // 输入流体的比热容
            / temperature_difference; // 温度差
        Some(FluidHeatingOutput {
            input_amount_per_second: amount,
            output_amount_per_second: amount * source_capacity / target_capacity,
            output_temperature: target_temperature,
        })
    }
}
