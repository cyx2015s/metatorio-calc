//! Solve and planning reports shared by batch, editor and exported results.
use super::*;
/// 真实生产单元各占一个变量；虚拟转换流按独立索引编号。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExpandedVarId {
    Mechanic(MechanicId),
    Conversion(usize),
}

impl ExpandedVarId {
    pub fn mechanic(self) -> Option<MechanicId> {
        match self {
            Self::Mechanic(id) => Some(id),
            Self::Conversion(_) => None,
        }
    }
}
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolveResult {
    /// 用于检验过期前端事件的文档版本。
    #[serde(default)]
    pub revision: u64,
    pub project: ProjectId,
    pub scope: FactoryId,
    pub status: SolveStatus,
    /// 复算解与产生它的规划分别记录，二者可能使用不同规模的模型。
    pub report: SolveDiagnostics,
}

/// 见 [`SolveResult::report`]。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SolveDiagnostics {
    /// Effective game data at capture, for clients that can receive
    /// solve events after the active or installed store has changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_generation: Option<u64>,
    /// 自动规划可用范围说明（例如抽象能源外供无法替代某台设备的实际流体）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planning_notices: Vec<String>,
    /// 按工厂保存的预算顺序返回实际用量，避免用净流量估算外购或总用电。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<metatorio_factorio_model::budget::BudgetUsage>,
    /// 实际复算的后端和解向量。无可行解时不编造列数。
    pub solver: metatorio_solver::LpSolver,
    pub columns: Option<metatorio_solver::ColumnCounts>,
    /// 仅随覆盖同一次规划发布的复算返回。普通求解没有规划记录。
    pub plan: Option<PlanSummary>,
    /// Actual movements between resources and between channels of a
    /// resource. FuelDraw apportions these same watts to individual rows
    /// for emissions accounting. Do not count those rates a second time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfers: Vec<ResourceTransfer>,
    /// Actual purchases in this solution. Includes free environment inputs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supplies: Vec<crate::analysis::SupplyUsage>,
    /// Explicit disposal or sale columns only. Free slack is not a trade.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disposals: Vec<crate::analysis::SupplyUsage>,
    /// Signed deliveries after trade, including negative orders and the
    /// actual draw of each open input. These are not extra transactions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub boundary: Vec<BoundaryFlow>,
    /// 重算时仍需使用的资源转换所依赖的零负荷配置数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion_witnesses: Option<usize>,
}

impl SolveDiagnostics {
    /// 从求解器报告构造（自动规划的回写字段随后补齐）。
    pub(crate) fn from_solver(report: metatorio_solver::SolveReport) -> Self {
        Self {
            columns: Some(report.columns),
            solver: report.solver,
            ..Self::default()
        }
    }

    /// Attaching the search never replaces the published point's diagnostics.
    pub fn attach_plan(&mut self, report: AutoPlanReport) {
        self.plan = Some(report.plan);
        self.planning_notices = report.planning_notices;
        self.conversion_witnesses =
            (report.conversion_witnesses > 0).then_some(report.conversion_witnesses);
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum SolveStatus {
    Solved {
        cost: f64,
        mechanics: Vec<MechanicSolution>,
        flows: Vec<ResourceBalance>,
    },
    NotSolved {
        reason: FailureReason,
        description: String,
        no_provider: Vec<metatorio_core::resource::Resource>,
        no_consumer: Vec<metatorio_core::resource::Resource>,
    },
}

pub use crate::boundary::{BoundaryFlow, BoundaryRole};
pub use metatorio_factorio_output::{FuelDraw, MechanicSolution, ResourceBalance};
/// 自动规划所处阶段；矩阵维度在 LP 构建完成后可知。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AutoPlanStage {
    Preparing,
    Enumerating,
    Building,
    Solving,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutoPlanProgress {
    pub stage: AutoPlanStage,
    pub variables: Option<usize>,
    pub constraints: Option<usize>,
}

impl AutoPlanProgress {
    pub fn preparing() -> Self {
        Self {
            stage: AutoPlanStage::Preparing,
            variables: None,
            constraints: None,
        }
    }
    pub(super) fn sized(stage: AutoPlanStage, size: metatorio_production::ProblemSize) -> Self {
        Self {
            stage,
            variables: Some(size.variables),
            constraints: Some(size.constraints),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_point_and_candidate_solve_have_independent_diagnostics() {
        use metatorio_solver::{ColumnCounts, LpSolver, SolveReport};

        let mut diagnostics = SolveDiagnostics::from_solver(SolveReport {
            columns: ColumnCounts {
                total: 7,
                nonzero: 3,
            },
            solver: LpSolver::Highs,
        });
        let plan = PlanSummary {
            objective: 8.,
            method: PlanMethod::Enumerated,
            model: SolveReport {
                columns: ColumnCounts {
                    total: 100,
                    nonzero: 3,
                },
                solver: LpSolver::Soplex,
            },
            candidates: 90,
            candidates_used: 2,
        };
        assert!(diagnostics.plan.is_none());
        diagnostics.attach_plan(AutoPlanReport {
            plan: plan.clone(),
            planning_notices: vec!["notice".into()],
            conversion_witnesses: 1,
        });
        let json = serde_json::to_value(&diagnostics).unwrap();
        assert_eq!(json["columns"]["total"], 7);
        assert_eq!(json["plan"]["model"]["columns"]["total"], 100);
        assert_eq!(json["conversion_witnesses"], 1);
        assert_eq!(json["planning_notices"][0], "notice");
        assert_eq!(diagnostics.solver, LpSolver::Highs);
        assert_eq!(diagnostics.plan.unwrap(), plan);
    }
}
