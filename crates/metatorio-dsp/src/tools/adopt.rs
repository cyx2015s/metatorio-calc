use crate::{
    Document, GAME,
    order::{Draft, Line},
    report::plan_editor,
};
use ecs_app::App;
use metatorio_games::{Capability, Editor, Provider, Selected, Service};
use std::sync::Arc;

/// Append concrete choices without rerunning the optimizer or dropping
/// limits on configured production lines.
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
    pub lines: Vec<Line>,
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

pub fn service() -> Service {
    plan_editor::<Adopt>(
        "追加产线",
        "直接追加给定的产线。自动规划结果可直接采纳，原配置和上限保持不变。",
        |_, plan, _| {
            if !plan.automatic {
                return Ok(None);
            }
            let lines: Vec<_> = plan
                .lines
                .iter()
                .filter(|r| !r.candidate.configured)
                .map(|r| r.candidate.line.clone())
                .collect();
            Ok((!lines.is_empty()).then(|| {
                (
                    format!("采纳方案 · 追加 {} 条产线", lines.len()),
                    Additions { lines },
                )
            }))
        },
    )
}

pub fn install(app: &mut App) {
    app.provide::<Service>(service());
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
}
