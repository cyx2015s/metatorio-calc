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
        (selected.provider)(doc, draft, change)
    }
}

pub fn service() -> Service {
    Service::editor::<Parameters>("规划输入", "只替换指定的工程集合或规则，保留其余设置")
}

pub fn install(app: &mut App) {
    app.provide::<Service>(service());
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
}
