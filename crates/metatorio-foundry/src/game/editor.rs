//! Native parameter edits share the activity form's field declarations.
//! No catalog, serialized copy or solver is needed to validate a new order.
use super::{Document, Project};
use crate::LOADER_ID;
use ecs_app::App;
use metatorio_activity_io::{
    Failure,
    editor::{Change, Field, FieldKind, Fields},
};
use metatorio_games::{Capability, Editor, Provider};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, sync::Arc};

/// The callback declares a stable set of controls for this order. It borrows
/// a private draft, and must only write fields supplied by the caller. The
/// game checks the resulting order even for a third-party implementation.
pub struct Parameters;

impl Capability for Parameters {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "parameters";
    type Provider = dyn Fn(&mut Project, &mut Fields) -> Result<(), Failure> + Send + Sync;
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

fn resolve(
    project: &mut Project,
    declare: &<Parameters as Capability>::Provider,
    changes: BTreeMap<String, String>,
) -> Result<Vec<Field>, String> {
    let changes = changes
        .into_iter()
        .map(|(id, value)| Change { id, value })
        .collect();
    Fields::resolve(changes, |fields| declare(project, fields))
        .map(|(fields, ())| fields)
        .map_err(|e| e.to_string())
}

impl Editor for Parameters {
    type Document = Document;
    type Change = BTreeMap<String, String>;

    fn schema(document: &Document, provider: &Self::Provider) -> Result<Value, String> {
        let mut draft = document.project.clone();
        let fields = resolve(&mut draft, provider, BTreeMap::new())?;
        if draft != document.project {
            return Err("读取参数时不能修改工程".into());
        }
        let mut properties = Map::new();
        for field in fields {
            let mut property = json!({
                "type": "string", "title": field.label, "default": field.value
            });
            match field.kind {
                FieldKind::Number { unit } if !unit.is_empty() => {
                    property["title"] = json!(format!("{}（{unit}）", field.label));
                }
                FieldKind::Number { .. } => {}
                FieldKind::Choice { options } => {
                    let choices = options
                        .into_iter()
                        .map(|o| json!({ "const": o.value, "title": o.label }))
                        .collect();
                    property["oneOf"] = Value::Array(choices);
                }
            }
            properties.insert(field.id, property);
        }
        Ok(json!({ "type": "object", "additionalProperties": false, "properties": properties }))
    }

    fn edit(
        document: &Document,
        provider: &Self::Provider,
        change: Self::Change,
    ) -> Result<Option<Document>, String> {
        if change.is_empty() {
            return Ok(None);
        }
        let mut project = document.project.clone();
        resolve(&mut project, provider, change)?;
        // Geometry is part of the native order even when it changes no LP terms.
        if project == document.project {
            return Ok(None);
        }
        project.validate_order()?;
        Ok(Some(Document {
            project,
            #[cfg(feature = "highs")]
            candidates: document.candidates.clone(),
        }))
    }
}
