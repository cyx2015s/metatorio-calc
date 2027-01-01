//! Portable exchange of finite, continuous production problems. A game adapter
//! can export the same sparse columns that it uses locally. Consumers need
//! neither its game data nor any executable part of the adapter.

use metatorio_production::IndexKey;
use metatorio_production::{Program, Row};
use metatorio_solver::{LpSolver, lp_model::ResolutionError};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::value::RawValue;

mod compiled;
pub use compiled::{Compiled, ProgramData};
pub mod editor;
#[cfg(feature = "game")]
pub mod game;
#[cfg(feature = "host")]
pub mod host;
#[cfg(feature = "game")]
pub mod installation;
pub use metatorio_json::{json_record, json_string_enum, parse_number};
pub mod loaders;
mod presentation;
pub mod project;
mod revision;
pub use presentation::{Evaluated, Evaluation, NativeExport, NativeProgram, NativeRequest};
#[cfg(test)]
mod tests;

pub enum Mode<'a> {
    Preview,
    Full(Option<&'a str>),
    ColumnGeneration,
}

json_string_enum! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug, PartialEq)]
    #[serde(rename = "ActivityFidelity")]
    pub enum Fidelity {
        Exact,
        Approximate,
        Unsupported,
    }
}

json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug)]
    #[serde(rename = "ActivityModel")]
    pub struct Model {
        pub id: String,
        pub cost_unit: String,
        pub fidelity: Fidelity,
        pub assumptions: Vec<String>,
    }
}

// A nonzero JSON number such as 1e-400 normally deserializes to zero.
// Check the literal before a requirement or coefficient can disappear.
fn number<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    parse_number(<&RawValue>::deserialize(d)?.get()).map_err(D::Error::custom)
}

// Keep the wire format local while matching the solver's actual enum.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Deserialize, Serialize)]
#[serde(remote = "Row", rename_all = "kebab-case")]
#[serde(rename = "ActivityBound")]
enum Bound {
    Equal(
        #[cfg_attr(feature = "specta", specta(type = f64))]
        #[serde(deserialize_with = "number")]
        f64,
    ),
    AtLeast(
        #[cfg_attr(feature = "specta", specta(type = f64))]
        #[serde(deserialize_with = "number")]
        f64,
    ),
    AtMost(
        #[cfg_attr(feature = "specta", specta(type = f64))]
        #[serde(deserialize_with = "number")]
        f64,
    ),
}

json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug)]
    #[serde(rename = "ActivityConstraint")]
    pub struct Constraint {
        pub id: String,
        pub unit: String,
        #[cfg_attr(feature = "specta", specta(type = Bound))]
        #[serde(with = "Bound")]
        pub bound: Row,
    }
}

json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug)]
    #[serde(rename = "ActivityTerm")]
    pub struct Term {
        pub row: String,
        #[cfg_attr(feature = "specta", specta(type = f64))]
        #[serde(deserialize_with = "number")]
        pub rate: f64,
    }
}

json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug)]
    #[serde(rename = "ActivityColumn")]
    pub struct Activity {
        pub id: String,
        pub unit: String,
        #[cfg_attr(feature = "specta", specta(type = f64))]
        #[serde(deserialize_with = "number")]
        pub cost: f64,
        pub terms: Vec<Term>,
    }
}

json_record! {
    /// A replayable problem, independent of the game's editable project and of
    /// any particular solution. Version 1 uses caller-provided stable string keys.
    #[derive(Debug)]
    pub struct Catalog {
        version: u32,
        model: Model,
        rows: Vec<Constraint>,
        activities: Vec<Activity>,
    }
}

impl Catalog {
    /// Assemble a version 1 exchange document in memory. This does not
    /// certify the columns. Pass it to Evaluation for the same checks as
    /// a file supplied by an external application.
    pub fn new(model: Model, rows: Vec<Constraint>, activities: Vec<Activity>) -> Self {
        Self {
            version: 1,
            model,
            rows,
            activities,
        }
    }

    /// Label native keys with (stable ID, unit). Each key is mapped once. A
    /// collision within either namespace would merge physical quantities on
    /// replay, so reject the export even when the columns happen to be equal.
    pub fn from_program<I: IndexKey, A: IndexKey>(
        program: &Program<I, A>,
        model: Model,
        row: impl Fn(&I) -> (String, String),
        activity: impl Fn(&A) -> (String, String),
    ) -> Result<Self, String> {
        model.validate().map_err(|e| e.message)?;
        let (rows, activities) =
            presentation::catalog_parts(program, |_, k| row(k), |_, k| activity(k))
                .map_err(|e| e.message)?;
        Ok(Self::new(model, rows, activities))
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "ActivityReport")]
pub struct Report {
    version: u32,
    revision: String,
    model: Model,
    #[serde(flatten)]
    outcome: Outcome,
}

/// A borrowed version 1 exchange file. Save exactly the preview the user
/// saw, with all candidates, without running the adapter a second time.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Serialize)]
pub struct FrozenCatalog<'a> {
    version: u32,
    model: &'a Model,
    rows: &'a [Constraint],
    activities: &'a [Activity],
}

impl Report {
    /// A sparse solution omits unused alternatives. It can never be
    /// substituted for a full model, even at the same operating point.
    pub fn frozen_catalog(&self) -> Option<FrozenCatalog<'_>> {
        let Outcome::Preview {
            rows, activities, ..
        } = &self.outcome
        else {
            return None;
        };
        Some(FrozenCatalog {
            version: self.version,
            model: &self.model,
            rows,
            activities,
        })
    }

    /// Consume a completed report, e.g. to page long row and activity lists
    /// before serialization without cloning the complete sparse model.
    pub fn into_parts(self) -> (u32, Model, Outcome) {
        (self.version, self.model, self.outcome)
    }

    /// Identifies the compiled model, including unused alternatives,
    /// units and assumptions. Geometry and source files are not part of the LP.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn model(&self) -> &Model {
        &self.model
    }

    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    pub fn export(&self) -> Option<&NativeExport> {
        match &self.outcome {
            Outcome::Solved { export, .. } => export.as_ref(),
            Outcome::Preview { .. } => None,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
#[serde(rename = "ActivityOutcome")]
pub enum Outcome {
    Preview {
        // Available full backends in this build, default first.
        available_solvers: Vec<LpSolver>,
        rows: Vec<Constraint>,
        activities: Vec<Activity>,
    },
    Solved {
        solver: LpSolver,
        method: &'static str,
        cost: f64,
        max_violation: f64,
        submitted: usize,
        pricing_passes: usize,
        rows: Vec<Balance>,
        activities: Vec<Usage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        export: Option<NativeExport>,
    },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "ActivityBalance")]
pub struct Balance {
    #[serde(flatten)]
    pub constraint: Constraint,
    pub total: f64,
    /// Signed distance from the declared RHS. A slack row can have a
    /// nonzero residual and zero violation.
    pub residual: f64,
    pub violation: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "ActivityUsage")]
pub struct Usage {
    pub id: String,
    pub unit: String,
    pub amount: f64,
    pub unit_cost: f64,
    pub cost: f64,
}

#[derive(Debug, Serialize)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<Box<Model>>,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)?;
        if let Some(model) = &self.model
            && model.fidelity == Fidelity::Unsupported
        {
            for reason in &model.assumptions {
                write!(f, "\n{reason}")?;
            }
        }
        Ok(())
    }
}

impl Failure {
    /// A loader can report a parse or version error before a model exists.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            model: None,
        }
    }

    /// A well-formed document that fails the loader's model checks.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid-model", message)
    }

    /// Map a native generator error to the same status as a full LP.
    pub fn solve(error: ResolutionError) -> Self {
        let code = match error {
            ResolutionError::Infeasible => "infeasible",
            ResolutionError::Unbounded => "unbounded",
            ResolutionError::UnsupportedModel(_) => "unsupported-model",
            _ => "solve-failed",
        };
        Self::new(code, error.to_string())
    }
}

/// Compile once per request. In particular, a preview enumerates the
/// builder's combined terms, not a separate interpretation of the input.
pub fn evaluate(
    json: impl AsRef<str>,
    mode: Mode<'_>,
    allow_approximate: bool,
) -> Result<Report, Failure> {
    evaluate_with(
        json,
        Evaluation::new(mode).allow_approximate(allow_approximate),
        parse_catalog,
    )?
    .report()
}

fn parse_catalog(input: &str) -> Result<Catalog, Failure> {
    serde_json::from_str(input).map_err(|e| Failure::new("invalid-json", e.to_string()))
}

fn check_cancelled() -> Result<(), Failure> {
    metatorio_tasks::check_cancelled().map_err(|e| Failure::new("cancelled", e))
}

// A loader owns decoding and native rules only. Authorization, version
// checks, solving, postsolve and reporting are shared by every entry point.
fn evaluate_with<'r>(
    input: impl AsRef<str>,
    evaluation: Evaluation<'r>,
    load: impl FnOnce(&str) -> Result<Catalog, Failure>,
) -> Result<Evaluated<'r>, Failure> {
    check_cancelled()?;
    let text = input.as_ref();
    let loaded = load(text.strip_prefix('\u{feff}').unwrap_or(text));
    // Release an owned CLI input before building the compressed program.
    drop(input);
    check_cancelled()?;
    evaluation.bind().catalog(loaded?)
}

fn identity(kind: &str, id: &str, unit: &str) -> Result<(), Failure> {
    if [id, unit]
        .iter()
        .any(|s| s.is_empty() || s.trim() != *s || s.contains(char::is_control))
    {
        return Err(Failure::invalid(format!(
            "{kind} {id:?} 需要非空 ID 和单位，不能含控制字符或首尾空白"
        )));
    }
    Ok(())
}

impl Model {
    fn validate(&self) -> Result<(), Failure> {
        identity("模型", &self.id, &self.cost_unit)?;
        if self.assumptions.iter().any(|s| s.trim().is_empty())
            || self.fidelity != Fidelity::Exact && self.assumptions.is_empty()
        {
            return Err(Failure::invalid(
                "假设不能为空白，近似或不支持的模型必须说明原因",
            ));
        }
        Ok(())
    }
}
