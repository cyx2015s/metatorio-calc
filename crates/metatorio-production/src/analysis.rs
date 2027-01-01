//! Post-optimal analysis of a production catalogue. Only this adapter knows
//! that a signed row price can be a material value, a demand, or a budget.
mod connect;
pub use connect::Link;

use crate::Activity;
use crate::IndexKey;
use crate::balance::{
    BalanceModel, Columns, ProductionSolution, Readout, missing_directions, totals,
};
use metatorio_solver::FailureReason;
use metatorio_solver::lp::{EditSession, LpSolution};
use metatorio_solver::matrix::Row;
use metatorio_solver::matrix::{ColumnId, RowId};
use metatorio_solver::study::Study;
pub use metatorio_solver::study::{
    Frontier, FrontierOptions, FrontierPoint, Limit, LimitRows, Metric, metric_scale,
};
use metatorio_solver::{AIndexMap, AIndexSet, Error, Sparse as Flow};

pub struct Model<I: IndexKey, R: IndexKey> {
    study: Study,
    data: BalanceModel<I, R>,
    columns: Columns<I>,
    balances: AIndexMap<I, RowId>,
    targets: Vec<RowId>,
    no_providers: AIndexSet<I>,
    no_consumers: AIndexSet<I>,
}

pub struct Sensitivity<I, R> {
    pub solution: LpSolution,
    /// Marginal costs in original resource units, accounting for overlap.
    pub prices: Flow<I>,
    pub targets: Vec<f64>,
    /// One price per added constraint. Lower bounds are encoded as
    /// −usage ≤ −min. For a range, the net marginal is upper minus lower.
    pub limits: Vec<f64>,
    pub reduced: Flow<R>,
    pub dual_cost: f64,
}

impl<I: IndexKey, R: IndexKey> Model<I, R> {
    pub fn new(data: BalanceModel<I, R>) -> Result<Self, Error> {
        let built = data.assemble(|_, _| {})?;
        Ok(Self {
            study: Study::new(built.matrix, data.solver)?,
            columns: built.columns,
            balances: built.balances,
            targets: built.targets,
            no_providers: built.no_providers,
            no_consumers: built.no_consumers,
            data,
        })
    }

    pub fn data(&self) -> &BalanceModel<I, R> {
        &self.data
    }

    /// For an infeasible solve return (missing providers, missing consumers)
    /// in assembly order. These are structural hints, not a conflict set:
    /// unused alternatives can contribute and a budget alone can fail.
    pub fn into_missing_directions(self, error: &Error) -> (Vec<I>, Vec<I>) {
        missing_directions(error, self.no_providers, self.no_consumers)
    }

    pub fn size(&self) -> crate::ProblemSize {
        crate::ProblemSize {
            variables: self.study.num_columns(),
            constraints: self.study.num_rows(),
        }
    }
    /// Snapshot including penalties already installed. Use [Self::constrain_all]
    /// to bound the total paid cost alongside soft constraints in any order.
    pub fn cost(&self) -> Metric {
        self.study.cost()
    }

    fn activity_id(&self, key: &R) -> Option<ColumnId> {
        self.columns
            .activities
            .get(self.data.activities.index(key)?)
    }

    /// Visit each activity and each purchase once. This excludes disposals,
    /// even at the same port. Use [`Self::cost`] to include all objective
    /// terms. Either callback can cancel or reject a unit.
    pub fn try_metric<E>(
        &self,
        mut activity: impl FnMut(&R, Activity<'_, I, R, ()>) -> Result<f64, E>,
        mut supply: impl FnMut(&I, f64) -> Result<f64, E>,
        invalid: impl FnOnce(Error) -> E,
    ) -> Result<Metric, E> {
        let mut row = self.study.sparse_row();
        let flows = self
            .data
            .activities
            .iter()
            .zip(self.columns.activities.iter())
            .map(|(spec, id)| (id, activity(spec.key, spec)));
        let ports = self
            .data
            .sources
            .iter()
            .zip(self.columns.supplies.iter())
            .map(|((key, &price), id)| (id, supply(key, price)));
        for (column, weight) in flows.chain(ports) {
            if let Err(error) = row.add(column, weight?) {
                return Err(invalid(error));
            }
        }
        self.study.metric_from_row(row).map_err(invalid)
    }

    pub fn metric(
        &self,
        activity: impl Fn(&R, Activity<'_, I, R, ()>) -> f64,
        supply: impl Fn(&I, f64) -> f64,
    ) -> Result<Metric, Error> {
        self.try_metric(|r, s| Ok(activity(r, s)), |i, c| Ok(supply(i, c)), |e| e)
    }

    pub fn activity_row(
        &mut self,
        bound: Row,
        coefficients: impl IntoIterator<Item = (R, f64)>,
    ) -> Result<Metric, Error> {
        let mut terms = self.study.sparse_row();
        let mut seen = AIndexSet::default();
        for (n, (key, w)) in coefficients.into_iter().enumerate() {
            if n.is_multiple_of(4096) {
                metatorio_tasks::check_cancelled().map_err(Error::Str)?;
            }
            let id = self
                .activity_id(&key)
                .ok_or_else(|| Error::Str(format!("约束引用了不存在的活动 {key:?}")))?;
            if !seen.insert(id.index()) {
                return Err(Error::Other("约束重复指定活动，请先合并权重"));
            }
            terms.add(id, w)?;
        }
        let metric = self.study.metric_from_row(terms)?;
        self.study.constrain(&metric, bound, None)?;
        Ok(metric)
    }

    pub fn activities<'a>(&'a self, sol: &'a LpSolution) -> impl Iterator<Item = (&'a R, f64)> {
        let values = self
            .columns
            .activities
            .values(sol)
            .expect("foreign production point");
        self.data.activities.keys().zip(values.iter().copied())
    }

    pub fn supplies<'a>(&'a self, sol: &'a LpSolution) -> impl Iterator<Item = (&'a I, f64)> {
        let values = self
            .columns
            .supplies
            .values(sol)
            .expect("foreign production point");
        self.data.sources.keys().zip(values.iter().copied())
    }

    pub fn binding<'a>(&'a self, sol: &'a LpSolution) -> impl Iterator<Item = &'a I> {
        self.balances.iter().filter_map(|(item, &row)| {
            self.study
                .binding(row, sol)
                .expect("price and solution belong to different models")
                .then_some(item)
        })
    }

    pub fn decode(&self, sol: LpSolution) -> ProductionSolution<I, R> {
        self.read(sol, Readout::Full)
    }

    /// Project exactly the nonzero activities, in catalogue order, and
    /// their physical totals. Trades, open inputs, cost, and the LP report
    /// refer to the full model just as in [Self::decode].
    pub fn decode_support(&self, sol: LpSolution) -> ProductionSolution<I, R> {
        self.read(sol, Readout::Support)
    }

    fn read(&self, sol: LpSolution, readout: Readout) -> ProductionSolution<I, R> {
        self.columns
            .decode(sol, &self.data, readout)
            .unwrap_or_else(|error| ProductionSolution::NotSolved {
                reason: FailureReason::from(&error),
                no_provider: Vec::new(),
                no_consumer: Vec::new(),
                description: error.to_string(),
            })
    }
    /// Install observables and total cost bounds in one atomic batch.
    /// See [Study::constrain_all] for ordering and row numbering.
    pub fn constrain_all(&mut self, limits: Vec<Limit>) -> Result<Vec<LimitRows>, Error> {
        self.study.constrain_all(limits)
    }

    pub fn limit(
        &mut self,
        metric: &Metric,
        lower: bool,
        value: f64,
        penalty: Option<f64>,
    ) -> Result<(), Error> {
        let bound = if lower {
            Row::AtLeast(value)
        } else {
            Row::AtMost(value)
        };
        self.study.constrain(metric, bound, penalty)
    }

    fn pair_indices(&self, pairs: &[[R; 2]]) -> Result<Vec<[ColumnId; 2]>, Error> {
        let index = |key: &R| {
            self.activity_id(key)
                .ok_or_else(|| Error::Str(format!("互斥约束引用了不存在的活动 {key:?}")))
        };
        pairs
            .iter()
            .map(|[a, b]| Ok([index(a)?, index(b)?]))
            .collect()
    }

    pub fn select_face(
        &mut self,
        pairs: &[[R; 2]],
        session: Option<&EditSession>,
    ) -> Result<LpSolution, Error> {
        let indices = self.pair_indices(pairs)?;
        self.study.select_face(&indices, session)
    }

    pub fn frontier(
        &self,
        x: &Metric,
        y: &Metric,
        options: FrontierOptions,
        progress: impl FnMut(usize, usize),
    ) -> Result<Frontier, Error> {
        self.study.frontier(x, y, options, progress)
    }

    pub fn supported_frontier(
        &self,
        x: &Metric,
        y: &Metric,
        options: FrontierOptions,
        pairs: &[[R; 2]],
        progress: impl FnMut(usize, usize),
    ) -> Result<Frontier, Error> {
        self.study
            .supported_frontier(x, y, options, &self.pair_indices(pairs)?, progress)
    }

    pub fn solve(&self, session: Option<&EditSession>) -> Result<LpSolution, Error> {
        self.study.solve(session)
    }

    pub fn sensitivity(&self) -> Result<Sensitivity<I, R>, Error> {
        let s = self.study.sensitivity()?;
        let balances = self
            .balances
            .iter()
            .map(|(k, &id)| (k, s.price(id).unwrap()));
        let targets: Vec<_> = self
            .targets
            .iter()
            .map(|&id| s.price(id).unwrap())
            .collect();
        let demand = self
            .data
            .target
            .iter()
            .zip(&targets)
            .flat_map(|(target, &price)| {
                target
                    .coefficients
                    .iter()
                    .map(move |(key, &weight)| (key, price * weight))
            });
        let prices = totals(balances.chain(demand))?;
        let reduced = self
            .data
            .activities
            .keys()
            .zip(self.columns.activities.iter())
            .map(|(key, id)| (key.clone(), s.reduced(id).unwrap()))
            .collect();
        let (solution, limits, dual_cost) = s.into_parts();
        Ok(Sensitivity {
            solution,
            prices,
            targets,
            limits,
            reduced,
            dual_cost,
        })
    }
}

#[cfg(test)]
mod tests;
