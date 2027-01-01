//! Targets and supplies share the complete resource address.
//! Algebraic queries can use their own coordinate type.
use crate::id::{ExternalInputId, TargetExpressionId, TargetId, TargetTermId};
use metatorio_core::DualVar;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
#[schemars(bound = "F: JsonSchema + Serialize + Default")]
pub struct FlowTarget<F = DualVar> {
    pub id: TargetId,
    pub flow: F,
    pub amount: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
#[schemars(bound = "F: JsonSchema + Serialize + Default")]
#[serde(bound(deserialize = "F: Deserialize<'de> + Default"))]
pub struct TargetExpression<F = DualVar> {
    pub id: TargetExpressionId,
    pub constant: f64,
    pub terms: Vec<TargetTerm<F>>,
}

impl<F> TargetExpression<F> {
    /// The exact support of the equation. A zero multiplier stays editable
    /// without opening an inventory port or generating candidates.
    pub fn active_terms(&self) -> impl Iterator<Item = &TargetTerm<F>> {
        self.terms
            .iter()
            .filter(|term| term.active_flow().is_some())
    }
}

impl<F> Default for TargetExpression<F> {
    fn default() -> Self {
        Self {
            id: TargetExpressionId::default(),
            constant: 1.0,
            terms: Vec::new(),
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
#[schemars(bound = "F: JsonSchema + Serialize + Default")]
pub struct TargetTerm<F = DualVar> {
    pub id: TargetTermId,
    pub flow: F,
    pub coefficient: f64,
}

impl<F> TargetTerm<F> {
    /// Keep even extremely small coefficients. A non-finite value is
    /// invalid and must reach validation, never disappear as a zero.
    pub fn active_flow(&self) -> Option<&F> {
        (self.coefficient != 0.).then_some(&self.flow)
    }
}

impl<F: Default> Default for TargetTerm<F> {
    fn default() -> Self {
        Self {
            id: TargetTermId::default(),
            flow: F::default(),
            coefficient: 1.0,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExternalInput<F = DualVar> {
    pub id: ExternalInputId,
    pub flow: F,
    pub penalty: f64,
}

impl<F: Default> Default for ExternalInput<F> {
    fn default() -> Self {
        Self {
            id: ExternalInputId::default(),
            flow: F::default(),
            penalty: 1.0,
        }
    }
}
