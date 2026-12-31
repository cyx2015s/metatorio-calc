//! Versioned dimension declarations for providers without a native Rust type.
//! The identity contract belongs to the axis, not to each process using it.
use crate::ResourceId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(
    Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct DimensionValue {
    pub axis: ResourceId,
    pub member: String,
}

impl DimensionValue {
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.member.is_empty()
            || self.member.trim() != self.member
            || self.member.contains(char::is_control)
        {
            return Err(format!(
                "无效的结算维度成员 {} {:?}",
                self.axis, self.member
            ));
        }
        Ok(())
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Dimensions(Arc<Vec<DimensionValue>>);
impl Default for Dimensions {
    fn default() -> Self {
        Self::empty().clone()
    }
}
impl Dimensions {
    pub fn new(values: impl IntoIterator<Item = DimensionValue>) -> Result<Self, String> {
        let mut entries = values.into_iter().collect::<Vec<_>>();
        if entries.is_empty() {
            return Ok(Self::default());
        }
        entries.sort_unstable_by(|a, b| a.axis.cmp(&b.axis));
        for v in &entries {
            v.check()?;
        }
        if let Some(pair) = entries.windows(2).find(|w| w[0].axis == w[1].axis) {
            return Err(format!("重复指定结算维度 {}", pair[0].axis));
        }
        Ok(Self(Arc::new(entries)))
    }
    pub fn empty() -> &'static Self {
        static EMPTY: std::sync::LazyLock<Dimensions> =
            std::sync::LazyLock::new(|| Dimensions(Arc::new(Vec::new())));
        &EMPTY
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> std::slice::Iter<'_, DimensionValue> {
        self.0.iter()
    }
}
impl<'de> Deserialize<'de> for Dimensions {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        Self::new(Vec::<DimensionValue>::deserialize(de)?).map_err(serde::de::Error::custom)
    }
}
