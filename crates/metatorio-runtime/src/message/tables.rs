//! Editing must not inherit the defaults of an old project file. New row
//! IDs are optional reservations. All production values are explicit.
//! Each resource carries its own site, independent of which command edits it.
use super::{ExternalInputId, ExternalPrice, Resource, TargetExpressionId, TargetId, TargetTermId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

// Serde's JSON text decoder accepts a positional array for a struct
// variant. Deserialize the two maps in an externally tagged edit explicitly.
// Pass the original body through, so duplicate fields are never collapsed.
pub(super) fn edit<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<T, D::Error> {
    use serde::de::{
        DeserializeSeed, Error, IgnoredAny, MapAccess, Visitor,
        value::{MapAccessDeserializer, MapDeserializer},
    };
    use std::marker::PhantomData;

    struct Action<T>(PhantomData<T>);
    struct Payload<T>(String, PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Action<T> {
        type Value = T;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("单个流表编辑动作")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<T, M::Error> {
            let tag = map
                .next_key::<String>()?
                .ok_or_else(|| M::Error::custom("缺少流表编辑动作"))?;
            let action = map.next_value_seed(Payload(tag, self.0))?;
            if map.next_key::<IgnoredAny>()?.is_some() {
                return Err(M::Error::custom("每次只能提交一个流表编辑动作"));
            }
            Ok(action)
        }
    }
    impl<'de, T: Deserialize<'de>> DeserializeSeed<'de> for Payload<T> {
        type Value = T;
        fn deserialize<A: serde::Deserializer<'de>>(self, d: A) -> Result<T, A::Error> {
            d.deserialize_map(self)
        }
    }
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Payload<T> {
        type Value = T;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("含具名字段的流表编辑参数")
        }
        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            let entry = (self.0, MapAccessDeserializer::new(map));
            super::named_input(MapDeserializer::new(std::iter::once(entry)))
        }
    }
    d.deserialize_map(Action(PhantomData))
}

fn supplied_id<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

// Struct derives also accept positional arrays. Keep list elements named,
// matching the contract for an individual field edit and preserving errors
// for duplicate and unknown keys without deserializing via JSON values.
fn records<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    #[derive(Deserialize)]
    #[serde(transparent, bound(deserialize = "T: Deserialize<'de>"))]
    struct Record<T>(#[serde(deserialize_with = "super::named_input")] T);
    Ok(Vec::<Record<T>>::deserialize(d)?
        .into_iter()
        .map(|row| row.0)
        .collect())
}

/// A fresh target. Explicit ID reservations remain single-row edits.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct NewTarget {
    #[serde(deserialize_with = "super::named_input")]
    #[cfg_attr(feature="specta",specta(type = Resource))]
    pub resource: Resource,
    pub amount: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum TargetAction {
    /// 按输入顺序追加。相同资源仍各占一行，整批只记一次历史。
    AddMany {
        #[serde(deserialize_with = "records")]
        #[cfg_attr(feature = "specta", specta(type = Vec<NewTarget>))]
        targets: Vec<NewTarget>,
    },
    Add {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "supplied_id"
        )]
        #[cfg_attr(feature = "specta", specta(type = TargetId))]
        #[schemars(with = "TargetId")]
        id: Option<TargetId>,
        #[serde(deserialize_with = "super::named_input")]
        #[cfg_attr(feature="specta",specta(type = Resource))]
        resource: Resource,
        amount: f64,
    },
    Remove {
        target: TargetId,
    },
    SetFlow {
        target: TargetId,
        #[serde(deserialize_with = "super::named_input")]
        #[cfg_attr(feature="specta",specta(type = Resource))]
        resource: Resource,
    },
    SetAmount {
        target: TargetId,
        amount: f64,
    },
    Reorder {
        target: TargetId,
        position: usize,
    },
}

impl TargetAction {
    pub fn add(resource: impl Into<Resource>, amount: f64) -> Self {
        Self::Add {
            id: None,
            resource: resource.into(),
            amount,
        }
    }

    pub(crate) fn row(&self) -> Option<TargetId> {
        match self {
            Self::SetAmount { target, .. }
            | Self::SetFlow { target, .. }
            | Self::Remove { target } => Some(*target),
            Self::AddMany { .. } | Self::Add { .. } | Self::Reorder { .. } => None,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct ExpressionTerm {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "supplied_id"
    )]
    #[cfg_attr(feature = "specta", specta(type = TargetTermId))]
    #[schemars(with = "TargetTermId")]
    pub id: Option<TargetTermId>,
    #[serde(deserialize_with = "super::named_input")]
    #[cfg_attr(feature="specta",specta(type = Resource))]
    pub resource: Resource,
    pub coefficient: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum TargetExpressionAction {
    Add {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "supplied_id"
        )]
        #[cfg_attr(feature = "specta", specta(type = TargetExpressionId))]
        #[schemars(with = "TargetExpressionId")]
        id: Option<TargetExpressionId>,
        constant: f64,
        #[serde(deserialize_with = "records")]
        #[cfg_attr(feature = "specta", specta(type = Vec<ExpressionTerm>))]
        terms: Vec<ExpressionTerm>,
    },
    Remove {
        expression: TargetExpressionId,
    },
    SetConstant {
        expression: TargetExpressionId,
        constant: f64,
    },
    AddTerm {
        expression: TargetExpressionId,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "supplied_id"
        )]
        #[cfg_attr(feature = "specta", specta(type = TargetTermId))]
        #[schemars(with = "TargetTermId")]
        id: Option<TargetTermId>,
        #[serde(deserialize_with = "super::named_input")]
        #[cfg_attr(feature="specta",specta(type = Resource))]
        resource: Resource,
        coefficient: f64,
    },
    RemoveTerm {
        expression: TargetExpressionId,
        term: TargetTermId,
    },
    SetTermFlow {
        expression: TargetExpressionId,
        term: TargetTermId,
        #[serde(deserialize_with = "super::named_input")]
        #[cfg_attr(feature="specta",specta(type = Resource))]
        resource: Resource,
    },
    SetTermCoefficient {
        expression: TargetExpressionId,
        term: TargetTermId,
        coefficient: f64,
    },
    Reorder {
        expression: TargetExpressionId,
        position: usize,
    },
    ReorderTerm {
        expression: TargetExpressionId,
        term: TargetTermId,
        position: usize,
    },
}

impl TargetExpressionAction {
    pub(crate) fn row(&self) -> Option<(TargetExpressionId, Option<TargetTermId>)> {
        match self {
            Self::SetConstant { expression, .. } => Some((*expression, None)),
            Self::SetTermFlow {
                expression, term, ..
            }
            | Self::SetTermCoefficient {
                expression, term, ..
            }
            | Self::RemoveTerm { expression, term } => Some((*expression, Some(*term))),
            Self::Add { .. }
            | Self::Remove { .. }
            | Self::AddTerm { .. }
            | Self::Reorder { .. }
            | Self::ReorderTerm { .. } => None,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ExternalInputAction {
    /// 显式设价。更新已有行或新增，整组只写一次历史。
    SetPrices {
        #[serde(deserialize_with = "records")]
        #[cfg_attr(feature = "specta", specta(type = Vec<ExternalPrice>))]
        prices: Vec<ExternalPrice>,
    },
    /// 已有相同资源时保留原价格并返回 existing_external_input。
    Add {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "supplied_id"
        )]
        #[cfg_attr(feature = "specta", specta(type = ExternalInputId))]
        #[schemars(with = "ExternalInputId")]
        id: Option<ExternalInputId>,
        #[serde(deserialize_with = "super::named_input")]
        #[cfg_attr(feature="specta",specta(type = Resource))]
        resource: Resource,
        penalty: f64,
    },
    Remove {
        input: ExternalInputId,
    },
    SetFlow {
        input: ExternalInputId,
        #[serde(deserialize_with = "super::named_input")]
        #[cfg_attr(feature="specta",specta(type = Resource))]
        resource: Resource,
    },
    SetPenalty {
        input: ExternalInputId,
        penalty: f64,
    },
    Reorder {
        input: ExternalInputId,
        position: usize,
    },
    /// 一次提交全排列，必须恰好覆盖当前作用域的唯一外供 ID。
    SetOrder {
        inputs: Vec<ExternalInputId>,
    },
}

impl ExternalInputAction {
    pub fn add(resource: impl Into<Resource>, penalty: f64) -> Self {
        Self::Add {
            id: None,
            resource: resource.into(),
            penalty,
        }
    }

    pub(crate) fn row(&self) -> Option<ExternalInputId> {
        match self {
            Self::SetFlow { input, .. }
            | Self::SetPenalty { input, .. }
            | Self::Remove { input } => Some(*input),
            Self::Add { .. }
            | Self::Reorder { .. }
            | Self::SetOrder { .. }
            | Self::SetPrices { .. } => None,
        }
    }
}
