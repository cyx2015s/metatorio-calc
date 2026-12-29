//! Independently installable catalog and editing services.
use crate::{
    Document, GAME,
    order::{Change, Draft},
};
use ecs_app::App;
use metatorio_games::{Capability, Editor, Provider, Selected, Service};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;

pub struct Parameters;
impl Capability for Parameters {
    const GAME: &'static str = GAME;
    const ID: &'static str = "parameters";
    type Provider = dyn Fn(&Document, &mut Draft, Change) -> Result<(), String> + Send + Sync;
}
impl Editor for Parameters {
    type Document = Document;
    type Change = Change;
    fn edit(
        doc: &Document,
        draft: &mut Draft,
        selected: Selected<'_, Self>,
        change: Change,
    ) -> Result<(), String> {
        selected.shared()(doc, draft, change)
    }
}

mod browser;
mod trade;
pub use browser::{CatalogBrowser, ItemMatch, Lookup, Matches};
pub use trade::{Action, Boundary, Trade};

/// Adopt an automatic plan by adding its new active choices. Unused manual
/// lines (in particular zero limits) remain part of the next solve.
pub struct Adopt;
impl Capability for Adopt {
    const GAME: &'static str = GAME;
    const ID: &'static str = "adopt";
    type Provider = dyn Fn(&crate::model::Running) -> bool + Send + Sync;
}
#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdoptOptions {
    #[serde(default)]
    pub allow_approximate: bool,
    #[serde(default)]
    #[schemars(schema_with = "metatorio_solver::LpSolver::available_schema")]
    pub solver: metatorio_solver::LpSolver,
    pub pricing: Option<String>,
}
impl Editor for Adopt {
    type Document = Document;
    type Change = AdoptOptions;
    fn edit(
        doc: &Document,
        draft: &mut Draft,
        selected: Selected<'_, Self>,
        options: AdoptOptions,
    ) -> Result<(), String> {
        let plan = doc.evaluate(crate::model::Solve {
            automatic: true,
            solver: options.solver,
            allow_approximate: options.allow_approximate,
            pricing: options.pricing,
            ..Default::default()
        })?;
        for run in plan.lines {
            if !run.candidate.configured && (selected.provider)(&run) {
                draft.append_line(run.candidate.line);
            }
        }
        Ok(())
    }
}

pub fn install(app: &mut App) {
    app.provide::<Service>(Service::editor::<Adopt>(
        "采纳规划",
        "自动规划并补齐缺少的活动产线，保留原配置和上限",
    ));
    app.provide::<Provider>(
        Provider::new::<Adopt>(
            "append",
            "补齐活动产线",
            "保留所有手工产线",
            Arc::new(|_| true),
        )
        .preferred(),
    );
    app.provide::<Service>(Service::editor::<Parameters>(
        "规划输入",
        "只替换指定的工程集合或规则，保留其余设置",
    ));
    app.provide::<Provider>(
        Provider::new::<Parameters>(
            "project",
            "工程参数",
            "编辑目标、外供、地点、设备和规则",
            Arc::new(|_, draft, change| {
                draft.apply(change);
                Ok(())
            }),
        )
        .preferred(),
    );
    browser::install(app);
    trade::install(app);
}
