use crate::{BalanceTransfer, FlowChannel};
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
    /// Only non-shared physical ports, in this solution's coordinate system.
    /// The exposed flow keeps its public unit. A channel qualifies that
    /// same rate, never adds a second source or consumption.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<(DualVar, FlowChannel)>,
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
    pub location: Option<Location>,
    #[serde(flatten)]
    pub transfer: BalanceTransfer<DualVar>,
}

impl std::ops::Deref for ResourceTransfer {
    type Target = BalanceTransfer<DualVar>;
    fn deref(&self) -> &Self::Target {
        &self.transfer
    }
}

impl ResourceTransfer {
    /// Scale a physical assignment and all its outputs together.
    pub fn scaled(&self, load: f64) -> Self {
        let mut out = self.clone();
        out.transfer.amount *= load;
        if let Some((_, w)) = &mut out.transfer.heat {
            *w *= load;
        }
        out
    }
}

/// Realized signed ports per second. Working inputs and outputs stay
/// separate even for an item returned unchanged. Concrete energy-source
/// events are separate from the working connections of the same machine.
/// Abstract fuel and nominal emissions precede assignment. The row's
/// FuelDraw values are already totals per second.
#[derive(Debug)]
pub struct ActivityPorts<K> {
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
