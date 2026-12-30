//! An adapter can hand a verified program to another Rust analysis without
//! expanding the terms back to display labels or running a second compiler.
use crate::{Activity, Constraint, Failure, Model, NativeProgram, identity, revision::Revision};
use metatorio_solver::activities::Program;

#[derive(Debug)]
pub struct Compiled {
    pub(crate) model: Model,
    pub(crate) revision: String,
    pub(crate) data: ProgramData,
}

/// Units follow the same insertion order as the two index tables. There is
/// no third hash table of name -> unit, nor a duplicate set of activity IDs.
#[derive(Debug)]
pub struct ProgramData {
    pub program: Program<String, String>,
    pub row_units: Vec<String>,
    pub activity_units: Vec<String>,
}

impl ProgramData {
    pub(crate) fn catalog(
        program: Program<String, String>,
        rows: Vec<Constraint>,
        activities: Vec<Activity>,
    ) -> Self {
        Self {
            program,
            row_units: rows.into_iter().map(|r| r.unit).collect(),
            activity_units: activities.into_iter().map(|a| a.unit).collect(),
        }
    }

    pub(crate) fn native<N: NativeProgram>(
        source: &N,
        digest: Revision<'_>,
    ) -> Result<(String, Self), Failure> {
        let original = source.program();
        let mut row_units = Vec::with_capacity(original.rows().len());
        let mut activity_units = Vec::with_capacity(original.activities().len());
        let program = original
            .rekey(
                |k| {
                    let (id, unit) = source.row(k);
                    row_units.push(unit);
                    id
                },
                |k| {
                    let (id, unit) = source.activity(k);
                    activity_units.push(unit);
                    id
                },
            )
            .map_err(Failure::invalid)?;
        for (key, unit) in program.rows().keys().zip(&row_units) {
            identity("约束", key, unit)?;
        }
        for (col, unit) in program.activities().zip(&activity_units) {
            identity("活动", col.key, unit)?;
        }
        let revision = digest.verify(
            &program,
            |i, k| (k.as_str(), row_units[i].as_str()),
            |i, k| (k.as_str(), activity_units[i].as_str()),
        )?;
        Ok((
            revision,
            Self {
                program,
                row_units,
                activity_units,
            },
        ))
    }
}

impl Compiled {
    pub fn model(&self) -> &Model {
        &self.model
    }
    pub fn revision(&self) -> &str {
        &self.revision
    }
    pub fn program(&self) -> &Program<String, String> {
        &self.data.program
    }
    pub fn row_unit(&self, id: &str) -> Option<&str> {
        let index = self.data.program.rows().get_index_of(id)?;
        Some(&self.data.row_units[index])
    }
    pub fn activity_unit(&self, id: &str) -> Option<&str> {
        let index = self.data.program.activity_index(id)?;
        Some(&self.data.activity_units[index])
    }
    /// Hand the revision, definition and full sparse program to an analysis
    /// that takes ownership. No second lowering or label lookup is needed.
    pub fn into_parts(self) -> (String, Model, ProgramData) {
        (self.revision, self.model, self.data)
    }

    /// Release the matrix after analysis and retain only the metadata to
    /// accompany a row-aligned result. Used activity units are a subset of
    /// the originals and should be looked up before this call.
    pub fn into_metadata(self) -> (String, Model, Vec<String>) {
        (self.revision, self.model, self.data.row_units)
    }
}
