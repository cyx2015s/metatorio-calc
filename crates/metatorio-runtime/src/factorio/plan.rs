//! The game command reports the planner's exact choices. Publishing on a
//! private branch may also retain other rows or reactivate their old IDs.
use super::{Project, labels};
use crate::{
    Runtime, RuntimeError,
    analysis::{AnalysisSnapshot, PlanColumn},
    solve::{
        AutoPlanReport, PlanMethod,
        planning::{Planner, Planning},
    },
    state::ProductionPlan,
};
use metatorio_games::{Empty, Operation, Proposal, ReportView, Response, Selected, present};

#[derive(serde::Serialize)]
pub(super) struct Plan {
    report: AutoPlanReport,
    mechanics: Vec<PlanColumn>,
    preserve: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    changes: Option<Changes>,
}

#[derive(serde::Serialize)]
struct Changes {
    created: usize,
    removed: usize,
    total: usize,
    enables_strict_source: bool,
}

pub(super) fn calculate(
    source: AnalysisSnapshot,
    planner: &dyn Planner,
    draft: Option<&mut Runtime>,
) -> Result<Plan, RuntimeError> {
    let (input, scope) = source.inputs();
    let project = input.project;
    let preserve = input.selected.planning.preserve_existing_mechanics;
    let prepared = source.prepare_with(Some(planner), |_| {})?;
    let (rows, report, changes) = if let Some(runtime) = draft {
        let before = runtime
            .state()
            .read_scope(project, scope)
            .expect("selected scope");
        let previous = before.len();
        let enables_strict_source = !before.strict_source();
        let (applied, rows) = prepared.publish_with_rows(runtime)?;
        let created = applied.written.created.mechanics.len();
        let total = runtime
            .state()
            .read_scope(project, scope)
            .expect("published scope")
            .len();
        let changes = Changes {
            created,
            removed: previous + created - total,
            total,
            enables_strict_source,
        };
        (rows, applied.report, Some(changes))
    } else {
        let (rows, report) = prepared.into_result();
        (rows, report, None)
    };
    let mechanics = match rows {
        ProductionPlan::Factory(_, rows) => rows.into_iter().map(PlanColumn::Factory).collect(),
        ProductionPlan::Universe(_, rows) => rows.into_iter().map(PlanColumn::Universe).collect(),
    };
    Ok(Plan {
        report,
        mechanics,
        preserve,
        changes,
    })
}

impl Operation for Planning {
    type Document = Project;
    type Input = Empty;

    fn invoke<'a>(
        document: &'a Project,
        selected: Selected<'a, Self>,
        _: Empty,
    ) -> Result<impl Response + 'a, String> {
        let plan = document
            .runtime()
            .analysis_snapshot(document.id(), document.scope())
            .and_then(|source| calculate(source, selected.provider, None))
            .map_err(|e| e.to_string())?;
        Ok(plan.present(document))
    }
}

impl Proposal for Planning {
    const LABEL: &'static str = "采用规划方案";

    fn prepare<'a>(
        document: &'a Project,
        draft: &mut <Project as metatorio_games::Editable>::Draft<'_>,
        selected: Selected<'a, Self>,
        _: Empty,
    ) -> Result<impl Response + 'a, String> {
        let plan = draft.plan(selected.provider).map_err(|e| e.to_string())?;
        Ok(plan.present(document))
    }
}

impl Plan {
    fn present(self, document: &Project) -> impl Response + '_ {
        present(document.answer(self), move |answer| {
            answer.result().view(document)
        })
    }

    fn view(&self, document: &Project) -> ReportView {
        let mut view = ReportView::default();
        let scope = document
            .runtime()
            .state()
            .read_scope(document.id(), document.scope())
            .expect("selected scope");
        let plan = &self.report.plan;
        let method = match &plan.method {
            PlanMethod::Enumerated => "完整枚举",
            PlanMethod::Compact => "紧凑枚举",
            PlanMethod::Selected => "限定候选",
            PlanMethod::ColumnGeneration { .. } => "列生成",
        };
        view.fact("规划方法", method);
        view.fact("求解器", plan.model.solver.label());
        view.fact("目标成本", plan.objective);
        view.fact("候选行", plan.candidates);
        view.fact("选用行", plan.candidates_used);
        if self.report.conversion_witnesses != 0 {
            view.fact("额外保留的转换行", self.report.conversion_witnesses);
        }
        view.fact(
            "严格供给",
            if scope.strict_source() {
                "保持开启"
            } else {
                "将开启"
            },
        );
        view.notes.push(
            if self.preserve {
                "保留全部已有行，补充缺少的生产方式。"
            } else {
                "用方案替换生产表，复用匹配的行并启用，移除其余行。"
            }
            .into(),
        );
        if !self.preserve && self.mechanics.is_empty() && !scope.is_empty() {
            view.notes.insert(
                0,
                format!("本方案没有生产行，采用后将清空本表的 {} 行。", scope.len()),
            );
        }
        if let Some(changes) = &self.changes {
            view.fact("采用后总行数", changes.total);
            view.fact("新增行", changes.created);
            view.fact("移除行", changes.removed);
        }
        view.notes
            .extend(self.report.planning_notices.iter().cloned());
        // A long user-entered title must not crowd out the change counts.
        view.fact("工厂", scope.name());
        let environment = scope.factory_environment();
        if let Some(surface) = environment.and_then(|e| e.surface.as_deref()) {
            view.fact("地表", surface);
        }
        let local_site = environment
            .and_then(|e| e.planet.as_deref())
            .unwrap_or("本地");
        view.table_first(
            "方案中的生产方式",
            ["地点", "类型", "对象", "配置"],
            &self.mechanics,
            |row| row.local().is_some_and(|m| m.process.is_some()),
            |row| {
                let (location, content) = row.parts();
                [
                    location.map_or_else(|| local_site.to_owned(), ToString::to_string),
                    labels::activity(content).to_owned(),
                    labels::title(content).to_owned(),
                    labels::details(content, Some(document.store())).join(" · "),
                ]
            },
        );
        view
    }
}
