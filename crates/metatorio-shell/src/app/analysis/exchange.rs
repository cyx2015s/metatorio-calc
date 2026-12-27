//! Read-only boundary between an installed loader and a Factorio solve.
//! Both sides own their resource identities. A name alone never connects them.
use super::{
    AppState, Running, ensure_context_for_project_offlock,
    offline::{Project, Receipt},
    with_runtime,
};
use crate::{
    activities::{Model, loaders::Loaders},
    extensions::Extensions,
};
use metatorio_runtime::{
    AppMessage, EditGuard, FactoryAction, FactoryId, ProjectId, SolveAction, SolveSnapshot,
    analysis::exchange::{self, Port, Report},
};
use serde::Serialize;
use std::path::Path;

crate::activities::json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug,schemars::JsonSchema)]
    #[serde(rename="FactoryExchangeInput")]
    pub struct Input {
        pub loader: String,
        /// The original document. The caller cannot supply a solution.
        pub json: String,
        pub ports: Vec<Port>,
        pub expected_revision: Option<String>,
        pub allow_approximate: bool,
    }
}

impl Input {
    pub fn parse(
        loader: String,
        json: String,
        ports: &str,
        expected_revision: Option<String>,
        allow_approximate: bool,
    ) -> Result<Self, String> {
        Ok(Self {
            loader,
            json,
            ports: parse_ports(ports)?,
            expected_revision,
            allow_approximate,
        })
    }
}

/// File import is separate from dispatch, so an editor can show the user
/// exactly which associations it decoded before starting an analysis.
pub fn parse_ports(text: &str) -> Result<Vec<Port>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let ports: Vec<Port> = serde_json::from_str(text).map_err(|e| format!("交换端口无效，{e}"))?;
    if ports.is_empty() {
        return Err("请至少关联一个交换端口".into());
    }
    for port in &ports {
        port.expected_unit().map_err(|e| e.to_string())?;
    }
    Ok(ports)
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "FactoryExchangeOutput")]
pub struct Output {
    pub loader: String,
    pub context_id: String,
    /// The complete compiled activity version, before any paging.
    pub revision: String,
    pub model: Model,
    /// Row units in report.rows order. No guesswork based on ID text.
    pub row_units: Vec<String>,
    /// Usage units in report.activities order, including fractional loads.
    pub activity_units: Vec<String>,
    pub report: Report,
}

fn run(snapshot: &SolveSnapshot, loaders: &Loaders, input: Input) -> Result<Output, String> {
    let Input {
        loader,
        json,
        ports,
        expected_revision,
        allow_approximate,
    } = input;
    let compiled = loaders
        .compile(
            &loader,
            json,
            expected_revision.as_deref(),
            allow_approximate,
        )
        .map_err(|e| e.to_string())?;
    if compiled.model().cost_unit != "factory-cost" {
        return Err(format!(
            "联合试算需要 factory-cost 成本单位，模型使用 {}",
            compiled.model().cost_unit
        ));
    }
    for port in &ports {
        let expected = port.expected_unit().map_err(|e| e.to_string())?;
        let unit = compiled
            .row_unit(&port.row)
            .ok_or_else(|| format!("未知活动行 {}", port.row))?;
        if unit != expected {
            return Err(format!(
                "端口 {} 使用 {unit}，工厂需要 {expected}，请在加载器中显式换算",
                port.row
            ));
        }
    }
    let report =
        exchange::solve(snapshot, compiled.program(), &ports).map_err(|e| e.to_string())?;
    let activity_units = report
        .activities
        .iter()
        .map(|a| {
            compiled
                .activity_unit(&a.id)
                .map(str::to_owned)
                .ok_or_else(|| format!("求解结果中出现未知活动 {}", a.id))
        })
        .collect::<Result<_, _>>()?;
    let (revision, model, row_units) = compiled.into_metadata();
    Ok(Output {
        loader,
        revision,
        context_id: snapshot.resolved_context_id.clone(),
        model,
        row_units,
        activity_units,
        report,
    })
}

/// No registry, settings, project paths or service are opened by the CLI.
pub fn offline(
    project_path: &Path,
    dump_path: &Path,
    project: Option<u64>,
    factory: Option<u64>,
    input: Input,
) -> Result<Receipt<Output>, String> {
    use metatorio_runtime::analysis::AnalysisScope;
    let scope = factory.map(|id| AnalysisScope::Factory(FactoryId(id)));
    let project = Project::read(project_path, dump_path, project, scope)?;
    let AnalysisScope::Factory(factory) = project.scope else {
        unreachable!()
    };
    let snapshot = project
        .runtime
        .solve_snapshot_inputs(project.id, factory)
        .map_err(|e| e.to_string())?;
    let output = run(&snapshot, &Extensions::for_loader(&input.loader)?, input)?;
    Ok(project.receipt(output))
}

/// Enter the same cancellation queue as the standalone model and frontier.
/// Re-check both the editor that selected the factory and the running job.
pub async fn analyze(
    state: &AppState,
    run_id: String,
    project: ProjectId,
    factory: FactoryId,
    input: Input,
    expected: Option<EditGuard>,
) -> Result<Output, String> {
    let loaders = state.activity_request(&input.loader)?;
    let running = Running::begin(state, &run_id)?;
    ensure_context_for_project_offlock(state, project).await?;
    let task = with_runtime(state, |runtime| {
        if let Some(guard) = expected {
            runtime
                .check_edit(
                    &guard,
                    &AppMessage::Factory {
                        project,
                        factory,
                        action: FactoryAction::Solve(SolveAction::Recompute),
                    },
                )
                .map_err(|e| e.to_string())?;
        }
        runtime
            .factory_task(project, factory)
            .map_err(|e| e.to_string())
    })?;
    let token = running.token.clone();
    let (snapshot, result) = tokio::task::spawn_blocking(move || {
        let snapshot = task.resolve().map_err(|e| e.to_string())?;
        let output = token.scope(|| run(&snapshot, &loaders, input));
        Ok::<_, String>((snapshot, output))
    })
    .await
    .map_err(|e| format!("联合试算线程异常，{e}"))??;
    if running.token.is_cancelled() {
        return Err("联合试算已取消".into());
    }
    if !with_runtime(state, |runtime| Ok(snapshot.current(runtime)))? {
        return Err("工厂、项目或游戏数据已变化，已丢弃过期试算".into());
    }
    result
}
