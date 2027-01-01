//! Preserve native price decomposition. A target expression is not a
//! single commodity, and a priced fuel route is not a fungible fuel.
use metatorio_factorio_engine::analysis::{AnalysisQuery, AnalysisResult, PriceReport as Prices};
use metatorio_factorio_model::{FactoryId, ProjectId, budget::Indicator};
use metatorio_games::ReportView;
use metatorio_insights::{PriceReport, overview};
use metatorio_runtime::factorio::{Project, labels};
use metatorio_solver::LpSolver;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// 按规划偏好完整枚举后重新求解，可能产生大量列。关闭时只分析已有工厂。
    #[serde(default)]
    #[schemars(title = "同时评估自动规划候选")]
    pub candidates: bool,
}

#[derive(Serialize)]
pub struct Report {
    pub project: ProjectId,
    pub scope: FactoryId,
    pub context_id: String,
    pub solver: LpSolver,
    pub candidates: bool,
    pub notes: Vec<String>,
    pub prices: Prices,
}

pub type Marginals = metatorio_insights::Marginals<Project, Options, Report>;

pub fn install(app: &mut ecs_app::App) {
    Marginals::install(app, prices);
}

fn prices(project: &Project, input: Options) -> Result<Report, String> {
    let snapshot = project
        .runtime()
        .factory_snapshot(project.id(), project.scope())
        .map_err(|e| e.to_string())?;
    let result = snapshot
        .analyze(input.candidates, &AnalysisQuery::RecipeLoss, |_, _| {})
        .map_err(|e| e.to_string())?;
    let AnalysisResult::RecipeLoss(prices) = result.result else {
        return Err("未取得目标和配方的边际成本".into());
    };
    Ok(Report {
        project: project.id(),
        scope: project.scope(),
        context_id: project.context_id().to_owned(),
        solver: result.solver,
        candidates: input.candidates,
        prices,
        notes: result.planning_notices,
    })
}

fn metric(i: &Indicator) -> String {
    match i {
        Indicator::Cost => "目标成本".into(),
        Indicator::ExternalCost => "外供成本".into(),
        Indicator::Power => "电力负荷 · MW".into(),
        Indicator::Machines => "设备台数".into(),
        Indicator::Machine(item) => labels::qualified(item),
        Indicator::Pollution(id) => format!("排放 · {id}"),
        Indicator::Supply(resource) => format!("外供 · {}", labels::resource(resource)),
        Indicator::Linear(custom) => format!("{} · {}", custom.label, custom.unit),
    }
}

impl PriceReport for Report {
    fn view(&self) -> ReportView {
        let p = &self.prices;
        let mut view = overview(self.solver, p.cost, p.dual_cost);
        view.notes.extend(self.notes.iter().cloned());
        view.notes.push(
            "目标按整个表达式定价。资源价格包含目标表达式的贡献，检验数明细只列出制造配方。".into(),
        );
        let optional =
            |value: Option<f64>| value.map_or_else(|| "—".into(), metatorio_insights::number);
        view.table(
            "交付目标",
            ["表达式", "目标值", "影子价格"],
            &p.target_prices,
            |row| {
                let text = row
                    .terms
                    .iter()
                    .map(|term| {
                        format!(
                            "{} × {}",
                            term.coefficient,
                            labels::resource(&term.resource)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" + ");
                [
                    text,
                    metatorio_insights::number(row.constant),
                    metatorio_insights::number(row.price),
                ]
            },
        );
        view.table(
            "预算",
            ["指标", "实际", "下限价格", "上限价格"],
            &p.budgets,
            |b| {
                [
                    metric(&b.budget.metric),
                    metatorio_insights::number(b.usage.value),
                    optional(b.min_price),
                    optional(b.max_price),
                ]
            },
        );
        view.table(
            "资源",
            ["资源", "单位", "影子价格"],
            &p.prices,
            |r| {
                [
                    labels::resource(&r.resource),
                    labels::unit(&r.resource.flow).to_owned(),
                    metatorio_insights::number(r.price),
                ]
            },
        );
        view.table_first(
            "配方",
            ["行", "地点", "配方", "设备", "用量", "检验数"],
            &p.recipes,
            |r| r.amount != 0.,
            |r| {
                [
                    r.id.0.to_string(),
                    r.location
                        .as_ref()
                        .map_or_else(|| "本地".into(), ToString::to_string),
                    labels::qualified(&r.recipe),
                    labels::qualified(&r.machine),
                    metatorio_insights::number(r.amount),
                    optional(r.reduced_cost),
                ]
            },
        );
        view
    }
}
