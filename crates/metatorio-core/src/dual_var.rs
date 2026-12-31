//! 流标识（DualVar）：工厂中一切可流动/守恒的东西的身份枚举。
//!
//! 命名来源：线性规划中配方是原始变量（PrimVar），物品守恒约束对应
//! 对偶变量（DualVar）——每个变体是一条守恒约束（流）的身份。
//!
//! 流体热量模型：
//! - `Fluid { name, temperature }`：带温度状态的流体本体
//! - `FluidHeat { filter }`：**纯筛选**的虚拟流体热量流（不含温度）。
//!   它只在机制明确需要抽象热量时显式加入；普通流体温度通过区间子类型
//!   和区间转换流表达。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Temperature;
use crate::id::IdWithQuality;

mod fuel;
pub use fuel::FuelCategories;
mod resource;
pub use resource::{ResourceId, ResourceName, ResourceNamespace};

/// An exact heat network grade in °C. The prototype API uses doubles. Rounding
/// a producer up, even by a fraction of a degree, can create an invalid edge.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct HeatTemperature(pub f64);

impl PartialEq for HeatTemperature {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}
impl Eq for HeatTemperature {}
impl std::hash::Hash for HeatTemperature {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

/// Transient balance owned by a physics rule. A local serial number alone
/// is insufficient when independently registered rules lower the same site.
/// The role is a Rust marker type and never crosses a file or IPC boundary.
#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq)]
pub struct PrivatePort {
    role: std::any::TypeId,
    key: u64,
}

/// 流标识。
///
/// `Flow<DualVar>` 中每个键代表一种流，值为流量。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Default, Clone, Hash, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[repr(u8)]
#[non_exhaustive]
pub enum DualVar {
    #[default]
    Unknown,
    Item(IdWithQuality),
    /// 流体本体；单点温度与允许温区共用同一有限数值域。
    Fluid {
        name: String,
        temperature: [Temperature; 2],
    },
    Entity(IdWithQuality),
    /// 无最低温度要求的热量（含环境供暖）。外部输入中的 Heat 表示不限温级的外供。
    Heat,
    Electricity,
    /// 虚拟流体热量流（**数值单位 = 焦耳 J**）：纯筛选，不含温度。
    ///
    /// 由需要抽象热量的机制显式加入，数值单位为焦耳；
    FluidHeat {
        filter: String,
    },
    /// 虚拟流体燃料流（**数值单位 = 焦耳 J**）：纯筛选，不含温度。
    ///
    /// 由流体燃料机制（燃烧热值流体）显式加入；`filter` 为流体名，
    /// 空串表示"任意"。带 filter 的流可经零成本转换流归并为空串流。
    FluidFuel {
        filter: String,
    },
    /// 物品燃料需求流（**数值单位 = 焦耳 J**）：BurnerEnergySource / 用户流。
    ///
    /// `category`：机器接受的燃料类别集合；`has_burnt_result`：机器是否带
    /// 燃尽产物物品栏。燃料物品侧的供给见 `ItemFuelSupply`，二者由
    /// `add_conversion_flows` 按"类别集合有重叠"生成零成本转换。
    ItemFuel {
        category: FuelCategories,
        #[serde(default)]
        has_burnt_result: bool,
    },
    /// 物品燃料供给流（**数值单位 = 焦耳 J**）：燃料物品侧的燃料类别集合。
    ///
    /// 与需求侧 `ItemFuel` 分列，使"燃料与 BurnerEnergySource 的
    /// fuel_categories 只要有重叠即兼容"能建模为 `ItemFuelSupply →
    /// ItemFuel` 的单向零成本转换：供给侧不会成为中转，避免无关类别集合
    /// 经中间键互相桥接（重叠关系不可传递）。
    ItemFuelSupply {
        category: FuelCategories,
        #[serde(default)]
        has_burnt_result: bool,
    },
    /// 按堆叠数限制的火箭运力，1 单位 = 1 个槽位
    RocketSlotCapacity,
    /// 按重量限制的火箭运力，1 单位 = 1 重量单位
    RocketWeightCapacity,
    Pollution {
        name: String,
    },
    Custom {
        name: String,
    },
    /// An installed process port, in contract units per second. No implied
    /// inventory, transport, temperature conversion or power scaling.
    Resource(ResourceId),
    /// 按科研包原型名区分的科研价值，不带品质。
    VirtualScience(String),
    /// 热网的温级（°C）。产出取热缓冲器上限，消耗取维持当前负荷所需的温度。
    HeatAt {
        temperature: HeatTemperature,
    },
    /// 仅用于求解的外供热量入口。与普通供暖分开，避免反向升温。
    HeatSupply,
    /// An equation local to one compiled model. No project, extension or
    /// IPC payload can name it, including via a custom flow of the same name.
    #[doc(hidden)]
    #[serde(skip)]
    #[schemars(skip)]
    #[cfg_attr(feature = "specta", specta(skip))]
    Internal(PrivatePort),
}

impl DualVar {
    /// Distinct roles may allocate the same key without coordinating IDs.
    pub fn private<Role: 'static>(key: u64) -> Self {
        Self::Internal(PrivatePort {
            role: std::any::TypeId::of::<Role>(),
            key,
        })
    }

    pub fn private_key<Role: 'static>(&self) -> Option<u64> {
        if let Self::Internal(port) = self
            && port.role == std::any::TypeId::of::<Role>()
        {
            Some(port.key)
        } else {
            None
        }
    }

    pub fn internal(&self) -> bool {
        matches!(self, Self::Internal(_))
    }

    /// Compatibility is directed and non-transitive. Keep physical fuel and
    /// ordinary category conversions on exactly the same acceptance rule.
    pub fn supplies_burner(&self, demand: &Self) -> bool {
        match (self, demand) {
            (
                Self::ItemFuelSupply {
                    category: fuels,
                    has_burnt_result: spent,
                },
                Self::ItemFuel {
                    category: accepts,
                    has_burnt_result: slot,
                },
            ) => FuelCategories::check_burner(fuels, *spent, accepts, *slot).is_ok(),
            _ => false,
        }
    }

    /// The item conversion emits its spent item up front. A free surplus on
    /// either side of the compatibility link would manufacture it without
    /// any compatible burner consuming the corresponding energy.
    pub fn requires_energy_use(&self) -> bool {
        matches!(
            self,
            Self::ItemFuelSupply {
                has_burnt_result: true,
                ..
            } | Self::ItemFuel {
                has_burnt_result: true,
                ..
            }
        )
    }

    pub fn heat_at(temperature: f64) -> Self {
        if temperature.is_finite() && temperature > 15.0 {
            Self::HeatAt {
                temperature: HeatTemperature(temperature),
            }
        } else {
            Self::Heat
        }
    }

    pub fn is_energy(&self) -> bool {
        matches!(
            self,
            DualVar::Heat
                | DualVar::HeatAt { .. }
                | DualVar::HeatSupply
                | DualVar::Electricity
                | DualVar::FluidHeat { .. }
                | DualVar::FluidFuel { .. }
                | DualVar::ItemFuel { .. }
                | DualVar::ItemFuelSupply { .. }
        )
    }
}

#[cfg(test)]
mod tests_private {
    use super::*;
    #[test]
    fn private_roles_share_no_ids_and_never_go_on_the_wire() {
        struct Heat;
        struct Lift;
        let a = DualVar::private::<Heat>(7);
        let b = DualVar::private::<Lift>(7);
        assert_ne!(a, b);
        assert_eq!(a.private_key::<Heat>(), Some(7));
        assert_eq!(a.private_key::<Lift>(), None);
        assert!(a.internal());
        assert!(serde_json::to_string(&b).is_err());
        assert!(serde_json::from_str::<DualVar>(r#"{"Internal":7}"#).is_err());
    }
}
