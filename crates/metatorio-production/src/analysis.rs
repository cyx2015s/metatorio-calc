//! Post-optimal analysis of a production catalogue. Only this adapter knows
//! that a signed row price can be a material value, a demand, or a budget.
use crate::balance::{BalanceModel, FlowSpec, ProductionSolution, decode_solution};
use metatorio_solver::lp::{EditSession, LpSolution};
use metatorio_solver::matrix::Row;
use metatorio_solver::matrix::{ColumnId, RowId};
use metatorio_solver::study::Study;
pub use metatorio_solver::study::{Frontier, FrontierOptions, FrontierPoint, Metric, metric_scale};
use metatorio_solver::{AIndexMap, AIndexSet, Error, IndexKey, Sparse as Flow};

pub struct Model<I: IndexKey, R: IndexKey> {
    study: Study,
    data: BalanceModel<I, R>,
    activities: AIndexMap<R, ColumnId>,
    supplies: AIndexMap<I, ColumnId>,
    balances: AIndexMap<I, RowId>,
    targets: Vec<RowId>,
}

pub struct Sensitivity<I, R> {
    pub solution: LpSolution,
    /// Marginal costs in original resource units, accounting for overlap.
    pub prices: Flow<I>,
    pub targets: Vec<f64>,
    pub limits: Vec<f64>,
    pub reduced: Flow<R>,
    pub dual_cost: f64,
}

impl<I: IndexKey, R: IndexKey> Model<I, R> {
    pub fn new(data: BalanceModel<I, R>) -> Result<Self, Error> {
        if data.target.is_empty() {
            return Err(Error::Other("没有目标物品"));
        }
        let built = data.assemble(|_, _| {})?;
        Ok(Self {
            study: Study::new(built.matrix, data.solver)?,
            activities: built.flow_vars,
            supplies: built.source_vars,
            balances: built.balances,
            targets: built.targets,
            data,
        })
    }

    pub fn data(&self) -> &BalanceModel<I, R> {
        &self.data
    }
    pub fn size(&self) -> crate::ProblemSize {
        crate::ProblemSize {
            variables: self.study.num_columns(),
            constraints: self.study.num_rows(),
        }
    }
    pub fn cost(&self) -> Metric {
        self.study.cost()
    }

    /// Both kinds of columns are visited exactly once. The callback can
    /// cancel or reject an unknown unit before publishing a partial metric.
    pub fn try_metric<E>(
        &self,
        mut activity: impl FnMut(&R, &FlowSpec<I>) -> Result<f64, E>,
        mut supply: impl FnMut(&I, f64) -> Result<f64, E>,
        invalid: impl FnOnce(Error) -> E,
    ) -> Result<Metric, E> {
        let mut terms = Vec::new();
        for (r, &id) in &self.activities {
            let c = activity(r, &self.data.flows[r])?;
            if c != 0. {
                terms.push((id, c));
            }
        }
        for (item, &id) in &self.supplies {
            let c = supply(item, self.data.sources[item])?;
            if c != 0. {
                terms.push((id, c));
            }
        }
        self.study.metric(terms).map_err(invalid)
    }

    pub fn metric(
        &self,
        activity: impl Fn(&R, &FlowSpec<I>) -> f64,
        supply: impl Fn(&I, f64) -> f64,
    ) -> Result<Metric, Error> {
        self.try_metric(|r, s| Ok(activity(r, s)), |i, c| Ok(supply(i, c)), |e| e)
    }

    pub fn activity_row(
        &mut self,
        bound: Row,
        coefficients: impl IntoIterator<Item = (R, f64)>,
    ) -> Result<Metric, Error> {
        let mut terms = Vec::new();
        let mut seen = AIndexSet::default();
        for (n, (key, w)) in coefficients.into_iter().enumerate() {
            if n.is_multiple_of(4096) {
                metatorio_solver::control::check_cancelled().map_err(Error::Str)?;
            }
            let &id = self
                .activities
                .get(&key)
                .ok_or_else(|| Error::Str(format!("约束引用了不存在的活动 {key:?}")))?;
            if !seen.insert(id) {
                return Err(Error::Other("约束重复指定活动，请先合并权重"));
            }
            terms.push((id, w));
        }
        let metric = self.study.metric(terms)?;
        self.study.constrain(&metric, bound, None)?;
        Ok(metric)
    }

    pub fn activities<'a>(&'a self, sol: &'a LpSolution) -> impl Iterator<Item = (&'a R, f64)> {
        self.activities.iter().map(|(r, &v)| (r, sol.value(v)))
    }

    pub fn supplies<'a>(&'a self, sol: &'a LpSolution) -> impl Iterator<Item = (&'a I, f64)> {
        self.supplies.iter().map(|(r, &v)| (r, sol.value(v)))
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
        decode_solution(sol, &self.activities, &self.data.flows)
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
            self.activities
                .get(key)
                .copied()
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
        let mut prices: Flow<I> = self
            .balances
            .iter()
            .map(|(k, &id)| (k.clone(), s.price(id).unwrap()))
            .collect();
        let targets: Vec<_> = self
            .targets
            .iter()
            .map(|&id| s.price(id).unwrap())
            .collect();
        for (target, &price) in self.data.target.iter().zip(&targets) {
            for (item, &weight) in &target.coefficients {
                *prices.entry(item.clone()).or_default() += price * weight;
            }
        }
        let reduced = self
            .activities
            .iter()
            .map(|(key, &id)| (key.clone(), s.reduced(id).unwrap()))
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
