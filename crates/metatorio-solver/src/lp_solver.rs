//! 可用的连续 LP 后端。
//!
//! 定义在求解器 crate 内，使文档模型、MCP schema 与 LP 适配层共用同一拼写。
//! 可用性取决于二进制编译时启用的 Cargo feature；若所选后端未编译，
//! 直接报求解错误，而不静默替换为其他后端。
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LpSolver {
    Clarabel,
    Highs,
    Microlp,
    Soplex,
}

impl Default for LpSolver {
    fn default() -> Self {
        if cfg!(feature = "highs") {
            Self::Highs
        } else if cfg!(feature = "clarabel") {
            Self::Clarabel
        } else if cfg!(feature = "microlp") {
            Self::Microlp
        } else if cfg!(feature = "soplex") {
            Self::Soplex
        } else {
            Self::Highs
        }
    }
}

impl LpSolver {
    pub const ALL: [Self; 4] = [Self::Clarabel, Self::Highs, Self::Microlp, Self::Soplex];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clarabel => "clarabel",
            Self::Highs => "highs",
            Self::Microlp => "microlp",
            Self::Soplex => "soplex",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Clarabel => "Clarabel",
            Self::Highs => "HiGHS",
            Self::Microlp => "microlp",
            Self::Soplex => "SoPlex",
        }
    }

    pub const fn is_available(self) -> bool {
        match self {
            Self::Clarabel => cfg!(feature = "clarabel"),
            Self::Highs => cfg!(feature = "highs"),
            Self::Microlp => cfg!(feature = "microlp"),
            Self::Soplex => cfg!(feature = "soplex"),
        }
    }

    /// For interactive requests only. File schemas must still accept a
    /// project referring to a backend unavailable on the current machine.
    pub fn available_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let choices: Vec<_> = Self::ALL.into_iter().filter(|s| s.is_available()).collect();
        if choices.is_empty() {
            return false.into();
        }
        schemars::json_schema!({"type":"string","enum":choices})
    }

    pub fn unavailable_reason(self) -> String {
        format!(
            "LP backend {} is unavailable in this build (missing Cargo feature)",
            self.label()
        )
    }
}

impl std::fmt::Display for LpSolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for LpSolver {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "clarabel" => Ok(Self::Clarabel),
            "highs" => Ok(Self::Highs),
            "microlp" => Ok(Self::Microlp),
            "soplex" => Ok(Self::Soplex),
            _ => Err(format!("unknown LP solver: {value}")),
        }
    }
}
