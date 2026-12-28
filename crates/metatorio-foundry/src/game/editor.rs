//! Native parameter edits share the activity form's field declarations.
//! No catalog, serialized copy or solver is needed to validate a new order.
use super::{Document, Project};
use crate::LOADER_ID;
use ecs_app::App;
use metatorio_forms::{Change, Error, Fields};
use metatorio_games::{Capability, Editor, Provider, Selected};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

/// The callback declares a stable set of controls for this order. It borrows
/// a private draft, and must only write fields supplied by the caller. The
/// game checks the resulting order even for a third-party implementation.
pub struct Parameters;

impl Capability for Parameters {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "parameters";
    type Provider = dyn Fn(&mut Project, &mut Fields) -> Result<(), Error> + Send + Sync;
}

pub(super) fn install(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Parameters>(
            "standard",
            "混料参数",
            "调整产量、网络应力上限、混料设备及端口朝向",
            Arc::new(crate::edit_project),
        )
        .preferred(),
    );
}

impl Editor for Parameters {
    type Document = Document;
    type Change = BTreeMap<String, String>;

    fn schema(document: &Document, selected: Selected<'_, Self>) -> Result<Value, String> {
        let mut draft = document.project.clone();
        let schema = Fields::schema(|fields| (selected.provider)(&mut draft, fields))
            .map_err(|e| e.to_string())?;
        if draft != document.project {
            return Err("读取参数时不能修改工程".into());
        }
        Ok(schema)
    }

    fn edit(
        _: &Document,
        draft: &mut Project,
        selected: Selected<'_, Self>,
        change: Self::Change,
    ) -> Result<(), String> {
        if !change.is_empty() {
            let changes = change
                .into_iter()
                .map(|(id, value)| Change { id, value })
                .collect();
            Fields::edit_draft(changes, |fields| (selected.provider)(draft, fields))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
