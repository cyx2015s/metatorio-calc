//! 人类可读的诊断原因与机器可读的流身份标识。
//! 绝不要求 GUI 或 MCP 调用方从 Display/Debug 文本中反向解析对象。
use metatorio_core::DualVar;
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Present only when the operation reached a mathematical model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<crate::solve::FailureReason>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub located_no_provider: Vec<metatorio_core::LocatedDualVar>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub located_no_consumer: Vec<metatorio_core::LocatedDualVar>,
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub no_provider: Vec<DualVar>,
    #[serde(default)]
    pub no_consumer: Vec<DualVar>,
    #[serde(default)]
    pub flows: Vec<DualVar>,
}

impl Diagnostic {
    pub(crate) fn failed_plan(reason: crate::solve::FailureReason, message: String) -> Self {
        Self {
            reason: Some(reason),
            ..Self::new("auto-plan-not-solved", message)
        }
    }

    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            reason: None,
            located_no_provider: Vec::new(),
            located_no_consumer: Vec::new(),
            code: code.into(),
            message: message.into(),
            no_provider: Vec::new(),
            no_consumer: Vec::new(),
            flows: Vec::new(),
        }
    }
}

impl From<String> for Diagnostic {
    fn from(message: String) -> Self {
        Self::new("operation-failed", message)
    }
}
impl From<&str> for Diagnostic {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}
impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Diagnostic {}

impl From<crate::RuntimeError> for Diagnostic {
    fn from(error: crate::RuntimeError) -> Self {
        match error {
            crate::RuntimeError::Diagnostic(diagnostic) => *diagnostic,
            crate::RuntimeError::SolveCancelled => Self::new("solve-cancelled", error.to_string()),
            crate::RuntimeError::DuplicateExpressionFlow => {
                Self::new("duplicate-expression-flow", error.to_string())
            }
            other => Self::from(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontend_reference_fixtures_roundtrip_all_flow_variants() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/dual-var.json")).unwrap();
        let cases = cases.as_array().unwrap();
        assert_eq!(cases.len(), 15);
        for case in cases {
            let flow: DualVar = serde_json::from_value(case["flow"].clone()).unwrap();
            assert_eq!(serde_json::to_value(flow).unwrap(), case["flow"]);
        }
    }
}
