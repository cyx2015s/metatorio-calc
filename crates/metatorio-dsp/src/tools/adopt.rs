use crate::{
    Document, GAME,
    order::{Draft, RecordedLine},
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
    /// 原方案依赖的已有产线及其上限。无已有产线时传空列表。
    pub configured: Vec<RecordedLine>,
    /// 自动规划结果中尚未配置的活动产线，包含原方案的物理回放数据。
    pub lines: Vec<RecordedLine>,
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
        doc.verify_configured(&change.configured)?;
        (selected.provider)(doc, draft, change)
    }
}

pub fn service() -> Service {
    plan_editor::<Adopt>(
        "追加产线",
        "核对原方案的设备、端口和容量后追加产线，保留原配置和上限。手工指定产线请编辑规划输入。",
        |doc, plan, _| {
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
                    Additions {
                        configured: doc.configured_lines(),
                        lines,
                    },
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
                    draft.append_recorded(line);
                }
                Ok(())
            }),
        )
        .preferred(),
    );
}
