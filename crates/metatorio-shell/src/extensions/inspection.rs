//! Startup-only script configuration. The only bridge from a Factorio
//! snapshot to Lua lives here. No Factorio types enter the Lua crate.

use ecs_app::App;
use metatorio_lua::inspection::{Rows, Script};
use metatorio_runtime::analysis::AnalysisScope;
use metatorio_runtime::analysis::inspection::{
    Findings, InspectionFact, Inspector, NamedInspector, PointViewV1,
};
use serde_json::json;
use std::path::Path;

pub(super) fn install(app: &mut App, path: &Path) -> Result<(), String> {
    let script = Script::load(path)?;
    app.provide::<NamedInspector>(NamedInspector {
        id: script.id.clone(),
        inspector: Box::new(Analysis(script)),
    });
    Ok(())
}

struct Analysis(Script);

impl Inspector for Analysis {
    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        let (scope, id) = match point.scope {
            AnalysisScope::Factory(id) => ("factory", id.0),
            AnalysisScope::Universe(id) => ("universe", id.0),
        };
        // Every public ID is text, including values above Lua's i64 range.
        let header = json!({
            "scope": scope, "id": id.to_string(), "candidates": point.candidates,
            "revision": point.revision.to_string(), "cost": point.cost,
        });
        let tables = [
            Rows {
                name: "mechanic",
                len: point.mechanics.len(),
                get: &|i| {
                    let row = &point.mechanics[i];
                    Ok(json!({
                        "id": row.id.0.to_string(), "column": &row.column, "amount": row.amount
                    }))
                },
            },
            Rows {
                name: "supply",
                len: point.supplies.len(),
                get: &|i| serde_json::to_value(&point.supplies[i]),
            },
        ];
        Ok(self.0.inspect(header, &tables)?.map(|result| Findings {
            title: self.0.title.clone(),
            facts: result
                .facts
                .into_iter()
                .map(|(label, value, unit)| InspectionFact { label, value, unit })
                .collect(),
            notes: result.notes,
        }))
    }
}

/// Report a rejected group on the same surface as a runtime script error.
/// The original solution and the other groups are still usable.
pub(super) struct Rejected(pub String);
impl Inspector for Rejected {
    fn inspect(&self, _: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        Err(self.0.clone())
    }
}
