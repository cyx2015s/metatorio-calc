//! Physical connections within an aggregate resource balance. Two equal
//! public totals can represent very different production networks.
use crate::{BalanceTransfer, SolvedActivity, flow::FlowKey};
use metatorio_core::DualVar;
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};

/// An address is (resource key including its site, channel). A fuel group
/// belongs to this solution alone. Its members have identical permissions
/// and unit emissions, so their individual accounting splits are exchangeable.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowChannel {
    #[default]
    Shared,
    Fuel(usize),
    /// A particular whole rocket size, in the resource's own unit.
    Batch(f64),
    /// Freight fits this minimum capacity or any larger one.
    Freight(f64),
    /// Already committed to an order or released as surplus.
    Outlet,
}

impl FlowChannel {
    pub fn is_shared(&self) -> bool {
        matches!(self, Self::Shared)
    }

    // Use the exact prototype capacity used in the balance equations.
    // Rounding a fractional gram limit here could connect disjoint silos.
    fn identity(self) -> (std::mem::Discriminant<Self>, u64) {
        let value = match self {
            Self::Batch(size) | Self::Freight(size) => size.to_bits(),
            Self::Fuel(group) => group as u64,
            Self::Shared | Self::Outlet => 0,
        };
        (std::mem::discriminant(&self), value)
    }
}

impl PartialEq for FlowChannel {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}
impl Eq for FlowChannel {}
impl Hash for FlowChannel {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.identity().hash(state);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Port<'a, K> {
    pub key: &'a K,
    pub channel: FlowChannel,
}

impl<'a, K> Port<'a, K> {
    pub fn shared(key: &'a K) -> Self {
        Self {
            key,
            channel: FlowChannel::Shared,
        }
    }
}

impl<D, K: FlowKey> SolvedActivity<'_, D, K> {
    /// Use these identities to follow dependencies. The unqualified
    /// rates in `ports.iter()` remain useful for material accounting.
    pub fn routed_ports(&self) -> impl Iterator<Item = (Port<'_, K>, f64)> {
        self.ports.iter().map(|(key, rate)| {
            let channel = match key.flow() {
                DualVar::RocketWeightCapacity | DualVar::RocketSlotCapacity => self.ports.lift,
                DualVar::ItemFuelSupply { .. } | DualVar::ItemFuel { .. } => self
                    .row
                    .fuel_group
                    .map_or(FlowChannel::Shared, FlowChannel::Fuel),
                _ => FlowChannel::Shared,
            };
            (Port { key, channel }, rate)
        })
    }
}

impl<K> BalanceTransfer<K> {
    /// One directed allocation. A cooling step can also provide usable heat.
    pub fn routed_ports(&self) -> impl Iterator<Item = (Port<'_, K>, f64)> {
        [
            (
                Port {
                    key: &self.from,
                    channel: self.from_channel,
                },
                -self.amount,
            ),
            (
                Port {
                    key: &self.to,
                    channel: self.to_channel,
                },
                self.amount,
            ),
        ]
        .into_iter()
        .chain(self.heat.iter().map(|(k, w)| (Port::shared(k), *w)))
    }
}
