//! Capacity names belong to their declaring family. A derived process
//! inherits its basis's draws, including the original owner and unit.
use super::{BoundFamily, Context};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt, sync::Arc};

/// A mechanism declares a local name and an exact unit, independently of
/// the translated label. No conversion between units is implied.
#[derive(Debug, Serialize)]
pub struct Capacity {
    pub key: String,
    pub label: String,
    pub unit: String,
    pub maximum: f64,
}

#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum CapacityOwner {
    Mechanism(String),
    Constraint { provider: String, version: u32 },
}

#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct CapacityKey {
    pub owner: CapacityOwner,
    pub key: String,
    pub unit: String,
}

impl CapacityOwner {
    pub(crate) fn caption(&self, key: &str) -> String {
        match self {
            Self::Mechanism(family) => format!("{family} · {key}"),
            Self::Constraint { .. } => self.legacy_name(key),
        }
    }

    /// For comparison against old, ownerless replay records and diagnostics.
    pub(crate) fn legacy_name(&self, key: &str) -> String {
        match self {
            Self::Mechanism(_) => key.into(),
            Self::Constraint { provider, version } => {
                format!("constraint/{key}/{provider}/v{version}")
            }
        }
    }
}

impl fmt::Display for CapacityKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.owner.caption(&self.key))
    }
}

pub(crate) type Limits = BTreeMap<Arc<CapacityKey>, Capacity>;

// A structured key cannot be a JSON object member.
pub(super) fn serialize_limits<S: serde::Serializer>(
    limits: &Limits,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(limits.iter().map(|(k, v)| (&k.owner, v)))
}

impl Capacity {
    pub(crate) fn declare(
        self,
        limits: &mut Limits,
        owner: CapacityOwner,
    ) -> Result<Arc<CapacityKey>, String> {
        if self.key.trim().is_empty()
            || self.unit.trim().is_empty()
            || self.label.trim().is_empty()
            || !crate::order::nonnegative(self.maximum)
        {
            return Err(format!("{owner:?} 声明了无效的可用量"));
        }
        let key = Arc::new(CapacityKey {
            owner,
            key: self.key.clone(),
            unit: self.unit.clone(),
        });
        if limits.insert(key.clone(), self).is_some() {
            return Err(format!("重复声明容量 {key}"));
        }
        Ok(key)
    }
}

/// Consumption per unit of work. All candidates share one checked contract.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Draw {
    #[serde(flatten, serialize_with = "CapacityKey::serialize")]
    pub(crate) key: Arc<CapacityKey>,
    pub amount: f64,
}

impl Draw {
    pub fn capacity(&self) -> &CapacityKey {
        &self.key
    }
}

impl Context<'_> {
    /// Draw from the calling mechanism's own declaration during expansion.
    /// To charge a dependency instead, use the selected basis's `draw`.
    pub fn draw(self, key: &str, unit: &str, amount: f64) -> Result<Draw, String> {
        self.caller
            .ok_or("未在生产机制中请求容量")?
            .draw(key, unit, amount)
    }
}

impl BoundFamily<'_> {
    pub(super) fn draw(&self, key: &str, unit: &str, amount: f64) -> Result<Draw, String> {
        let declared = self
            .ctx
            .limits
            .and_then(|limits| limits[self.slot].get(key))
            .ok_or_else(|| format!("{} 需要先声明容量 {key}", self.kind))?;
        if unit != declared.unit {
            return Err(format!(
                "{declared} 的单位应为 {}，收到 {unit}",
                declared.unit
            ));
        }
        Ok(Draw {
            key: declared.clone(),
            amount,
        })
    }
}
