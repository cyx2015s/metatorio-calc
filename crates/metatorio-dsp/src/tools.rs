//! Independently installable catalog and editing services.
use crate::{
    Document, GAME,
    order::{Change, Draft},
};
use ecs_app::App;
use metatorio_games::{Capability, Editor, Provider, Selected, Service};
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

/// Append the concrete choices from an existing plan. No second optimizer
/// call, provider reselection, or authorization to drop configured limits.
pub struct Adopt;
impl Capability for Adopt {
    const GAME: &'static str = GAME;
    const ID: &'static str = "adopt";
    type Provider = dyn Fn(&Document, &mut Draft, Additions) -> Result<(), String> + Send + Sync;
}
#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Additions {
    /// 手工指定的补充产线，或自动规划结果中尚未配置的活动产线。
    pub lines: Vec<crate::order::Line>,
}
impl Editor for Adopt {
    type Document = Document;
    type Change = Additions;
    fn edit(
        doc: &Document,
        draft: &mut Draft,
        selected: Selected<'_, Self>,
        change: Additions,
    ) -> Result<(), String> {
        (selected.provider)(doc, draft, change)
    }
}

/// Optional and typed: both naked solves and analyses over that solve can
/// expose the exact same user-initiated edit. The host verifies the ticket.
pub fn offer(doc: &Document, plan: &crate::model::Answer, view: &mut metatorio_games::ReportView) {
    if !plan.automatic {
        return;
    }
    let editor = match doc.games.preferred::<Adopt>() {
        Ok(Some(e)) => e,
        Ok(None) => return,
        Err(e) => {
            view.notes.push(e);
            return;
        }
    };
    let lines: Vec<_> = plan
        .lines
        .iter()
        .filter(|r| !r.candidate.configured)
        .map(|r| r.candidate.line.clone())
        .collect();
    if !lines.is_empty() {
        view.propose(
            editor,
            format!("采纳方案 · 追加 {} 条产线", lines.len()),
            &Additions { lines },
        );
    }
}

pub fn install(app: &mut App) {
    app.provide::<Service>(Service::editor::<Adopt>(
        "追加产线",
        "直接追加给定的产线。自动规划结果可直接采纳，原配置和上限保持不变。",
    ));
    app.provide::<Provider>(
        Provider::new::<Adopt>(
            "append",
            "补齐活动产线",
            "保留所有手工产线",
            Arc::new(|_, draft, change| {
                for line in change.lines {
                    draft.append_line(line);
                }
                Ok(())
            }),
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
