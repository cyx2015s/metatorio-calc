//! Compile through the selected reader exactly once. Reader revision,
//! problem revision, units and approximation consent have different roles.
use super::{Document, Selection};
use crate::{Model, ProgramData};
use metatorio_games::Writable;
use metatorio_insights::{Named, Report};
use metatorio_solver::LpSolver;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Options {
    #[serde(default)]
    #[schemars(title = "求解器", schema_with = "LpSolver::available_schema")]
    pub solver: LpSolver,
    #[serde(default)]
    #[schemars(title = "允许估算")]
    pub allow_approximate: bool,
    /// 只分析与预览一致的活动目录。留空会重新编译当前工程。
    pub revision: Option<String>,
}

#[derive(Serialize)]
pub struct Basis {
    pub reader: Selection,
    pub revision: String,
    pub definition: Model,
}

pub type Marginals =
    metatorio_insights::Marginals<Document, Options, Report<String, String, Basis>>;

pub fn install(app: &mut ecs_app::App) {
    Marginals::install(app, prices);
}

/// Prepare the exact reader identity and approved finite model for a
/// [Marginals] provider, including decisions absent from a sparse solution.
pub fn compile(document: &Document, input: &Options) -> Result<(Basis, ProgramData), String> {
    let (revision, definition, data) = document
        .compile(input.revision.as_deref(), input.allow_approximate)?
        .into_parts();
    Ok((
        Basis {
            reader: document.selection(),
            revision,
            definition,
        },
        data,
    ))
}

fn prices(document: &Document, input: Options) -> Result<Report<String, String, Basis>, String> {
    let (basis, data) = compile(document, &input)?;
    let bind = |units: Vec<String>| {
        let mut units = units.into_iter();
        move |key: String| {
            Ok(Named::new(
                key.clone(),
                key,
                units.next().ok_or("活动目录缺少计量单位")?,
            ))
        }
    };
    let mut report = metatorio_insights::analyze(
        data.program,
        input.solver,
        basis,
        bind(data.row_units),
        bind(data.activity_units),
    )
    .map_err(|e| e.to_string())?;
    report.notes.push(format!(
        "成本单位为 {}。",
        report.model.definition.cost_unit
    ));
    report
        .notes
        .extend(report.model.definition.assumptions.iter().cloned());
    Ok(report)
}
