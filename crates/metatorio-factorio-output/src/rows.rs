use crate::FlowChannel;
use metatorio_core::{DualVar, LocalActivity, LocatedMechanic, Location};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! id_type {
    ($name:ident) => {
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[derive(
            Debug,
            Clone,
            Copy,
            Default,
            PartialEq,
            Eq,
            Hash,
            PartialOrd,
            Ord,
            Serialize,
            Deserialize,
            JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl From<u64> for $name {
            fn from(value: u64) -> Self {
                Self(value)
            }
        }

        impl From<$name> for u64 {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

id_type!(FactoryId);
id_type!(UniverseId);
id_type!(MechanicId);

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FuelDraw {
    /// Enabled item conversion row, including the exact fuel quality.
    pub source: MechanicId,
    pub watts: f64,
    /// Add these totals per second to the nominal preview times activity.
    /// They belong to the consuming row at its own location, including
    /// pollutants with a zero nominal balance.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emission_delta: Vec<(String, f64)>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MechanicSolution {
    /// Within this solution the metered fuel port is interchangeable
    /// only with rows in the same group. Applies to suppliers and burners.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fuel_group: Option<usize>,
    /// None for a plain compatibility group. In a metered group only these
    /// draws may have a non-unit multiplier. The remainder burns at 1x.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fuel_draws: Option<Vec<FuelDraw>>,
    pub mechanic: MechanicId,
    pub amount: f64,
    /// 单台实例成本（按设备占地格数计算，尺寸缺失时估算每台 16 格）。
    pub cost: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocatedMechanicSolution {
    pub location: Location,
    #[serde(flatten)]
    pub load: MechanicSolution,
}

impl std::ops::Deref for LocatedMechanicSolution {
    type Target = MechanicSolution;
    fn deref(&self) -> &Self::Target {
        &self.load
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceBalance<F> {
    pub flow: F,
    pub amount: f64,
}

pub type FlowBalance = ResourceBalance<DualVar>;

/// A nonzero transfer at one site. A movement between channels of the
/// same resource does not change its total.
/// Amounts use the native per-second balance units, independent of the
/// scaling chosen for LP columns. Cooling can additionally release heat.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResourceTransfer {
    #[serde(default, skip_serializing_if = "FlowChannel::is_shared")]
    pub from_channel: FlowChannel,
    #[serde(default, skip_serializing_if = "FlowChannel::is_shared")]
    pub to_channel: FlowChannel,
    pub location: Option<Location>,
    pub from: DualVar,
    pub to: DualVar,
    pub amount: f64,
    pub released_heat_watts: f64,
}

/// Realized signed ports per second. Working inputs and outputs stay
/// separate even for an item returned unchanged. Concrete energy-source
/// events are separate from the working connections of the same machine.
/// Abstract fuel and nominal emissions precede assignment. The row's
/// FuelDraw values are already totals per second.
#[derive(Debug)]
pub struct ActivityPorts<K> {
    /// Qualification of the rocket capacity port, if any. This is never
    /// a second supply of grams or slots.
    pub lift: FlowChannel,
    pub working: Vec<(K, f64)>,
    pub fuel: Vec<(K, f64)>,
}

impl<K> ActivityPorts<K> {
    pub fn iter(&self) -> impl Iterator<Item = (&K, f64)> {
        self.working
            .iter()
            .chain(&self.fuel)
            .map(|(k, rate)| (k, *rate))
    }
}

/// One bound result row. Its scalar can denote machine equivalents, an
/// inventory, a conversion rate or a delivery rate, depending on the activity.
pub struct SolvedActivity<'a, D = LocalActivity, K = DualVar> {
    pub row: &'a MechanicSolution,
    pub definition: &'a D,
    pub ports: ActivityPorts<K>,
}

impl SolvedActivity<'_> {
    pub fn machines(&self) -> Option<f64> {
        self.definition
            .components()
            .machine
            .map(|_| self.row.amount)
    }
}

impl SolvedActivity<'_, LocatedMechanic, metatorio_core::LocatedDualVar> {
    pub fn machines(&self) -> Option<f64> {
        match self.definition {
            LocatedMechanic::Local(local) => {
                local.mechanic.components().machine.map(|_| self.row.amount)
            }
            LocatedMechanic::Cargo(_) => None,
        }
    }
}
