//! 预定义类型：schema 中需要自定义反序列化的类型。
//!
//! codegen 的 `custom_type_map` 检测到这些类型名时，不生成 struct，
//! 直接引用本插件的类型（如 `crate::types::EnergyAmount`）。
//!
//! 这些类型实现**自定义 Deserialize**，因为游戏 dump 的 JSON 形态
//! 与 Rust 类型不对应（如能量是 "5MJ" 字符串而非数值）。
//!
//! 从 metatorio_egui 的 `factorio/common.rs` 与 `format.rs` 迁移而来，
//! 去掉了 egui 依赖（egui::Color32 的转换留在 UI crate）。

use std::collections::BTreeMap;

use serde::de::{Deserializer, Error as _};
use serde_json::Value;

use crate::{FluidBox, SpentFluidSpecification};

/// TileMainPictures 继承的贴图布局字段在 dump 中是平铺的。
/// MaterialTextureParameters 与 TileSpriteLayout 的布局字段同形。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TileMainPictures {
    #[serde(flatten)]
    pub layout: crate::MaterialTextureParameters,
    #[serde(deserialize_with = "crate::lenient::de_int")]
    pub size: u32,
}

// ── 能量 ────────────────────────────────────────────────────────────

/// 能量数量，单位为焦耳（J）；功率则为焦耳每刻（J/tick）。
///
/// dump 中为字符串（如 `"5MJ"`、`"300kW"`），自定义反序列化解析为数值。
#[derive(Debug, Clone, Copy, Default, PartialEq, PartialOrd)]
pub struct EnergyAmount {
    pub amount: f64,
}

/// 解析能量字符串（"5MJ"、"300kW"、"1.2MW"、"45kW" 等）为焦耳。
///
/// 支持后缀：k/M/G/T/P/E/Z/Y/R/Q（10^3 递增）与 μ（10^-6）；
/// 支持功率后缀 W（÷60，焦耳每刻）；支持 J 后缀（能量）。
pub fn parse_energy(n: &str) -> Option<f64> {
    let n = n.trim();
    if n.is_empty() {
        return None;
    }
    let bytes = n.as_bytes();
    // 数字前缀（含符号与小数点），单位字母在后
    let mut num_end = 0;
    while num_end < bytes.len()
        && (bytes[num_end].is_ascii_digit()
            || bytes[num_end] == b'.'
            || bytes[num_end] == b'-'
            || bytes[num_end] == b'+')
    {
        num_end += 1;
    }
    if num_end == 0 {
        return None; // 没有数字
    }
    let numeric: f64 = n[..num_end].parse().ok()?;
    let suffix = &n[num_end..];
    let multiplier = match suffix.chars().next() {
        Some('k') => 1_000.0,
        Some('M') => 1_000_000.0,
        Some('G') => 1_000_000_000.0,
        Some('T') => 1_000_000_000_000.0,
        Some('P') => 1_000_000_000_000_000.0,
        Some('E') => 1_000_000_000_000_000_000.0,
        Some('Z') => 1_000_000_000_000_000_000_000.0,
        Some('Y') => 1_000_000_000_000_000_000_000_000.0,
        Some('R') => 1_000_000_000_000_000_000_000_000_000.0,
        Some('Q') => 1_000_000_000_000_000_000_000_000_000_000.0,
        Some('μ') => 1e-6,
        _ => 1.0,
    };
    // Scale to watts before converting to energy per tick. Doing the
    // division on the prefix turns e.g. 60kW into 1000.0000000000001 J/tick,
    // leaving a phantom fuel demand after a balanced return.
    let amount = numeric * multiplier;
    Some(if suffix.ends_with('W') {
        if amount.is_infinite() && numeric.is_finite() {
            numeric * (multiplier / 60.)
        } else {
            amount / 60.
        }
    } else {
        amount
    })
}

impl<'de> serde::Deserialize<'de> for EnergyAmount {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value: Value = serde::Deserialize::deserialize(deserializer)?;
        match value {
            Value::String(s) => parse_energy(&s)
                .map(|amount| EnergyAmount { amount })
                .ok_or_else(|| D::Error::custom(format!("不是有效的能量字符串: {s}"))),
            Value::Number(num) => num
                .as_f64()
                .map(|amount| EnergyAmount { amount })
                .ok_or_else(|| D::Error::custom("能量数值解析失败")),
            _ => Err(D::Error::custom("能量字段既不是字符串也不是数值")),
        }
    }
}

// ── 颜色 ────────────────────────────────────────────────────────────

/// RGBA 颜色（0-255）。
///
/// dump 中为数组 `[r,g,b]`/`[r,g,b,a]`（0-1 浮点）或对象 `{r,g,b,a}`，
/// 自定义反序列化统一转为 0-255。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Color(pub u8, pub u8, pub u8, pub u8);

impl<'de> serde::Deserialize<'de> for Color {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value: Value = serde::Deserialize::deserialize(deserializer)?;
        let to_u8 = |v: &Value| -> Option<u8> { v.as_f64().map(|f| (f * 255.0).round() as u8) };
        match value {
            Value::Array(vec) => {
                // mod 数据可能给空数组/短数组（Lua 空 table 导出 {} 的另一种形态）——通道补 0
                let mut c = Color(0, 0, 0, 255);
                if !vec.is_empty() {
                    c.0 = to_u8(&vec[0]).unwrap_or(0);
                }
                if vec.len() >= 2 {
                    c.1 = to_u8(&vec[1]).unwrap_or(0);
                }
                if vec.len() >= 3 {
                    c.2 = to_u8(&vec[2]).unwrap_or(0);
                }
                if vec.len() >= 4 {
                    c.3 = to_u8(&vec[3]).unwrap_or(255);
                }
                Ok(c)
            }
            Value::Object(object) => {
                // 空对象（Lua 空 table）→ 全 0（透明黑），不报错；a 缺失默认 255
                let get = |k: &str| -> u8 { object.get(k).and_then(to_u8).unwrap_or(0) };
                let a = object.get("a").and_then(to_u8).unwrap_or(255);
                Ok(Color(get("r"), get("g"), get("b"), a))
            }
            _ => Err(D::Error::custom("Color 不是数组或对象")),
        }
    }
}

// ── 地图位置 ────────────────────────────────────────────────────────

/// 地图位置（瓦片坐标）。
///
/// dump 中为对象 `{x, y}`（或数组 `[x, y]`），自定义反序列化统一转换。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MapPosition(pub f64, pub f64);

impl<'de> serde::Deserialize<'de> for MapPosition {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value: Value = serde::Deserialize::deserialize(deserializer)?;
        match value {
            Value::Object(map) => {
                let x = map
                    .get("x")
                    .and_then(|v| v.as_f64())
                    .ok_or_else(|| D::Error::custom("MapPosition 缺少 x"))?;
                let y = map
                    .get("y")
                    .and_then(|v| v.as_f64())
                    .ok_or_else(|| D::Error::custom("MapPosition 缺少 y"))?;
                Ok(MapPosition(x, y))
            }
            Value::Array(vec) if vec.len() >= 2 => {
                let x = vec[0]
                    .as_f64()
                    .ok_or_else(|| D::Error::custom("MapPosition 数组首元素类型错误"))?;
                let y = vec[1]
                    .as_f64()
                    .ok_or_else(|| D::Error::custom("MapPosition 数组第二元素类型错误"))?;
                Ok(MapPosition(x, y))
            }
            _ => Err(D::Error::custom("MapPosition 不是对象或长度 ≥2 的数组")),
        }
    }
}

// ── 向量与包围盒 ────────────────────────────────────────────────

/// 二维向量（schema 的 `Vector`：union[struct, tuple]，即 `{x,y}` 或 `[x,y]`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct Vector(pub f64, pub f64);

impl<'de> serde::Deserialize<'de> for Vector {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value: Value = serde::Deserialize::deserialize(deserializer)?;
        match value {
            Value::Object(map) => {
                let x = map.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y = map.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                Ok(Vector(x, y))
            }
            Value::Array(vec) if vec.len() >= 2 => {
                let x = vec[0].as_f64().unwrap_or(0.0);
                let y = vec[1].as_f64().unwrap_or(0.0);
                Ok(Vector(x, y))
            }
            _ => Err(D::Error::custom("Vector 不是对象或长度 ≥2 的数组")),
        }
    }
}

/// 三维向量（schema 的 `Vector3D`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct Vector3D(pub f64, pub f64, pub f64);

impl<'de> serde::Deserialize<'de> for Vector3D {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value: Value = serde::Deserialize::deserialize(deserializer)?;
        match value {
            Value::Object(map) => {
                let x = map.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y = map.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let z = map.get("z").and_then(|v| v.as_f64()).unwrap_or(0.0);
                Ok(Vector3D(x, y, z))
            }
            Value::Array(vec) if vec.len() >= 3 => {
                let x = vec[0].as_f64().unwrap_or(0.0);
                let y = vec[1].as_f64().unwrap_or(0.0);
                let z = vec[2].as_f64().unwrap_or(0.0);
                Ok(Vector3D(x, y, z))
            }
            _ => Err(D::Error::custom("Vector3D 不是对象或长度 ≥3 的数组")),
        }
    }
}

/// 包围盒（schema 的 `BoundingBox`：union[struct, tuple, tuple]）。
///
/// 游戏 dump 形态：`[[-0.9, -0.9], [0.9, 0.9]]`（嵌套数组）；
/// 也支持对象形态 `{left_top: {x,y}, right_bottom: {x,y}}` 与平铺 `[x1,y1,x2,y2]`。
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct BoundingBox(pub Vector, pub Vector);

impl<'de> serde::Deserialize<'de> for BoundingBox {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value: Value = serde::Deserialize::deserialize(deserializer)?;
        match value {
            Value::Array(vec) if vec.len() >= 2 && vec[0].is_array() && vec[1].is_array() => {
                // 嵌套形态 [[x1,y1],[x2,y2]]（可能带第 3 个"方向"元素，忽略）
                let min = serde_json::from_value::<Vector>(vec[0].clone())
                    .map_err(|_| D::Error::custom("BoundingBox 第一个顶点非法"))?;
                let max = serde_json::from_value::<Vector>(vec[1].clone())
                    .map_err(|_| D::Error::custom("BoundingBox 第二个顶点非法"))?;
                Ok(BoundingBox(min, max))
            }
            Value::Array(vec) if vec.len() >= 4 => {
                // 平铺形态 [x1, y1, x2, y2]（可能更长，取前 4）
                Ok(BoundingBox(
                    Vector(
                        vec[0].as_f64().unwrap_or(0.0),
                        vec[1].as_f64().unwrap_or(0.0),
                    ),
                    Vector(
                        vec[2].as_f64().unwrap_or(0.0),
                        vec[3].as_f64().unwrap_or(0.0),
                    ),
                ))
            }
            Value::Object(map) => {
                let lt = map
                    .get("left_top")
                    .and_then(|v| serde_json::from_value::<Vector>(v.clone()).ok())
                    .unwrap_or_default();
                let rb = map
                    .get("right_bottom")
                    .and_then(|v| serde_json::from_value::<Vector>(v.clone()).ok())
                    .unwrap_or_default();
                Ok(BoundingBox(lt, rb))
            }
            _ => Err(D::Error::custom("BoundingBox 形态不合法")),
        }
    }
}

/// `EntityPrototype::placeable_by`：能放置该实体的物品（机器人建造/蓝图
/// 复活用）。游戏 dump 形态为匿名 union：单个 `{item, count}` 对象或
/// 对象数组。只有物品名参与可达性（count 忽略）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct PlaceableBy {
    /// 能放置该实体的物品名。
    pub items: Vec<String>,
}

impl<'de> serde::Deserialize<'de> for PlaceableBy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value: Value = serde::Deserialize::deserialize(deserializer)?;
        let mut items = Vec::new();
        match &value {
            Value::Array(list) => {
                for entry in list {
                    if let Some(item) = entry.get("item").and_then(|v| v.as_str()) {
                        items.push(item.to_string());
                    }
                }
            }
            Value::Object(_) => {
                if let Some(item) = value.get("item").and_then(|v| v.as_str()) {
                    items.push(item.to_string());
                }
            }
            _ => {}
        }
        Ok(PlaceableBy { items })
    }
}

// ── 配方产物/原料（Product：tag 枚举，type: "item"|"fluid"）──────
/// 物品产物/原料数据（`Product::Item`）。
/// 字段全宽松（覆盖 IngredientPrototype / ProductPrototype / ItemProductPrototype）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ItemProduct {
    pub name: String,
    #[serde(deserialize_with = "crate::lenient::de_opt_int")]
    pub amount: Option<u16>,
    #[serde(deserialize_with = "crate::lenient::de_opt_int")]
    pub amount_min: Option<u16>,
    #[serde(deserialize_with = "crate::lenient::de_opt_int")]
    pub amount_max: Option<u16>,
    #[serde(deserialize_with = "crate::lenient::de_int")]
    pub ignored_by_stats: u16,
    #[serde(deserialize_with = "crate::lenient::de_opt_int")]
    pub ignored_by_productivity: Option<u16>,
    pub extra_count_fraction: f64,
    pub quality_min: Option<String>,
    pub quality_max: Option<String>,
    #[serde(deserialize_with = "crate::lenient::de_int")]
    pub quality_change: i8,
    #[serde(default = "default_affected_by_quality")]
    pub affected_by_quality: bool,
    #[serde(default, flatten)]
    pub probability_info: ProbabilityInfo,
}

fn default_affected_by_quality() -> bool {
    true
}

/// Both FluidIngredientPrototype and FluidProductPrototype use this shape.
/// Zero means automatic. Optional boxes only apply to a fixed primary box.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct FluidBoxClaim {
    #[serde(
        default,
        deserialize_with = "read_box_index",
        skip_serializing_if = "automatic_box"
    )]
    pub fluidbox_index: u32,
    #[serde(
        default,
        deserialize_with = "read_optional_boxes",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub optional_fluidbox_indexes: Vec<u32>,
}

fn automatic_box(index: &u32) -> bool {
    *index == 0
}

// Lua may print an integer as 2.0. A fractional index cannot be rounded
// safely: truncation could silently select an unrelated pipe.
fn box_index<E: serde::de::Error>(value: f64) -> Result<u32, E> {
    let index = value as u32;
    if f64::from(index) == value {
        Ok(index)
    } else {
        Err(E::custom("fluidbox index must be a uint32"))
    }
}

fn read_box_index<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    box_index(serde::Deserialize::deserialize(d)?)
}

fn read_optional_boxes<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u32>, D::Error> {
    crate::lenient::de_vec_lenient::<f64, _>(d)?
        .into_iter()
        .map(box_index)
        .collect()
}

/// 流体产物/原料数据（`Product::Fluid`）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FluidProduct {
    pub name: String,
    #[serde(default, flatten)]
    pub boxes: FluidBoxClaim,
    pub amount: Option<f64>,
    #[serde(deserialize_with = "crate::lenient::de_scalar")]
    pub amount_min: Option<f64>,
    #[serde(deserialize_with = "crate::lenient::de_scalar")]
    pub amount_max: Option<f64>,
    pub temperature: Option<f64>,
    pub ignored_by_stats: f64,
    pub ignored_by_productivity: Option<f64>,
    #[serde(default, flatten)]
    pub probability_info: ProbabilityInfo,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProbabilityInfo {
    // Factorio 2.0 uses the old spelling for all products, including
    // minable resources and rocket launch returns, not just recipes.
    #[serde(default = "default_independent_probability", alias = "probability")]
    pub independent_probability: f64,
    #[serde(default)]
    pub shared_probability: SharedProbabilityInfo,
}

// 注意：必须与 serde default fn 一致（derive Default 的独立概率 0.0 会让配方概率恒为 0）。
impl Default for ProbabilityInfo {
    fn default() -> Self {
        Self {
            independent_probability: 1.0,
            shared_probability: SharedProbabilityInfo::default(),
        }
    }
}

impl ProbabilityInfo {
    /// Marginal chance for one result. Correlation across the shared
    /// draw does not affect its expected amount in a linear model.
    pub fn chance(&self) -> f64 {
        self.independent_probability * (self.shared_probability.max - self.shared_probability.min)
    }
}

fn default_independent_probability() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SharedProbabilityInfo {
    #[serde(default = "default_probability_min")]
    pub min: f64,
    #[serde(default = "default_probability_max")]
    pub max: f64,
}

// 注意：必须与 serde default fn 一致（derive Default 的 max=0.0 会让概率恒为 0）。
impl Default for SharedProbabilityInfo {
    fn default() -> Self {
        Self { min: 0.0, max: 1.0 }
    }
}

fn default_probability_min() -> f64 {
    0.0
}

fn default_probability_max() -> f64 {
    1.0
}

/// 配方产物/原料（schema 的 `IngredientPrototype`/`ProductPrototype`/`ItemProductPrototype`，
/// 均为 prototypes 类——由 custom_type_map 注册）。
///
/// serde **内部标记枚举**：dump 的 `{"type": "item", "name": ..., "amount": ...}` 平铺匹配。
/// 参考 metatorio_egui `recipe.rs` 的 RecipeIngredient/RecipeResult 设计。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Product {
    Item(ItemProduct),
    Fluid(FluidProduct),
}

impl Product {
    /// A declared port can have zero yield. Keep it for physical slot
    /// assignment and inspection, but never treat it as a supply path.
    pub fn has_output(&self) -> bool {
        match self {
            Self::Item(item) => item.normalized_output().base > 0.,
            Self::Fluid(fluid) => fluid.normalized_output().base > 0.,
        }
    }
}

/// 配方产物归一化输出：实际单次产量与每次结算产能加成时的额外产量。
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Production {
    /// 实际单次产量（含概率期望）。
    pub base: f64,
    /// 每次结算产能加成时的额外产量。
    pub productivity: f64,
}

impl ItemProduct {
    /// 计算当前配方的实际单次产量和每次结算产能加成时的额外产量。
    pub fn normalized_output(&self) -> Production {
        let extra = self.extra_count_fraction;
        let prob = self.probability_info.chance();
        let ignore = match self.ignored_by_productivity {
            Some(value) => f64::from(value),
            None => f64::from(self.ignored_by_stats),
        }
        .floor();
        let (base, eligible, eligible_extra) = match self.amount {
            Some(amount) => {
                let base = f64::from(amount);
                (base, base - ignore, base + 1.0 - ignore)
            }
            None => {
                let min = f64::from(self.amount_min.unwrap_or(0));
                let max = f64::from(self.amount_max.unwrap_or(0)).max(min);
                // 整数等概率抽取。扣除忽略量后，正项为连续整数。
                // 0 项不改变和，但仍须按原区间的全部抽取次数求平均。
                let mean = |extra_item: f64| {
                    let first = (min + extra_item - ignore).max(0.0);
                    let last = (max + extra_item - ignore).max(0.0);
                    (first + last) * (last - first + 1.0) / (max - min + 1.0) / 2.0
                };
                ((max + min) / 2.0, mean(0.0), mean(1.0))
            }
        };
        // 普通产出、普通产出加一件、仅额外一件。
        let productivity = f64::max(eligible * prob * (1.0 - extra), 0.0)
            + f64::max(eligible_extra * prob * extra, 0.0)
            + f64::max((1.0 - ignore) * (1.0 - prob) * extra, 0.0);
        Production {
            base: base * prob + extra,
            productivity,
        }
    }
}

impl FluidProduct {
    /// Mean result of an ordinary craft and of a productivity craft.
    /// For a uniform amount X, only the portion above the ignored
    /// quantity contributes: E[max(X - ignore, 0)].
    pub fn normalized_output(&self) -> Production {
        let prob = self.probability_info.chance();
        let ignore = self
            .ignored_by_productivity
            .unwrap_or(self.ignored_by_stats);
        let low = self.amount.or(self.amount_min).unwrap_or_default();
        let high = self.amount.or(self.amount_max).unwrap_or(low).max(low);
        let mean = low + (high - low) * 0.5;
        let extra = if ignore >= high {
            0.
        } else if ignore <= low {
            // Includes a deterministic quantity and a zero-width range.
            (low - ignore) + (high - low) * 0.5
        } else {
            // Chance of landing above the cutoff times the conditional mean.
            let eligible = high - ignore;
            (eligible / (high - low)) * (eligible * 0.5)
        };
        Production {
            base: mean * prob,
            productivity: extra * prob,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ItemIngredient {
    pub name: String,
    #[serde(deserialize_with = "crate::lenient::de_int")]
    pub amount: u16,
    pub quality_min: Option<String>,
    pub quality_max: Option<String>,
    #[serde(deserialize_with = "crate::lenient::de_int", default)]
    pub quality_change: i8,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FluidIngredient {
    pub name: String,
    #[serde(default, flatten)]
    pub boxes: FluidBoxClaim,
    pub amount: f64,
    pub temperature: Option<f64>,
    pub minimum_temperature: Option<f64>,
    pub maximum_temperature: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Ingredient {
    Item(ItemIngredient),
    Fluid(FluidIngredient),
}

// ── 能量源（EnergySource：tag 枚举，type 字段判别）───────────────

/// 电力能量源数据（`type = "electric"`）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ElectricEnergySource {
    pub buffer_capacity: Option<EnergyAmount>,
    pub input_flow_limit: Option<EnergyAmount>,
    pub output_flow_limit: Option<EnergyAmount>,
    pub drain: Option<EnergyAmount>,
    pub emissions_per_minute: BTreeMap<String, f64>,
}

/// 燃烧能量源数据（`type = "burner"`）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BurnerEnergySource {
    #[serde(
        deserialize_with = "crate::lenient::de_vec_lenient",
        default = "default_fuel_categories"
    )]
    pub fuel_categories: Vec<String>,
    #[serde(default = "default_burner_usage")]
    pub burner_usage: String,
    #[serde(default = "default_effectivity")]
    pub effectivity: f64,
    pub fuel_inventory_size: Option<u32>,
    pub burnt_inventory_size: Option<u32>,
    pub emissions_per_minute: BTreeMap<String, f64>,
}

fn default_fuel_categories() -> Vec<String> {
    vec!["chemical".to_string()]
}

fn default_burner_usage() -> String {
    "fuel".to_string()
}

fn default_effectivity() -> f64 {
    1.0
}

/// 热量能量源数据（`type = "heat"`，核反应堆等）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct HeatEnergySource {
    pub max_temperature: f64,
    /// Minimum usable temperature in °C. Absent in older dumps and most
    /// ungraded heat consumers (Factorio default is 15 °C).
    #[serde(default = "default_heat_working_temperature")]
    pub min_working_temperature: f64,
    pub specific_heat: EnergyAmount,
    pub emissions_per_minute: BTreeMap<String, f64>,
}

fn default_heat_working_temperature() -> f64 {
    15.0
}

/// 流体能量源数据（`type = "fluid"`，2.0 新能量源）。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FluidEnergySource {
    pub emissions_per_minute: BTreeMap<String, f64>,
    pub fluid_box: FluidBox,
    pub output_fluid_box: Option<FluidBox>,
    #[serde(default = "default_effectivity")]
    pub effectivity: f64,
    pub scale_fluid_usage: Option<bool>,
    pub fluid_usage_per_tick: f64,
    pub maximum_temperature: Option<f64>,
    pub minimum_input_temperature: Option<f64>,
    pub maximum_input_temperature: Option<f64>,
    pub burns_fluid: Option<bool>,
    pub spent_fluid: SpentFluidSpecification,
}

/// 能量源（schema 的 `EnergySource`：union[type × 5]）。
///
/// 机器/发电机/反应堆的能量输入方式，metatorio 计算（`energy_source_as_flow`）的核心。
/// serde **内部标记枚举**：`{"type": "electric", ...}` 直接平铺到变体数据，
/// 参考 metatorio_egui `common.rs` 的 EnergySource 设计。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum EnergySource {
    #[default]
    Void,
    Electric(ElectricEnergySource),
    Burner(BurnerEnergySource),
    Heat(HeatEnergySource),
    Fluid(FluidEnergySource),
}

// ── 科技等级上限（max_level：uint | "infinite"）──────────────────

/// 科技等级上限（schema：`union[uint32, literal "infinite"]`）。
/// 非 tag 形态（数字与字符串混用），保留自定义反序列化。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum TechnologyMaxLevel {
    U32(u32),
    Infinite,
}

impl<'de> serde::Deserialize<'de> for TechnologyMaxLevel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value: Value = serde::Deserialize::deserialize(deserializer)?;
        match value {
            Value::Number(n) => n
                .as_u64()
                .map(|v| TechnologyMaxLevel::U32(v as u32))
                .ok_or_else(|| D::Error::custom("max_level 数字解析失败")),
            Value::String(s) if s == "infinite" => Ok(TechnologyMaxLevel::Infinite),
            _ => Err(D::Error::custom("max_level 应为数字或 \"infinite\"")),
        }
    }
}

// ── 锅炉模式（BoilerMode）────────────────────────────────────────

/// 锅炉工作模式。
///
/// schema 中是**内联 union**（`"heat-fluid-inside" | "output-to-separate-pipe"`），
/// 无法命名 → 由字段级覆盖规则（FieldRule）指定为本类型。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoilerMode {
    /// 流体在流体箱内直接加热（默认）。
    #[default]
    HeatFluidInside,
    /// 加热后转移到独立输出管道（可设置过滤器转换流体）。
    OutputToSeparatePipe,
}

// ── 效果类型（EffectTypeLimitation）──────────────────────────────

/// 插件/插件塔效果类型（schema 的 union 成员是固定的 5 个字面值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffectType {
    Speed,
    Productivity,
    Consumption,
    Pollution,
    Quality,
}

/// 允许的效果类型集合（插件/插件塔机器）。
///
/// schema 形态（手写建模示范——自动化无法推断语义）：
/// `union[ union[literal × 5] | array[union[literal × 5]] ]`，
/// 即"单一效果类型"或"效果类型列表"。dump 中还可能出现空表（`{}`/`[]`）。
/// speed, productivity, consumption, pollution, quality 对应 allowed[0..4]。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EffectTypeLimitation {
    pub(crate) allowed: [bool; 5],
}

impl std::ops::Deref for EffectTypeLimitation {
    type Target = [bool; 5];
    fn deref(&self) -> &Self::Target {
        &self.allowed
    }
}

impl std::ops::Index<EffectType> for EffectTypeLimitation {
    type Output = bool;
    fn index(&self, index: EffectType) -> &Self::Output {
        match index {
            EffectType::Speed => &self.allowed[0],
            EffectType::Productivity => &self.allowed[1],
            EffectType::Consumption => &self.allowed[2],
            EffectType::Pollution => &self.allowed[3],
            EffectType::Quality => &self.allowed[4],
        }
    }
}

impl std::ops::IndexMut<EffectType> for EffectTypeLimitation {
    fn index_mut(&mut self, index: EffectType) -> &mut Self::Output {
        match index {
            EffectType::Speed => &mut self.allowed[0],
            EffectType::Productivity => &mut self.allowed[1],
            EffectType::Consumption => &mut self.allowed[2],
            EffectType::Pollution => &mut self.allowed[3],
            EffectType::Quality => &mut self.allowed[4],
        }
    }
}

impl<'de> serde::Deserialize<'de> for EffectTypeLimitation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value: Value = serde::Deserialize::deserialize(deserializer)?;
        let mut allowed_effects = Vec::new();
        match value {
            Value::String(s) => {
                let t = serde_json::from_value::<EffectType>(Value::String(s))
                    .map_err(|_| D::Error::custom("未知效果类型"))?;
                allowed_effects.push(t);
            }
            Value::Array(items) => {
                for item in items {
                    if let Value::String(s) = item {
                        // 未知效果类型：容错跳过（mod 数据不规范）
                        if let Ok(t) = serde_json::from_value::<EffectType>(Value::String(s)) {
                            allowed_effects.push(t);
                        }
                    }
                }
            }
            // 空表/空对象 → 空集
            Value::Object(_) | Value::Null => {}
            _ => return Err(D::Error::custom("EffectTypeLimitation 形态不合法")),
        }
        let allowed = [
            allowed_effects.contains(&EffectType::Speed),
            allowed_effects.contains(&EffectType::Productivity),
            allowed_effects.contains(&EffectType::Consumption),
            allowed_effects.contains(&EffectType::Pollution),
            allowed_effects.contains(&EffectType::Quality),
        ];
        Ok(EffectTypeLimitation { allowed })
    }
}

impl serde::Serialize for EffectTypeLimitation {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = s.serialize_seq(Some(self.allowed.len()))?;
        for effect_type in [
            EffectType::Speed,
            EffectType::Productivity,
            EffectType::Consumption,
            EffectType::Pollution,
            EffectType::Quality,
        ] {
            if self[effect_type] {
                seq.serialize_element(&effect_type)?;
            }
        }
        seq.end()
    }
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EffectValueRangeOpt {
    pub high: Option<f64>,
    pub low: Option<f64>,
}

// ── Serialize（生成的组件 derive Serialize，这里按 JSON 兼容格式输出）──

impl serde::Serialize for EnergyAmount {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        // 输出数值焦耳（原始字符串已丢失，保留数值语义）
        s.serialize_f64(self.amount)
    }
}

impl serde::Serialize for Color {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple;
        let mut t = s.serialize_tuple(4)?;
        t.serialize_element(&(self.0 as f64 / 255.0))?;
        t.serialize_element(&(self.1 as f64 / 255.0))?;
        t.serialize_element(&(self.2 as f64 / 255.0))?;
        t.serialize_element(&(self.3 as f64 / 255.0))?;
        t.end()
    }
}

impl serde::Serialize for MapPosition {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("MapPosition", 2)?;
        st.serialize_field("x", &self.0)?;
        st.serialize_field("y", &self.1)?;
        st.end()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InventoryType {
    Normal,
    #[default]
    WithBar,
    WithFiltersAndBar,
    WithCustomStackSize,
    WithWeightLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BeaconCounter {
    #[default]
    Total,
    SameType,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct MineEntityTechnologyTrigger {
    #[serde(deserialize_with = "crate::lenient::de_vec_lenient", default)]
    entities: Vec<String>,
}

impl MineEntityTechnologyTrigger {
    /// Mining any one of these entities satisfies the trigger.
    pub fn entities(&self) -> &[String] {
        &self.entities
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct CraftItemTechnologyTrigger {
    item: IDFilter,
}

impl CraftItemTechnologyTrigger {
    /// Prototype identity shared by the short and quality-filtered forms.
    pub fn item_name(&self) -> &str {
        &self.item.name
    }
}

#[derive(Debug, Clone, serde::Serialize, Default)]
pub struct IDFilter {
    name: String,
    quality: Option<String>,
    comparator: Option<Comparator>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Comparator {
    #[serde(rename = "=")]
    Equal,
    #[serde(rename = "!=", alias = "≠")]
    NotEqual,
    #[serde(rename = ">")]
    GreaterThan,
    #[serde(rename = "<")]
    LessThan,
    #[serde(rename = ">=", alias = "≥")]
    GreaterThanOrEqual,
    #[serde(rename = "<=", alias = "≤")]
    LessThanOrEqual,
}

impl<'de> serde::Deserialize<'de> for IDFilter {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Value::deserialize(deserializer)? {
            Value::String(s) => Ok(IDFilter {
                name: s,
                quality: None,
                comparator: None,
            }),
            Value::Object(map) => {
                let name = map
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| D::Error::custom("ItemIDFilter 缺少 name"))?
                    .to_string();
                let quality = map
                    .get("quality")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let comparator = map
                    .get("comparator")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|_| D::Error::custom("Comparator 反序列化失败"))?;
                Ok(IDFilter {
                    name,
                    quality,
                    comparator,
                })
            }
            _ => Err(D::Error::custom("ItemIDFilter 不是字符串或对象")),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct CraftFluidTechnologyTrigger {
    fluid: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct SendItemToOrbitTechnologyTrigger {
    item: IDFilter,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct CaptureSpawnerTechnologyTrigger {
    entity: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct BuildEntityTechnologyTrigger {
    entity: IDFilter,
}

impl BuildEntityTechnologyTrigger {
    pub fn entity_name(&self) -> &str {
        &self.entity.name
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct CreateSpacePlatformTechnologyTrigger {}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum TechnologyTrigger {
    MineEntity(MineEntityTechnologyTrigger),
    CraftItem(CraftItemTechnologyTrigger),
    CraftFluid(CraftFluidTechnologyTrigger),
    SendItemToOrbit(SendItemToOrbitTechnologyTrigger),
    CaptureSpawner(CaptureSpawnerTechnologyTrigger),
    BuildEntity(BuildEntityTechnologyTrigger),
    CreateSpacePlatform(CreateSpacePlatformTechnologyTrigger),
    #[serde(other)]
    Other,
}

/// 触发效果（TriggerEffect union）——只保留影响**生产/可达性**的变体。
///
/// Factorio 2.1 的 TriggerEffect 有约 25 个变体，绝大多数是纯视觉/音效
/// （爆炸、火、烟、粒子、声音、推送、脚本……），不承载生产或可达性信息，
/// 统一吸收到 [`TriggerEffect::Other`]。只关心会**生成资源/实体**的两类：
/// - `create-asteroid-chunk`：生成小一号星岩（大星岩死亡/被击杀后产生，
///   星岩收集器采集 → promethium 等科技瓶的来源链）；
/// - `create-entity`：生成实体（如 metallic-asteroid-explosion 等）。
///
/// serde 按 `type` 判别（kebab-case），未知/不关心的变体落入 `Other`；
/// 各变体只保留关键字段（生成的实体名），其余字段被忽略。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum TriggerEffect {
    /// 生成小一号星岩：`asteroid_name` 指向生成的星岩实体。
    CreateAsteroidChunk { asteroid_name: Option<String> },
    /// 生成实体：`entity_name` 指向生成的实体。
    CreateEntity { entity_name: Option<String> },
    /// 其他不影响生产/可达性的变体（爆炸/火/烟/粒子/声音/伤害等）。
    #[serde(other)]
    Other,
}

/// 宽松的 TriggerEffect 列表。
///
/// Factorio 的 `dying_trigger_effect` / `damaged_trigger_effect` / `trigger_effect`
/// 等在 dump 中**单/数组混用**（schema 却统一标为单个 TriggerEffect），统一
/// 反序列化为 `Vec<TriggerEffect>`：
/// - 单个对象（`{type,...}`）→ `[该对象]`；
/// - 数组 → 逐元素（忽略无法解析的元素）；
/// - 空（`null` / 缺失 / 空数组）→ 空列表。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
#[serde(default)]
pub struct TriggerEffects(pub Vec<TriggerEffect>);

/// 星岩生成定义。地点给直接概率，连接给沿途各点的概率。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AsteroidSpawnDefinition {
    /// EntityID 和 AsteroidChunkID 是不同的命名空间。游戏默认选 entity。
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// 生成的星岩/小行星实体名（如 `metallic-asteroid-chunk`、
    /// `huge-promethium-asteroid`）。
    pub asteroid: Option<String>,
    /// 静止轨道的生成概率；连接上的生成表可能只声明 spawn_points。
    pub probability: Option<f64>,
    #[serde(
        deserialize_with = "crate::lenient::de_vec_lenient",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub spawn_points: Vec<AsteroidSpawnPoint>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AsteroidSpawnPoint {
    pub probability: f64,
}

impl AsteroidSpawnDefinition {
    /// 静止轨道可以关闭某个生成项。航线上仅一端的概率为零仍可能遇到它。
    pub fn source(&self) -> Option<(crate::store::PrototypeGroup, &str)> {
        use crate::store::PrototypeGroup;
        if self.probability.is_some_and(|p| p <= 0.)
            || (!self.spawn_points.is_empty()
                && !self.spawn_points.iter().any(|p| p.probability > 0.))
        {
            return None;
        }
        let group = match self.kind.as_deref() {
            None | Some("entity") => PrototypeGroup::Entity,
            Some("asteroid-chunk") => PrototypeGroup::AsteroidChunk,
            _ => return None,
        };
        Some((group, self.asteroid.as_deref()?))
    }
}

impl<'de> serde::Deserialize<'de> for TriggerEffects {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value: serde_json::Value = serde::Deserialize::deserialize(deserializer)?;
        let effects = match value {
            serde_json::Value::Null => Vec::new(),
            serde_json::Value::Array(items) => items
                .into_iter()
                .filter_map(|item| serde_json::from_value::<TriggerEffect>(item).ok())
                .collect(),
            other => serde_json::from_value::<TriggerEffect>(other)
                .map(|effect| vec![effect])
                .unwrap_or_default(),
        };
        Ok(TriggerEffects(effects))
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Modifier {
    MiningWithFluid(BoolModifer),
    #[serde(rename = "unlock-space-platforms")]
    SpacePlatforms(BoolModifer),
    ChangeRecipeProductivity(ChangeRecipeProductivityModifier),
    BeaconDistribution(SimpleModifier),
    BeltStackSizeBonus(SimpleModifier),
    BulkInserterCapacityBonus(SimpleModifier),
    InserterStackSizeBonus(SimpleModifier),
    LaboratoryProductivity(SimpleModifier),
    LaboratorySpeed(SimpleModifier),
    MaxCargoBayUnloadingDistance(SimpleModifier),
    MiningDrillProductivityBonus(SimpleModifier),
    UnlockQuality(UnlockQualityModifier),
    UnlockRecipe(UnlockRecipeModifier),
    UnlockSpaceLocation(UnlockSpaceLocationModifier),
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SimpleModifier {
    pub modifier: f64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BoolModifer {
    /// 继承 `BoolModifier` schema 所需字段（包含解锁效果）。
    pub modifier: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChangeRecipeProductivityModifier {
    pub change: f64,
    pub recipe: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UnlockQualityModifier {
    pub quality: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UnlockRecipeModifier {
    pub recipe: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UnlockSpaceLocationModifier {
    pub space_location: String,
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Effect {
    /// 运行时能耗修正，默认下限为 -80%。
    pub consumption: f64,
    /// 运行时污染系数修正，默认下限为 -80%。
    pub pollution: f64,
    /// 按已完成的工作量增加产出。应用机器限制和研究加成后，最终产能修正不低于 0。
    pub productivity: f64,
    /// 品质变化概率修正。默认下限为 0，机器允许负数时可降级。
    pub quality: f64,
    /// 制作速度、研究速度等速率修正，默认下限为 -80%。
    pub speed: f64,
}

impl std::ops::Mul<f64> for Effect {
    type Output = Effect;

    fn mul(self, rhs: f64) -> Effect {
        Effect {
            consumption: self.consumption * rhs,
            pollution: self.pollution * rhs,
            productivity: self.productivity * rhs,
            quality: self.quality * rhs,
            speed: self.speed * rhs,
        }
    }
}

impl std::ops::Add for Effect {
    type Output = Effect;

    fn add(self, rhs: Effect) -> Effect {
        Effect {
            consumption: self.consumption + rhs.consumption,
            pollution: self.pollution + rhs.pollution,
            productivity: self.productivity + rhs.productivity,
            quality: self.quality + rhs.quality,
            speed: self.speed + rhs.speed,
        }
    }
}

impl Effect {
    /// 未指定机器效果范围时的传统下限：
    /// speed/consumption/pollution ≥ -0.8，productivity/quality ≥ 0。
    pub fn clamped(mut self) -> Effect {
        self.speed = self.speed.max(-0.8);
        self.consumption = self.consumption.max(-0.8);
        self.pollution = self.pollution.max(-0.8);
        self.productivity = self.productivity.max(0.0);
        self.quality = self.quality.max(0.0);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_parsing() {
        for power in ["60000W", "60kW", "0.06MW"] {
            assert_eq!(parse_energy(power), Some(1000.), "{power}");
        }
        assert_eq!(parse_energy("5MJ").unwrap(), 5_000_000.0);
        assert_eq!(parse_energy("300kW").unwrap(), 300_000.0 / 60.0);
        assert_eq!(parse_energy("45kW").unwrap(), 45_000.0 / 60.0);
        assert_eq!(parse_energy("1.2MW").unwrap(), 1_200_000.0 / 60.0);
        assert_eq!(parse_energy("100J").unwrap(), 100.0);
        assert_eq!(parse_energy("0.5k").unwrap(), 500.0);
        assert_eq!(parse_energy("abc").unwrap_or(-1.0), -1.0);
    }

    #[test]
    fn energy_deserialize() {
        let e: EnergyAmount = serde_json::from_str(r#""5MJ""#).unwrap();
        assert_eq!(e.amount, 5_000_000.0);
        // 数值兜底（非标准 dump 也可能给数字）
        let e: EnergyAmount = serde_json::from_str("123.0").unwrap();
        assert_eq!(e.amount, 123.0);
    }

    #[test]
    fn color_array_and_object() {
        let c: Color = serde_json::from_str(r#"[1.0, 0.5, 0.0]"#).unwrap();
        assert_eq!(c, Color(255, 128, 0, 255));
        let c: Color = serde_json::from_str(r#"{"r": 1.0, "g": 0.0, "b": 0.0, "a": 0.5}"#).unwrap();
        assert_eq!(c, Color(255, 0, 0, 128));
    }

    #[test]
    fn boiler_mode_parses() {
        assert_eq!(
            serde_json::from_str::<BoilerMode>(r#""heat-fluid-inside""#).unwrap(),
            BoilerMode::HeatFluidInside
        );
        assert_eq!(
            serde_json::from_str::<BoilerMode>(r#""output-to-separate-pipe""#).unwrap(),
            BoilerMode::OutputToSeparatePipe
        );
        assert!(serde_json::from_str::<BoilerMode>(r#""unknown""#).is_err());
        // 空表（Lua 空 table）不是合法模式 → 报错（由冒烟测试暴露 mod 污染）
        assert!(serde_json::from_str::<BoilerMode>(r#"{}"#).is_err());
    }

    #[test]
    fn effect_type_limitation_parses() {
        // 数组形态（dump 最常见）
        let e: EffectTypeLimitation =
            serde_json::from_str(r#"["speed", "consumption", "pollution"]"#).unwrap();
        assert_eq!(e.allowed, [true, false, true, true, false]);
        // 单值形态（union 的第一分支）
        let e: EffectTypeLimitation = serde_json::from_str(r#""quality""#).unwrap();
        assert_eq!(e.allowed, [false, false, false, false, true]);
        // 空表 → 空集
        let e: EffectTypeLimitation = serde_json::from_str(r#"{}"#).unwrap();
        assert!(e.allowed == [false; 5]);
        let e: EffectTypeLimitation = serde_json::from_str(r#"[]"#).unwrap();
        assert!(e.allowed == [false; 5]);
        // 未知类型报错（引擎固定 5 种，mod 自定义应暴露）
        assert!(serde_json::from_str::<EffectTypeLimitation>(r#""unknown""#).is_err());
    }

    #[test]
    fn map_position_object_and_array() {
        let m: MapPosition = serde_json::from_str(r#"{"x": 1.5, "y": -2.0}"#).unwrap();
        assert_eq!(m, MapPosition(1.5, -2.0));
        let m: MapPosition = serde_json::from_str(r#"[3.0, 4.0]"#).unwrap();
        assert_eq!(m, MapPosition(3.0, 4.0));
    }

    #[test]
    fn vector_and_bounding_box_parse() {
        // Vector：对象/数组双形态
        let v: Vector = serde_json::from_str(r#"{"x": 1.5, "y": -2.0}"#).unwrap();
        assert_eq!(v, Vector(1.5, -2.0));
        let v: Vector = serde_json::from_str(r#"[3.0, 4.0]"#).unwrap();
        assert_eq!(v, Vector(3.0, 4.0));
        // BoundingBox：嵌套数组（dump 形态）/平铺/对象
        let b: BoundingBox = serde_json::from_str(r#"[[-0.9, -0.9], [0.9, 0.9]]"#).unwrap();
        assert_eq!(b, BoundingBox(Vector(-0.9, -0.9), Vector(0.9, 0.9)));
        let b: BoundingBox = serde_json::from_str(r#"[0.0, 0.0, 2.0, 2.0]"#).unwrap();
        assert_eq!(b, BoundingBox(Vector(0.0, 0.0), Vector(2.0, 2.0)));
        let b: BoundingBox = serde_json::from_str(
            r#"{"left_top": {"x": 0.0, "y": 0.0}, "right_bottom": {"x": 1.0, "y": 1.0}}"#,
        )
        .unwrap();
        assert_eq!(b, BoundingBox(Vector(0.0, 0.0), Vector(1.0, 1.0)));
    }

    #[test]
    fn product_tag_enum_parses() {
        // 物品产物（tag = "item"，平铺）
        let p: Product =
            serde_json::from_str(r#"{"type": "item", "name": "iron-plate", "amount": 1}"#).unwrap();
        match &p {
            Product::Item(data) => {
                assert_eq!(data.name, "iron-plate");
                assert_eq!(data.amount, Some(1));
            }
            Product::Fluid(_) => panic!("应为物品产物"),
        }
        // 流体原料（带温度字段）
        let p: Product = serde_json::from_str(
            r#"{"type": "fluid", "name": "water", "amount": 10, "temperature": 15}"#,
        )
        .unwrap();
        match &p {
            Product::Fluid(data) => {
                assert_eq!(data.name, "water");
                assert_eq!(data.temperature, Some(15.0));
            }
            Product::Item(_) => panic!("应为流体原料"),
        }
        // 缺字段容错（#[serde(default)]）
        let p: Product = serde_json::from_str(r#"{"type": "item", "name": "x"}"#).unwrap();
        assert!(matches!(p, Product::Item(_)));
        // 未知 type 报错
        assert!(serde_json::from_str::<Product>(r#"{"type": "unknown", "name": "x"}"#).is_err());
    }

    #[test]
    fn energy_source_tag_enum_parses() {
        // electric：平铺
        let e: EnergySource = serde_json::from_str(
            r#"{"type": "electric", "buffer_capacity": "5MJ", "usage_priority": "tertiary"}"#,
        )
        .unwrap();
        match &e {
            EnergySource::Electric(data) => {
                assert_eq!(data.buffer_capacity.unwrap().amount, 5_000_000.0);
            }
            _ => panic!("应为 electric"),
        }
        // burner
        let e: EnergySource = serde_json::from_str(
            r#"{"type": "burner", "fuel_categories": ["chemical"], "effectivity": 1.0}"#,
        )
        .unwrap();
        assert!(matches!(e, EnergySource::Burner(_)));
        // void（unit 变体）
        let e: EnergySource = serde_json::from_str(r#"{"type": "void"}"#).unwrap();
        assert!(matches!(e, EnergySource::Void));
        // 缺 type 字段 → 报错
        assert!(serde_json::from_str::<EnergySource>(r#"{"buffer_capacity": "5MJ"}"#).is_err());
        // 未知 type 报错
        assert!(serde_json::from_str::<EnergySource>(r#"{"type": "nuclear"}"#).is_err());
    }

    #[test]
    fn technology_max_level_parses() {
        assert_eq!(
            serde_json::from_str::<TechnologyMaxLevel>("5").unwrap(),
            TechnologyMaxLevel::U32(5)
        );
        assert_eq!(
            serde_json::from_str::<TechnologyMaxLevel>(r#""infinite""#).unwrap(),
            TechnologyMaxLevel::Infinite
        );
        assert!(serde_json::from_str::<TechnologyMaxLevel>(r#""5""#).is_err());
    }
}
