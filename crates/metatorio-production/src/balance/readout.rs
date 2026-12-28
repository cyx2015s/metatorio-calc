//! Calculate physical totals before any purchases or sales. Keep only the
//! original ID order and references into the frozen LP where possible.
use super::{FlowSpec, ProductionSolution, project};
use metatorio_solver::matrix::{ColumnRange, Matrix, Parameters, RowId, RowReadout, SparseRow};
use metatorio_solver::{AIndexMap, EditSession, Error, IndexKey, LpSolver, Sparse};

pub(super) enum Output {
    Zero,
    Stored(RowId),
    // Simple, unit-weight target. Its row is submitted after the ordinary balances.
    Target(usize),
    // Indicators, loose inputs and individual members of weighted targets
    // cannot be recovered reliably by inverting a submitted equation.
    Other(SparseRow),
}

/// Normally the original material keys can move directly from the LP
/// builder into their result order. Only first appearances with zero
/// coefficient precede their LP rows (or have no corresponding row).
pub(super) fn insert_zeros<I: IndexKey>(
    outputs: &mut Vec<(I, Output)>,
    zeros: AIndexMap<&I, usize>,
) {
    let mut ordered =
        AIndexMap::with_capacity_and_hasher(outputs.len() + zeros.len(), Default::default());
    let mut zeros = zeros.into_iter().peekable();
    for (i, (key, output)) in outputs.drain(..).enumerate() {
        while let Some((key, _)) = zeros.next_if(|&(_, before)| before == i) {
            ordered.insert(key.clone(), Output::Zero);
        }
        // A later nonzero replaces the observation but keeps its position.
        ordered.insert(key, output);
    }
    ordered.extend(zeros.map(|(k, _)| (k.clone(), Output::Zero)));
    outputs.extend(ordered);
}

/// Immutable matrix and result mapping for repeated target edits.
#[derive(Debug)]
pub struct PreparedTargets<I: IndexKey, R: IndexKey> {
    parameters: Parameters,
    flow_vars: ColumnRange,
    activities: Vec<R>,
    totals: Vec<(I, RowReadout)>,
}

impl<I: IndexKey, R: IndexKey> PreparedTargets<I, R> {
    pub(super) fn new(
        matrix: Matrix,
        targets: Vec<RowId>,
        solver: LpSolver,
        flow_vars: ColumnRange,
        flows: AIndexMap<R, FlowSpec<I>>,
        outputs: Vec<(I, Output)>,
    ) -> Result<Self, Error> {
        let mut totals = Vec::with_capacity(outputs.len());
        for (key, output) in outputs {
            let readout = match output {
                Output::Zero => matrix.readout_from_row(matrix.sparse_row())?,
                Output::Stored(row) => matrix.readout(row)?,
                Output::Target(index) => matrix.readout(targets[index])?,
                Output::Other(row) => matrix.readout_from_row(row)?,
            };
            totals.push((key, readout));
        }
        // An in-place collect is allowed to keep the original, much wider
        // (key, FlowSpec) allocation. Reserve space for only the IDs.
        let mut activities = Vec::with_capacity(flows.len());
        activities.extend(flows.into_keys());
        Ok(Self {
            parameters: matrix.parameters(solver, targets)?,
            flow_vars,
            activities,
            totals,
        })
    }

    pub(super) fn solve(
        &self,
        targets: &[f64],
        session: Option<&EditSession>,
    ) -> Result<ProductionSolution<I, R>, Error> {
        let point = self.parameters.solve(targets, session)?;
        project(point, self.flow_vars, self.activities.iter(), |point, _| {
            let mut values =
                Sparse::with_capacity_and_hasher(self.totals.len(), Default::default());
            for (key, readout) in &self.totals {
                let value = self
                    .parameters
                    .contribution(readout, self.flow_vars, point)?;
                values.insert(key.clone(), value);
            }
            Ok(values)
        })
    }

    /// A miss asks the application to rebuild for full diagnostics.
    pub fn resolve(
        &self,
        targets: &[f64],
        session: &EditSession,
    ) -> Option<ProductionSolution<I, R>> {
        self.solve(targets, Some(session)).ok()
    }
}
