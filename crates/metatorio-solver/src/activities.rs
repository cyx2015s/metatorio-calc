//! A finite set of non-negative, continuous activities in native game units.
//!
//! Games own the row and activity keys, units, admissibility decisions and
//! assumptions. There are no implicit imports, sinks or unpriced constraints.
//! An import is an ordinary activity. One frozen sparse column supplies the
//! preview, net dependencies, full LP, and both phases of delayed pricing.
//!
//! A net column cannot establish startup inventory, integer feasibility or
//! scheduling. Keep those requirements in the adapter, outside this model.

use crate::lp::{ParsedRow, PreparedLp};
use crate::lp_model::{ResolutionError as Error, variable};
use crate::numerics::Sum;
use crate::{AIndexMap, AIndexSet, Flow, ItemIdent, LpSolver};
#[cfg(feature = "highs")]
use crate::{FlowSpec, SolverData};
use std::sync::Arc;

#[cfg(feature = "highs")]
mod generation;
#[cfg(feature = "highs")]
pub use generation::GenerationLimits;
mod reduction;
mod units;

/// Bounds apply to the weighted sum of the declared coefficients in this row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Row {
    Equal(f64),
    AtLeast(f64),
    AtMost(f64),
}

/// Artificial-variable minimisation assigns *zero* cost to all real activities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Feasibility,
    Cost,
}

impl Row {
    /// The declared right-hand side in native units.
    pub fn rhs(self) -> f64 {
        match self {
            Self::Equal(v) | Self::AtLeast(v) | Self::AtMost(v) => v,
        }
    }

    /// Distance from a finite total to the permitted interval, in native units.
    pub fn violation(self, actual: f64) -> f64 {
        match self {
            Self::Equal(v) => (actual - v).abs(),
            Self::AtLeast(v) => (v - actual).max(0.),
            Self::AtMost(v) => (actual - v).max(0.),
        }
    }

    fn accepts(self, total: f64, volume: f64) -> bool {
        // A relative tolerance on total circulation can hide a missing input
        // between two huge opposing flows. The gross volume earns only a
        // roundoff allowance. A tiny flow cannot disappear into a unit floor.
        let scale = if self.rhs() == 0. {
            volume
        } else {
            self.rhs().abs()
        }
        .min(1.);
        total.is_finite()
            && volume.is_finite()
            && self.violation(total) <= 1e-7 * scale + 32. * f64::EPSILON * volume
    }
}

/// Only the builder can mutate a program. A failed insertion leaves no
/// activity ID or partially compiled terms in the published columns.
pub struct Builder<I, A> {
    rows: AIndexMap<I, Row>,
    keys: AIndexSet<A>,
    costs: Vec<f64>,
    columns: Columns,
    scratch: AIndexMap<usize, Sum>,
}

impl<I: ItemIdent, A: ItemIdent> Default for Builder<I, A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<I: ItemIdent, A: ItemIdent> Builder<I, A> {
    pub fn new() -> Self {
        Self {
            rows: AIndexMap::default(),
            keys: AIndexSet::default(),
            columns: Columns::empty(),
            costs: Vec::new(),
            scratch: AIndexMap::default(),
        }
    }

    pub fn row(&mut self, key: I, bound: Row) -> Result<(), String> {
        if !bound.rhs().is_finite() {
            return Err(format!("non-finite bound for row {key:?}"));
        }
        if self.rows.contains_key(&key) {
            return Err(format!("duplicate row {key:?}"));
        }
        self.rows.insert(key, bound);
        Ok(())
    }

    /// Repeated contributions to one row are added in input order. Only
    /// exact zeros are removed. No per-column hash table survives compilation.
    pub fn activity(
        &mut self,
        key: A,
        cost: f64,
        terms: impl IntoIterator<Item = (I, f64)>,
    ) -> Result<(), String> {
        if !cost.is_finite() {
            return Err(format!("non-finite cost for activity {key:?}"));
        }
        if self.keys.contains(&key) {
            return Err(format!("duplicate activity {key:?}"));
        }
        self.scratch.clear();
        for (row, rate) in terms {
            let Some(index) = self.rows.get_index_of(&row) else {
                return Err(format!("undeclared row {row:?} in activity {key:?}"));
            };
            let total = self.scratch.entry(index).or_default();
            total.add(rate);
            if !total.value().is_finite() {
                return Err(format!("non-finite coefficient for {row:?} in {key:?}"));
            }
        }
        self.keys.insert(key);
        self.costs.push(cost);
        let columns = &mut self.columns;
        columns.terms.extend(
            self.scratch
                .iter()
                .filter_map(|(&i, sum)| (sum.value() != 0.).then_some((i, sum.value()))),
        );
        columns.offsets.push(columns.terms.len());
        Ok(())
    }

    pub fn finish(self) -> Result<Program<I, A>, String> {
        crate::control::check_cancelled()?;
        if self.rows.is_empty() || self.keys.is_empty() {
            return Err("an activity program needs rows and activities".into());
        }
        let mut program = Program {
            snapshot: Arc::new(()),
            rows: self.rows,
            keys: self.keys,
            costs: self.costs,
            columns: Arc::new(self.columns),
            reduced: None,
            row_scale: Vec::new(),
            column_scale: Vec::new(),
            cost_scale: 1.,
            float_warning: None,
            quantity_scale: 1.,
        };
        program.reduced = program.reduce_parallel_rows()?;
        program.choose_units()?;
        Ok(program)
    }
}

/// Immutable compressed columns. Native keys are not copied into each term.
/// The dense positions are private to this particular snapshot.
#[derive(Debug)]
pub struct Program<I, A> {
    // An allocation per program, never per row or activity. Plans keep the
    // allocation alive even after a move or drop of the input program.
    snapshot: Arc<()>,
    rows: AIndexMap<I, Row>,
    keys: AIndexSet<A>,
    costs: Vec<f64>,
    columns: Arc<Columns>,
    reduced: Option<Arc<reduction::Reduced>>,
    row_scale: Vec<f64>,
    // Empty for ordinary units. Otherwise one power of two per column.
    column_scale: Vec<f64>,
    cost_scale: f64,
    float_warning: Option<String>,
    quantity_scale: f64,
}

#[derive(Debug)]
struct Columns {
    offsets: Vec<usize>,
    terms: Vec<(usize, f64)>,
}

impl Columns {
    fn empty() -> Self {
        Self {
            offsets: vec![0],
            terms: Vec::new(),
        }
    }
    fn terms(&self, i: usize) -> &[(usize, f64)] {
        &self.terms[self.offsets[i]..self.offsets[i + 1]]
    }
}

/// Solver-checked output for exactly one immutable [Program]. Fields are
/// readable through Deref. To edit or move values out use [Plan::into_values],
/// which relinquishes the link to the program.
///
/// ```compile_fail
/// use metatorio_solver::activities::Plan;
/// fn edit(mut plan: Plan<usize, usize>) {
///     plan.totals.clear();
/// }
/// ```
#[derive(Debug)]
pub struct Plan<I, A> {
    snapshot: Arc<()>,
    values: PlanValues<I, A>,
}

impl<I, A> std::ops::Deref for Plan<I, A> {
    type Target = PlanValues<I, A>;
    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

impl<I, A> Plan<I, A> {
    pub fn into_values(self) -> PlanValues<I, A> {
        self.values
    }
}

#[derive(Debug)]
pub struct PlanValues<I, A> {
    pub solver: LpSolver,
    pub column_generation: bool,
    pub cost: f64,
    /// Nonzero activities in original units, without synthetic slack columns.
    pub amounts: Flow<A>,
    /// All rows, including zero totals, recomputed from real activities only.
    pub totals: Flow<I>,
    /// Largest absolute row or nonnegativity violation in the original units.
    pub max_violation: f64,
    /// Number of real activities submitted to the backend.
    pub submitted: usize,
    /// Number of full passes over the remaining activities, zero for a full LP.
    pub pricing_passes: usize,
}

/// Borrowed preview. Coefficients are signed **net** rates, including capacity
/// usage. Interpret their signs using the declared kind of the corresponding row.
pub struct Activity<'a, I, A> {
    pub key: &'a A,
    pub cost: f64,
    rows: &'a AIndexMap<I, Row>,
    terms: &'a [(usize, f64)],
}

impl<'a, I: ItemIdent, A> Activity<'a, I, A> {
    /// Sparse net terms in the insertion order of Program::rows. The index
    /// is local to this immutable program. This avoids hashing native keys a
    /// second time when streaming a complete preview or checking its version.
    pub fn indexed_terms(&self) -> &[(usize, f64)] {
        self.terms
    }

    pub fn terms(&self) -> impl ExactSizeIterator<Item = (&'a I, f64)> + '_ {
        self.terms
            .iter()
            .map(|&(i, v)| (self.rows.get_index(i).unwrap().0, v))
    }
}

impl<I: ItemIdent, A: ItemIdent> Program<I, A> {
    /// Check this before joining a plan to native data in an exporter.
    /// Even a recompilation with the same public keys is a new snapshot.
    pub fn owns_plan(&self, plan: &Plan<I, A>) -> bool {
        Arc::ptr_eq(&self.snapshot, &plan.snapshot)
    }

    /// Reuse a compiled matrix under different domain keys. The costs and
    /// per-row/column scales are copied, never the sparse coefficients or
    /// their preconditioned form. A new snapshot keeps exporter provenance
    /// strict even if both mappings are identities.
    pub fn rekey<J: ItemIdent, B: ItemIdent>(
        &self,
        mut row: impl FnMut(&I) -> J,
        mut column: impl FnMut(&A) -> B,
    ) -> Result<Program<J, B>, String> {
        let mut rows = AIndexMap::default();
        rows.reserve(self.rows.len());
        for (i, (key, &bound)) in self.rows.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check_cancelled()?;
            }
            if rows.insert(row(key), bound).is_some() {
                return Err(format!("duplicate row label at {key:?}"));
            }
        }
        let mut keys = AIndexSet::default();
        keys.reserve(self.keys.len());
        for (i, key) in self.keys.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check_cancelled()?;
            }
            if !keys.insert(column(key)) {
                return Err(format!("duplicate activity label at {key:?}"));
            }
        }
        Ok(Program {
            snapshot: Arc::new(()),
            rows,
            keys,
            costs: self.costs.clone(),
            columns: Arc::clone(&self.columns),
            reduced: self.reduced.clone(),
            row_scale: self.row_scale.clone(),
            column_scale: self.column_scale.clone(),
            cost_scale: self.cost_scale,
            float_warning: self.float_warning.clone(),
            quantity_scale: self.quantity_scale,
        })
    }

    /// The position of a key in the public activity iterator.
    pub fn activity_index<Q: ?Sized + std::hash::Hash + Eq>(&self, key: &Q) -> Option<usize>
    where
        A: std::borrow::Borrow<Q>,
    {
        self.keys.get_index_of(key)
    }

    /// Feature selection belongs to this crate. Downstream adapters can
    /// share the exact capabilities of the linked solver, even when another
    /// workspace member enabled HiGHS through Cargo feature unification.
    #[cfg(not(feature = "highs"))]
    pub fn solve_generated(&self) -> Result<Plan<I, A>, Error> {
        Err(Error::Str(LpSolver::Highs.unavailable_reason()))
    }

    pub fn rows(&self) -> &AIndexMap<I, Row> {
        &self.rows
    }

    pub fn activities(&self) -> impl ExactSizeIterator<Item = Activity<'_, I, A>> {
        self.keys.iter().enumerate().map(|(i, key)| Activity {
            key,
            cost: self.costs[i],
            rows: &self.rows,
            terms: self.columns.terms(i),
        })
    }

    fn solver_columns(&self) -> &Columns {
        self.reduced.as_ref().map_or(&self.columns, |m| &m.columns)
    }

    fn solver_row(&self, i: usize) -> Row {
        self.reduced
            .as_ref()
            .map_or_else(|| self.rows[i], |m| m.rows[i])
    }

    #[cfg(feature = "highs")]
    fn coefficients(&self, index: usize) -> Flow<usize> {
        self.solver_columns()
            .terms(index)
            .iter()
            .map(|&(i, v)| (i, self.row_scale[i] * v * self.column_unit(index)))
            .collect()
    }

    /// Quote every activity, in declaration order, against a complete vector
    /// of row prices in native units. Missing prices are not free resources.
    pub fn quote(&self, prices: &Flow<I>, phase: Phase) -> Result<Vec<f64>, Error> {
        crate::control::check_cancelled().map_err(Error::Str)?;
        if prices.len() != self.rows.len() {
            return Err(Error::Other("expected one price per declared activity row"));
        }
        let dense: Vec<_> = self
            .rows
            .keys()
            .map(|key| {
                prices
                    .get(key)
                    .copied()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| Error::Str(format!("missing or invalid price for row {key:?}")))
            })
            .collect::<Result<_, _>>()?;
        let mut result = Vec::with_capacity(self.keys.len());
        for i in 0..self.keys.len() {
            if i.is_multiple_of(4096) {
                crate::control::check_cancelled().map_err(Error::Str)?;
            }
            result.push(self.reduced_cost(i, &self.columns, &dense, phase)?);
        }
        Ok(result)
    }

    fn reduced_cost(
        &self,
        i: usize,
        columns: &Columns,
        prices: &[f64],
        phase: Phase,
    ) -> Result<f64, Error> {
        let cost = if phase == Phase::Cost {
            self.costs[i]
        } else {
            0.
        };
        let mut sum = Sum::default();
        sum.add(cost);
        for &(row, a) in columns.terms(i) {
            sum.add(-a * prices[row]);
        }
        let rc = sum.value();
        if !rc.is_finite() {
            return Err(Error::Other("non-finite activity price"));
        }
        Ok(rc)
    }

    // The restricted master uses one equality per declared row. A lower
    // bound subtracts nonnegative surplus, an upper bound adds slack.
    #[cfg(feature = "highs")]
    fn seed(&self, solver: LpSolver, initial: usize) -> SolverData<usize, usize> {
        let rhs = self
            .rows
            .values()
            .enumerate()
            .map(|(i, _)| (i, self.rhs(i)))
            .collect();
        let mut data = SolverData::new_simple(rhs, AIndexMap::default())
            .with_strict_source(true)
            .with_strict_sink(true)
            .with_solver(solver);
        for (i, bound) in self.rows.values().enumerate() {
            let sign = match bound {
                Row::Equal(_) => continue,
                Row::AtLeast(_) => -1.,
                Row::AtMost(_) => 1.,
            };
            data.flows.insert(
                self.keys.len() + i,
                FlowSpec {
                    cost: 0.,
                    coefficients: Flow::from_iter([(i, sign)]),
                    fixed: None,
                },
            );
        }
        for i in 0..initial {
            data.flows.insert(
                i,
                FlowSpec {
                    cost: self.internal_cost(i),
                    coefficients: self.coefficients(i),
                    fixed: None,
                },
            );
        }
        data
    }

    /// Reference path. Transpose directly into the existing backend-neutral LP
    /// without first allocating a Flow per column. No backend substitution.
    pub fn solve(&self, solver: LpSolver) -> Result<Plan<I, A>, Error> {
        self.check_range(solver)?;
        if !solver.is_available() {
            return Err(Error::Str(solver.unavailable_reason()));
        }
        crate::control::check_cancelled().map_err(Error::Str)?;
        if self.rows.values().all(|r| r.violation(0.) == 0.) && self.costs.iter().all(|&c| c >= 0.)
        {
            // Exact primal and dual witnesses. In particular a barrier solver
            // need not manufacture tiny positive rates on closed balances.
            return self.decode(0., [], 0, 0, solver, false);
        }
        let mut rows: Vec<_> = self
            .rows
            .values()
            .enumerate()
            .map(|(i, row)| {
                let rhs = self.rhs(i);
                ParsedRow {
                    is_equality: matches!(row, Row::Equal(_)),
                    rhs: if matches!(row, Row::AtLeast(_)) {
                        -rhs
                    } else {
                        rhs
                    },
                    terms: Vec::new(),
                }
            })
            .collect();
        for i in 0..self.keys.len() {
            if i % 4096 == 0 {
                crate::control::check_cancelled().map_err(Error::Str)?;
            }
            for &(j, rate) in self.solver_columns().terms(i) {
                let v = self.row_scale[j] * rate * self.column_unit(i);
                let lower = matches!(self.rows[j], Row::AtLeast(_));
                rows[j].terms.push((i, if lower { -v } else { v }));
            }
        }
        let mut point = PreparedLp {
            defs: vec![variable().min(0.); self.keys.len()],
            objective: (0..self.keys.len())
                .map(|i| (i, self.internal_cost(i)))
                .collect(),
            constant: 0.,
            rows,
            solver,
        }
        .solve_activities()?;
        if let Some(prices) = &mut point.prices {
            for (i, (p, row)) in prices.iter_mut().zip(self.rows.values()).enumerate() {
                *p *= self.row_scale[i] / self.cost_scale;
                if matches!(row, Row::AtLeast(_)) {
                    *p = -*p;
                }
            }
            if self.certifies_origin(prices)? {
                return self.decode(0., [], self.keys.len(), 0, solver, false);
            }
        }
        let plan = self.decode(
            point.cost,
            point.values.into_iter().enumerate(),
            self.keys.len(),
            0,
            solver,
            false,
        )?;
        if let Some(prices) = &point.prices {
            self.verify_prices(prices, plan.cost)?;
        }
        Ok(plan)
    }

    /// A barrier method can leave residual amounts even when the unique
    /// optimum is zero. Drop every multiplier on a nonzero bound to obtain
    /// a candidate dual worth exactly zero. A conservative lower bound on
    /// each reduced cost establishes weak duality without a flow cutoff.
    fn certifies_origin(&self, prices: &[f64]) -> Result<bool, Error> {
        if prices.len() != self.rows.len() || self.rows.values().any(|r| r.violation(0.) != 0.) {
            return Ok(false);
        }
        let mut dual = Vec::with_capacity(prices.len());
        for (i, &price) in prices.iter().enumerate() {
            if !price.is_finite() {
                return Ok(false);
            }
            dual.push(match self.solver_row(i) {
                Row::Equal(0.) => price,
                Row::AtLeast(0.) => price.max(0.),
                Row::AtMost(0.) => price.min(0.),
                _ => 0.,
            });
        }
        for (i, &cost) in self.costs.iter().enumerate() {
            if i.is_multiple_of(4096) {
                crate::control::check_cancelled().map_err(Error::Str)?;
            }
            let mut lower = cost;
            for &(j, a) in self.solver_columns().terms(i) {
                if dual[j] != 0. {
                    // Fused multiply-add rounds once. The preceding float
                    // bounds the exact result from below, including at zero.
                    lower = (-a).mul_add(dual[j], lower).next_down();
                }
            }
            if !lower.is_finite() || lower < 0. {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A primal with a plausible cost can still be suboptimal, even when an
    /// interior-point solver reports agreement of its two objective values.
    /// Re-evaluate the dual inequalities on all columns, in the same row
    /// basis as the duals. The independent primal check uses both bases.
    fn verify_prices(&self, prices: &[f64], cost: f64) -> Result<(), Error> {
        if prices.len() != self.rows.len() {
            return Err(Error::Other("incomplete activity dual"));
        }
        let mut dual = Sum::default();
        let mut gross = 0.;
        for (i, (&price, bound)) in prices.iter().zip(self.rows.values()).enumerate() {
            let tol = 1e-8 * self.row_scale[i] / self.cost_scale;
            if !price.is_finite()
                || (matches!(bound, Row::AtLeast(_)) && price < -tol)
                || (matches!(bound, Row::AtMost(_)) && price > tol)
            {
                return Err(Error::Other("invalid activity row dual"));
            }
            let rhs = self.solver_row(i).rhs();
            dual.add(price * rhs);
            gross += (price * rhs).abs();
        }
        let dual = dual.value();
        let scale = cost.abs().max(1.);
        let tolerance = (1e-7 * scale + 8. * f64::EPSILON * gross).min(1e-6 * scale);
        if !dual.is_finite() || (cost - dual).abs() > tolerance {
            return Err(Error::Str(format!(
                "activity primal/dual mismatch: {cost} vs {dual}"
            )));
        }
        for i in 0..self.keys.len() {
            if i % 4096 == 0 {
                crate::control::check_cancelled().map_err(Error::Str)?;
            }
            let rc = self.reduced_cost(i, self.solver_columns(), prices, Phase::Cost)?;
            let tol = 1e-9 / self.cost_scale / self.column_unit(i);
            if rc < -tol {
                let volume = self
                    .solver_columns()
                    .terms(i)
                    .iter()
                    .map(|&(j, a)| (a * prices[j]).abs())
                    .sum::<f64>()
                    + self.costs[i].abs();
                if volume.is_finite() && rc >= -8. * f64::EPSILON * volume {
                    continue;
                }
                return Err(Error::Str(format!(
                    "activity {:?} has negative reduced cost {rc}",
                    self.keys[i]
                )));
            }
        }
        Ok(())
    }

    fn decode(
        &self,
        cost: f64,
        values: impl IntoIterator<Item = (usize, f64)>,
        submitted: usize,
        pricing_passes: usize,
        solver: LpSolver,
        column_generation: bool,
    ) -> Result<Plan<I, A>, Error> {
        let mut totals = vec![Sum::default(); self.rows.len()];
        let mut gross = vec![0.; self.rows.len()];
        let mut amounts = Flow::default();
        let mut max_violation = 0_f64;
        let mut objective = Sum::default();
        let mut gross_cost = 0.;
        let cost = cost / self.quantity_scale / self.cost_scale;
        for (n, (i, raw)) in values.into_iter().enumerate() {
            if n.is_multiple_of(4096) {
                crate::control::check_cancelled().map_err(Error::Str)?;
            }
            let x = raw * self.column_unit(i) / self.quantity_scale;
            if !x.is_finite() {
                return Err(Error::Other("non-finite activity amount"));
            }
            max_violation = max_violation.max(-x);
            if raw < -1e-7 {
                return Err(Error::Other("negative activity amount"));
            }
            // Some interior-point backends return tiny negative values at a
            // bound. Revalidate rows and cost with these values projected to 0.
            if x <= 0. || i >= self.keys.len() {
                continue;
            }
            amounts.insert(self.keys[i].clone(), x);
            objective.add(self.costs[i] * x);
            gross_cost += (self.costs[i] * x).abs();
            for &(j, a) in self.columns.terms(i) {
                totals[j].add(a * x);
                gross[j] += (a * x).abs();
            }
        }
        let objective = objective.value();
        if !cost.is_finite()
            || !objective.is_finite()
            || !gross_cost.is_finite()
            || (cost - objective).abs() > 1e-7 * cost.abs().max(1.) + 8. * f64::EPSILON * gross_cost
        {
            return Err(Error::Other("activity objective does not match solver"));
        }
        if let Some(reduced) = &self.reduced {
            reduced.validate(&amounts, &self.keys)?;
        }
        let mut by_key = Flow::default();
        for (((key, bound), sum), volume) in self.rows.iter().zip(totals).zip(gross) {
            let total = sum.value();
            let violation = bound.violation(total);
            if !bound.accepts(total, volume) {
                return Err(Error::Str(format!(
                    "activity row {key:?} violates {bound:?}: {total}"
                )));
            }
            max_violation = max_violation.max(violation);
            by_key.insert(key.clone(), total);
        }
        Ok(Plan {
            snapshot: self.snapshot.clone(),
            values: PlanValues {
                solver,
                column_generation,
                cost: objective,
                amounts,
                totals: by_key,
                max_violation,
                submitted,
                pricing_passes,
            },
        })
    }
}

#[cfg(test)]
mod conditioning;
#[cfg(test)]
mod tests;
