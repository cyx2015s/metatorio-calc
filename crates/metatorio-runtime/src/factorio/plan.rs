//! The game command reports the planner's exact choices. Publishing on a
//! private branch may also retain other rows or reactivate their old IDs.
use super::{Project, labels};
use crate::{
    Runtime, RuntimeError,
    analysis::{AnalysisSnapshot, PlanColumn},
    editor::{self, Reference},
    solve::{
        AutoPlanReport, PlanMethod,
        planning::{Planner, Planning},
    },
    state::{ProductionPlan, read::ReadContent},
};
use metatorio_games::{Empty, Operation, Proposal, ReportView, Response, Selected, present};

#[derive(serde::Serialize)]
pub(super) struct Plan {
    report: AutoPlanReport,
    mechanics: Vec<PlanColumn>,
    #[serde(skip)]
    preserve: bool,
    #[serde(skip)]
    changes: Option<Changes>,
}

struct Changes {
    created: usize,
    total: usize,
}

pub(super) fn calculate(
    source: AnalysisSnapshot,
    planner: &dyn Planner,
    draft: Option<&mut Runtime>,
) -> Result<Plan, RuntimeError> {
    let preserve = source
        .inputs()
        .0
        .selected
        .planning
        .preserve_existing_mechanics;
    let prepared = source.prepare_with(Some(planner), |_| {})?;
    let (mechanics, report, changes) = if let Some(runtime) = draft {
        // Publication consumes the choices. Keep only the selected support
        // for the answer, never the full candidate pool or the input frame.
        let mechanics = match prepared.rows() {
            ProductionPlan::Factory(_, rows) => {
                rows.iter().cloned().map(PlanColumn::Factory).collect()
            }
            ProductionPlan::Universe(_, rows) => {
                rows.iter().cloned().map(PlanColumn::Universe).collect()
            }
        };
        let applied = prepared.publish(runtime)?;
        let (input, scope) = applied.inputs();
        let changes = Changes {
            created: applied.written.created.mechanics.len(),
            total: runtime
                .state()
                .read_scope(input.project, scope)
                .expect("published scope")
                .len(),
        };
        (mechanics, applied.report, Some(changes))
    } else {
        let (rows, report) = prepared.into_result();
        let mechanics = match rows {
            ProductionPlan::Factory(_, rows) => rows.into_iter().map(PlanColumn::Factory).collect(),
            ProductionPlan::Universe(_, rows) => {
                rows.into_iter().map(PlanColumn::Universe).collect()
            }
        };
        (mechanics, report, None)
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
        view.fact("工厂", scope.name());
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
        if let Some(changes) = &self.changes {
            view.fact("采用后总行数", changes.total);
            view.fact("新增行", changes.created);
            view.fact("移除行", scope.len() + changes.created - changes.total);
        }
        view.notes
            .extend(self.report.planning_notices.iter().cloned());
        let local_site = scope
            .factory_environment()
            .and_then(|e| e.planet.as_deref().or(e.surface.as_deref()))
            .unwrap_or("本地");
        view.table_first(
            "方案中的生产方式",
            ["地点", "类型", "配置"],
            &self.mechanics,
            |row| row.local().is_some_and(|m| m.process.is_some()),
            |row| {
                let site = row
                    .location()
                    .map_or_else(|| local_site.to_owned(), ToString::to_string);
                let content = match row {
                    PlanColumn::Factory(m) => ReadContent::Local(m.components()),
                    PlanColumn::Universe(m) => ReadContent::from_located(m).1,
                };
                let form = editor::form(content.activity_kind()).expect("verified activity");
                let detail = if let Some(key) = row.local().and_then(|m| m.process) {
                    key.get(document.store()).map_or_else(
                        |_| key.to_string(),
                        |mode| {
                            format!(
                                "{} · {} · {key}",
                                mode.caption(),
                                labels::qualified(mode.machine())
                            )
                        },
                    )
                } else {
                    form.selectors
                        .iter()
                        .filter_map(|s| match s.reference(content)? {
                            Reference::Name(name, _) if name.is_empty() => None,
                            Reference::Name(name, _) => Some(name.to_owned()),
                            Reference::Graded(id, _) => Some(labels::qualified(id)),
                        })
                        .collect::<Vec<_>>()
                        .join(" · ")
                };
                [site, form.label.to_owned(), detail]
            },
        );
        view
    }
}
