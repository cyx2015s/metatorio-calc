//! Production policy over the mathematical restricted master.
//!
//! Translate balances, possibly overlapping target expressions, outside
//! transactions and independent limits once. All columns, including late
//! arrivals, go through the same projection as the seed.

use crate::IndexKey;
use crate::balance::BalanceModel;
use crate::ports::{Port, Ports};
use metatorio_solver::lp_model::ResolutionError;
use metatorio_solver::master::{
    Coverage, DriveError, Phase, Point, Progress, Restricted, RowOptions, RowUnits, Trial,
    price_until_complete,
};
use metatorio_solver::matrix::{Bounds, RowId};
use metatorio_solver::{AIndexMap, AIndexSet, CompensatedSum, Sparse as Flow};

/// An independent constraint on activities and external supplies. These rows
/// never alias resource balances, conversion flows or target expressions.
/// Coefficients are in the same units for the seed and all later columns.
pub struct SideRow<I: IndexKey, F: IndexKey> {
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Positive cost per unit outside this interval, or `None` for a hard
    /// limit. Measured in the units of the supplied bounds and coefficients.
    pub penalty: Option<f64>,
    pub activities: Flow<F>,
    pub supplies: Flow<I>,
    /// Add this multiple of the complete Phase II objective to the explicit
    /// coefficients. Includes disposals, subsequent activities and every paid
    /// shortfall or excess, including this row's own if it is soft. The row
    /// also constrains Phase I, whose artificial variables are not trades.
    pub cost_weight: f64,
}

impl<I: IndexKey, F: IndexKey> Default for SideRow<I, F> {
    fn default() -> Self {
        Self {
            min: None,
            max: None,
            penalty: None,
            activities: Flow::default(),
            supplies: Flow::default(),
            cost_weight: 0.,
        }
    }
}

fn representable(value: f64) -> bool {
    value == 0. || (value.abs() > 1e-9 && value.abs() < 1e15)
}

// Support verification happens against the reconstructed production plan.
// Check all independent limits in the adapter's units, including paid excess.
const BALANCE: RowOptions = RowOptions {
    unit: 1.,
    audit: false,
    retain_relief: false,
};
struct MasterLimit {
    row: RowId,
    unit: f64,
}

/// Emit each slack once. Declare all rows before these columns so even
/// the first constraint can include penalties from the last one.
fn slacks<I: IndexKey, F: IndexKey>(
    limits: &[SideRow<I, F>],
) -> impl Iterator<Item = (usize, f64, f64)> + '_ {
    limits.iter().enumerate().flat_map(|(i, limit)| {
        limit.penalty.into_iter().flat_map(move |price| {
            limit
                .min
                .map(|_| (i, price, 1.))
                .into_iter()
                .chain(limit.max.map(|_| (i, price, -1.)))
        })
    })
}

/// The restricted matrix coalesces repeated row IDs in original units.
/// Keep the projection sparse: an unrelated soft row must not visit every
/// other limit to add its two slack columns.
fn include_cost(
    terms: &mut Vec<(RowId, f64)>,
    weights: &[(RowId, f64)],
    cost: f64,
) -> Result<(), ResolutionError> {
    if cost != 0. {
        for &(row, weight) in weights {
            let coefficient = weight * cost;
            if !coefficient.is_finite() || coefficient == 0. {
                return Err(ResolutionError::Str(format!(
                    "row {}: objective coefficient {weight} × {cost} outside floating point range",
                    row.index(),
                )));
            }
            terms.push((row, coefficient));
        }
    }
    Ok(())
}

/// 主问题一次 Phase II 求解后的状态。
#[derive(Debug)]
pub enum MasterSolveState<I, F>
where
    I: IndexKey,
    F: IndexKey,
{
    Optimal {
        cost: f64,
        primal_flows: AIndexMap<F, f64>,
        effective_duals: AIndexMap<I, f64>,
        /// Signed prices in the declaration order of independent constraints.
        side_duals: Vec<f64>,
        num_cols: usize,
        /// Nonzero model columns, including transactions and paid excess.
        nonzero_cols: usize,
        num_rows: usize,
    },
    Infeasible,
    Unbounded,
}

/// Phase I 辅助问题求解结果（永远可行且下界为 0）。
#[derive(Debug)]
pub struct Phase1State<I>
where
    I: IndexKey,
{
    /// 加权人工变量之和。恢复至零后仍需通过 Phase II 求解确认可行性。
    pub artificial_sum: f64,
    /// 各物品/流对应的 Phase I（Farkas）有效影子价格。
    pub effective_duals: AIndexMap<I, f64>,
    pub side_duals: Vec<f64>,
}

/// Material and side prices refer to the very same basis. A repair does not
/// supply usable production quantities.
pub struct PriceRound<I, F> {
    pub material: Flow<I>,
    pub side: Vec<f64>,
    pub state: PricingState<F>,
}

pub enum PricingState<F> {
    Feasibility {
        violation: f64,
    },
    Cost {
        cost: f64,
        primal: Flow<F>,
        nonzero_cols: usize,
    },
}

impl<I, F> PriceRound<I, F> {
    pub fn phase(&self) -> Phase {
        match &self.state {
            PricingState::Feasibility { .. } => Phase::Feasibility,
            PricingState::Cost { .. } => Phase::Cost,
        }
    }
}

// A surplus-only row may be omitted *only* if it can never restrict any
// column. Remember actual omissions, not every missing item in the cone.
fn surplus_only<I: IndexKey>(useful: Option<&AIndexSet<I>>, key: &I, bounds: Bounds) -> bool {
    bounds == Bounds::NONNEGATIVE && useful.is_some_and(|keys| !keys.contains(key))
}

enum Pending {
    Balance(Bounds),
    Surplus,
}

/// HiGHS 增量列生成主问题（Restricted Master Problem）。
pub struct HighsColumnGenMaster<I, F>
where
    I: IndexKey + 'static,
    F: IndexKey,
{
    problem: Restricted,
    ports: Ports<'static, I>,
    repair_ids: Vec<F>,
    useful_rows: Option<AIndexSet<I>>,
    omitted: AIndexSet<I>,
    item_to_row: AIndexMap<I, RowId>,
    target_rows: Vec<RowId>,
    side_rows: Vec<MasterLimit>,
    cost_rows: Vec<(RowId, f64)>,
    /// 超额、来源和汇列在前，机制流列按加入顺序紧随其后。
    flow_ids: AIndexSet<F>,
}

impl<I, F> HighsColumnGenMaster<I, F>
where
    I: IndexKey + 'static,
    F: IndexKey,
{
    /// 从初始种子 `BalanceModel` 构建 HiGHS 受限主问题。
    ///
    /// A partial catalog cannot determine which inputs have no providers in
    /// the full problem. Require explicit supply instead of silently changing
    /// the missing-input policy when a column first provides a resource.
    pub fn from_seed(data: &BalanceModel<I, F>) -> Result<Self, ResolutionError> {
        Self::from_seed_with_useful_rows(data, None)
    }

    /// A complete backward cone may omit surplus-only balances when
    /// surplus is allowed. Adding a later consumer of an omitted supply
    /// fails explicitly. Rebuild without the cone in that case.
    pub fn from_seed_with_useful_rows(
        data: &BalanceModel<I, F>,
        useful_rows: Option<AIndexSet<I>>,
    ) -> Result<Self, ResolutionError> {
        Self::compile(data, useful_rows, &[])
    }

    /// Do not apply an ordinary material dependency cone when an independent
    /// lower bound or negative coefficient can require an unrelated activity.
    pub fn from_seed_with_side_rows(
        data: &BalanceModel<I, F>,
        rows: &[SideRow<I, F>],
    ) -> Result<Self, ResolutionError> {
        Self::compile(data, None, rows)
    }

    fn compile(
        data: &BalanceModel<I, F>,
        useful_rows: Option<AIndexSet<I>>,
        limits: &[SideRow<I, F>],
    ) -> Result<Self, ResolutionError> {
        if !data.strict_source {
            return Err(ResolutionError::UnsupportedModel(
                "delayed production requires strict_source or a closed catalog".into(),
            ));
        }
        let useful_rows = if data.strict_sink { None } else { useful_rows };
        let ports = Ports::new(data)?.into_owned();
        let mut problem = Restricted::new();
        problem.set_equality_heavy(ports.strict_sink);
        problem.set_tight_tolerances(!limits.is_empty());

        // Register all seed material rows before emitting even the first
        // supply. A later seed consumer can make an earlier surplus relevant.
        let mut item_to_row = AIndexMap::default();
        let seed = data
            .activities
            .iter()
            .flat_map(|f| f.terms())
            .chain(data.sources.keys().map(|item| (item, 1.)))
            .chain(data.sinks.keys().map(|item| (item, -1.)));
        for (item, a) in seed {
            if a != 0.
                && !item_to_row.contains_key(item)
                && let Port::Material(bounds) = ports.classify(item)
                && (a < 0. || !surplus_only(useful_rows.as_ref(), item, bounds))
            {
                item_to_row.insert(item.clone(), problem.add_row_with(bounds, BALANCE)?);
            }
        }
        let mut target_rows = Vec::with_capacity(data.target.len());
        for target in &data.target {
            target_rows.push(problem.add_row_with(
                Bounds::fixed(target.constant),
                RowOptions {
                    retain_relief: true,
                    ..BALANCE
                },
            )?);
        }
        let mut side_rows = Vec::with_capacity(limits.len());
        let mut cost_rows = Vec::new();
        let scale = RowUnits::new(
            data.target
                .iter()
                .map(|t| t.constant)
                .chain(data.activities.iter().filter_map(|f| f.fixed))
                .chain(limits.iter().flat_map(|r| r.min.into_iter().chain(r.max))),
        );
        for (i, limit) in limits.iter().enumerate() {
            let bounds = Bounds::new(
                limit.min.unwrap_or(f64::NEG_INFINITY),
                limit.max.unwrap_or(f64::INFINITY),
            );
            if (limit.min.is_none() && limit.max.is_none())
                || !limit.cost_weight.is_finite()
                || limit.penalty.is_some_and(|p| !p.is_finite() || p <= 0.)
                || limit
                    .min
                    .into_iter()
                    .chain(limit.max)
                    .any(|v| !v.is_finite())
                || limit
                    .activities
                    .iter()
                    .any(|(k, &c)| data.activities.index(k).is_none() || !representable(c))
                || limit
                    .supplies
                    .iter()
                    .any(|(k, &c)| !data.sources.contains_key(k) || !representable(c))
            {
                return Err(ResolutionError::Other(
                    "invalid side row or unrepresentable coefficient",
                ));
            }
            let weight = limit.cost_weight;
            let unit = if weight == 0. {
                scale.suggest(
                    bounds,
                    limit
                        .activities
                        .values()
                        .chain(limit.supplies.values())
                        .copied()
                        .chain(limit.penalty.map(|_| 1.)),
                )
            } else {
                // Only visited if the endpoints require binary rescaling.
                // Use the combined coefficients, including near cancellations.
                let activities = data.activities.iter().map(|f| {
                    limit.activities.get(f.key).copied().unwrap_or_default() + weight * f.cost
                });
                let purchases = data
                    .sources
                    .iter()
                    .map(|(k, &p)| limit.supplies.get(k).copied().unwrap_or_default() + weight * p);
                let disposals = data.sinks.values().map(|&p| weight * p);
                let paid =
                    slacks(limits).map(|(j, p, sign)| weight * p + if i == j { sign } else { 0. });
                scale.suggest(
                    bounds,
                    activities.chain(purchases).chain(disposals).chain(paid),
                )
            };
            let row = problem.add_row_with(
                bounds,
                RowOptions {
                    unit,
                    audit: true,
                    retain_relief: true,
                },
            )?;
            if weight != 0. {
                cost_rows.push((row, weight));
            }
            side_rows.push(MasterLimit { row, unit });
        }
        // lo <= activity + shortfall - excess <= hi. They are ordinary
        // columns (free in Phase I) without production IDs.
        let mut terms = Vec::new();
        for (i, price, sign) in slacks(limits) {
            terms.clear();
            terms.push((side_rows[i].row, sign));
            include_cost(&mut terms, &cost_rows, price)?;
            problem.add_column(Bounds::NONNEGATIVE, price, terms.iter().copied())?;
        }
        let mut master = Self {
            problem,
            ports,
            repair_ids: Vec::new(),
            useful_rows,
            omitted: AIndexSet::default(),
            item_to_row,
            target_rows,
            side_rows,
            cost_rows,
            flow_ids: AIndexSet::default(),
        };
        for (item, &cost) in &data.sources {
            master.append(
                None,
                std::iter::once((item, 1.)),
                cost,
                Bounds::NONNEGATIVE,
                limits
                    .iter()
                    .map(|r| r.supplies.get(item).copied().unwrap_or(0.)),
            )?;
        }
        for (item, &cost) in &data.sinks {
            master.append(
                None,
                std::iter::once((item, -1.)),
                cost,
                Bounds::NONNEGATIVE,
                std::iter::empty(),
            )?;
        }
        master.flow_ids.reserve(data.activities.len());
        for spec in data.activities.iter() {
            master.append(
                Some(spec.key.clone()),
                spec.terms(),
                spec.cost,
                spec.bounds()?,
                limits
                    .iter()
                    .map(|r| r.activities.get(spec.key).copied().unwrap_or(0.)),
            )?;
        }
        Ok(master)
    }

    /// Project one coefficient. The index already contains every admitted
    /// material row, so later occurrences need no policy lookup.
    fn project_item(
        &self,
        item: &I,
        a: f64,
        terms: &mut Vec<(RowId, f64)>,
    ) -> Result<Option<Pending>, ResolutionError> {
        if !a.is_finite() {
            return Err(ResolutionError::Other("non-finite production coefficient"));
        }
        if a == 0. {
            return Ok(None);
        }
        if let Some(&row) = self.item_to_row.get(item) {
            terms.push((row, a));
            return Ok(None);
        }
        match self.ports.classify(item) {
            Port::Target(weights) => {
                for &(idx, w) in weights {
                    let coefficient = w * a;
                    // Both factors are nonzero. Match SparseRow::add_scaled
                    // before the model can mistake an underflow for a true zero.
                    if !coefficient.is_finite() || coefficient == 0. {
                        return Err(ResolutionError::Str(format!(
                            "target {idx}: {w} × {a} outside floating point range"
                        )));
                    }
                    terms.push((self.target_rows[idx], coefficient));
                }
            }
            Port::Indicator => {}
            Port::Material(bounds) => {
                if surplus_only(self.useful_rows.as_ref(), item, bounds) {
                    if a > 0. {
                        return Ok((!self.omitted.contains(item)).then_some(Pending::Surplus));
                    }
                    if self.omitted.contains(item) {
                        return Err(ResolutionError::UnsupportedModel(format!(
                            "a delayed column consumes omitted supply {item:?}; rebuild without the surplus filter"
                        )));
                    }
                }
                return Ok(Some(Pending::Balance(bounds)));
            }
        }
        Ok(None)
    }

    /// Supplies, sinks and production all use the same physical projection.
    /// Only production columns, appended last, carry public flow IDs.
    fn append<'a>(
        &mut self,
        id: Option<F>,
        coefficients: impl Iterator<Item = (&'a I, f64)>,
        cost: f64,
        bounds: Bounds,
        side: impl Iterator<Item = f64>,
    ) -> Result<(), ResolutionError> {
        if let Some(id) = &id
            && self.flow_ids.contains(id)
        {
            return Err(ResolutionError::Str(format!(
                "duplicate restricted production flow {id:?}"
            )));
        }
        let mut terms = Vec::with_capacity(
            coefficients.size_hint().0 + self.side_rows.len() + self.cost_rows.len(),
        );
        let mut additions = Vec::new();
        let mut items = Vec::new();
        let mut surplus = Vec::new();
        for (item, a) in coefficients {
            match self.project_item(item, a, &mut terms)? {
                Some(Pending::Balance(b)) => {
                    additions.push((b, BALANCE, a));
                    items.push(item);
                }
                Some(Pending::Surplus) if bounds.upper > 0. => surplus.push(item),
                _ => {}
            }
        }
        terms.extend(self.side_rows.iter().zip(side).map(|(l, c)| (l.row, c)));
        include_cost(&mut terms, &self.cost_rows, cost)?;
        let first = self.problem.num_rows();
        self.problem
            .add_column_with_rows(bounds, cost, terms, &additions)?;
        // The master accepted the entire column. Only now publish the IDs
        // and the evidence needed to validate the next cone projection.
        for (offset, item) in items.into_iter().enumerate() {
            self.item_to_row.insert(
                item.clone(),
                self.problem.row(first + offset).expect("new balance"),
            );
        }
        self.omitted.extend(surplus.into_iter().cloned());
        if let Some(id) = id {
            self.flow_ids.insert(id);
        }
        Ok(())
    }

    /// Strict universe plans have two artificial columns per balance.
    /// Ordinary plans keep balance slacks to localize missing inputs.
    pub fn use_compact_phase_one(&mut self) {
        if self.ports.strict_sink {
            self.problem.use_compact_phase_one();
        }
    }

    /// Alternatives from the last strict, sparse optimum. Use before adding
    /// more columns, to recover a numerically fragile writeback.
    pub fn zero_reduced_cost_flows(&self) -> &[F] {
        &self.repair_ids
    }

    pub fn num_cols(&self) -> usize {
        self.problem.num_cols()
    }

    /// Admitted production columns only, excluding transactions and paid excess.
    pub fn flow_ids(&self) -> impl ExactSizeIterator<Item = &F> {
        self.flow_ids.iter()
    }

    pub fn num_rows(&self) -> usize {
        self.problem.num_rows()
    }

    pub fn set_prefer_fresh_presolve(&mut self, value: bool) {
        self.problem.set_prefer_fresh_presolve(value);
    }

    /// 大批追加列时，从已原始可行的最优基启动原始单纯形。
    pub fn use_primal_reoptimization(&mut self) {
        self.problem.use_primal_reoptimization();
    }

    /// If a compact writeback failed verification, change units once and
    /// restart from the entire restricted matrix, including priced columns.
    /// The caller must run ordinary feasibility recovery and pricing again.
    pub fn refine_bound_scale(&mut self) -> bool {
        self.problem.refine_bound_scale()
    }

    /// Add a column to a master without side rows. Use
    /// [`Self::add_flow_with_side_rows`] for a master with independent constraints.
    pub fn add_flow(
        &mut self,
        flow_id: F,
        coefficients: Flow<I>,
        cost: f64,
    ) -> Result<(), ResolutionError> {
        self.add_flow_with_side_rows(flow_id, coefficients, cost, &[])
    }

    /// Supply only the explicit part of each independent row in declaration
    /// order. The master adds `cost_weight * cost` before admitting the column.
    pub fn add_flow_with_side_rows(
        &mut self,
        flow_id: F,
        coefficients: Flow<I>,
        cost: f64,
        side: &[f64],
    ) -> Result<(), ResolutionError> {
        if side.len() != self.side_rows.len()
            || side
                .iter()
                .zip(&self.side_rows)
                .any(|(&c, row)| !representable(c) || !representable(c * row.unit))
        {
            return Err(ResolutionError::Other(
                "missing or invalid side coefficients",
            ));
        }
        self.append(
            Some(flow_id),
            coefficients.iter().map(|(k, &v)| (k, v)),
            cost,
            Bounds::NONNEGATIVE,
            side.iter().copied(),
        )
    }

    pub fn solve_phase2(&mut self) -> Result<MasterSolveState<I, F>, ResolutionError> {
        self.solve_phase2_inner(false)
    }

    /// Planning only needs the support. Keep even tiny nonzero values since
    /// they can be essential upstream inputs.
    pub fn solve_phase2_sparse(&mut self) -> Result<MasterSolveState<I, F>, ResolutionError> {
        self.solve_phase2_inner(true)
    }

    fn solve_phase2_inner(
        &mut self,
        sparse: bool,
    ) -> Result<MasterSolveState<I, F>, ResolutionError> {
        self.repair_ids.clear();
        let point = match self.problem.solve_phase2() {
            Ok(p) => p,
            Err(ResolutionError::Infeasible) => return Ok(MasterSolveState::Infeasible),
            Err(ResolutionError::Unbounded) => return Ok(MasterSolveState::Unbounded),
            Err(e) => return Err(e),
        };
        let primal_flows = Self::read_flows(
            &self.flow_ids,
            &point,
            sparse,
            (sparse && self.ports.strict_sink).then_some(&mut self.repair_ids),
        );
        let prices = point.prices().as_slice();
        Ok(MasterSolveState::Optimal {
            cost: point.cost,
            primal_flows,
            effective_duals: self.extract_effective_duals(prices)?,
            side_duals: self.side_duals(prices),
            num_cols: self.num_cols(),
            nonzero_cols: point.primal().iter().filter(|&&x| x != 0.).count(),
            num_rows: self.num_rows(),
        })
    }

    /// Price optional production and logistics columns, including any newly
    /// discovered material balances. The callback can read but cannot
    /// consume the solution on which the completeness claim depends.
    /// Re-enter after a change of units to reprice every remaining candidate.
    ///
    /// ```compile_fail,E0596
    /// use metatorio_production::column_gen::{HighsColumnGenMaster, PricingState};
    /// use metatorio_solver::{Error, master::Coverage};
    /// fn observe(master: &mut HighsColumnGenMaster<usize, usize>) {
    ///     let _ = master.generate_sparse(|_, round, _| -> Result<Coverage, Error> {
    ///         if let PricingState::Cost { primal, .. } = &mut round.state {
    ///             let _ = std::mem::take(primal);
    ///         }
    ///         Ok(Coverage::NoImprovement)
    ///     });
    /// }
    /// ```
    pub fn generate_sparse<E: From<DriveError>>(
        &mut self,
        price: impl FnMut(&mut Self, &PriceRound<I, F>, Progress) -> Result<Coverage, E>,
    ) -> Result<PriceRound<I, F>, E> {
        // Keep the reusable buffer outside the model during pricing. Only
        // expose alternatives belonging to the final, certified basis.
        let mut repairs = std::mem::take(&mut self.repair_ids);
        let result = price_until_complete(
            self,
            |master| &mut master.problem,
            false,
            Phase::Feasibility,
            |master, trial| {
                repairs.clear();
                let prices = trial.prices().as_slice();
                Ok(PriceRound {
                    material: master.extract_effective_duals(prices)?,
                    side: master.side_duals(prices),
                    state: match &trial {
                        Trial::Feasibility(repair) => PricingState::Feasibility {
                            violation: repair.violation,
                        },
                        Trial::Cost(point) => PricingState::Cost {
                            cost: point.cost,
                            primal: Self::read_flows(
                                &master.flow_ids,
                                point,
                                true,
                                master.ports.strict_sink.then_some(&mut repairs),
                            ),
                            nonzero_cols: point.primal().iter().filter(|&&x| x != 0.).count(),
                        },
                    },
                })
            },
            price,
        );
        if result.is_err() {
            repairs.clear();
        }
        self.repair_ids = repairs;
        result
    }

    fn read_flows(
        ids: &AIndexSet<F>,
        point: &Point,
        sparse: bool,
        repairs: Option<&mut Vec<F>>,
    ) -> Flow<F> {
        let first_flow = point.primal().len() - ids.len();
        if let Some(repairs) = repairs {
            repairs.extend(
                ids.iter()
                    .zip(&point.reduced_costs()[first_flow..])
                    .filter(|(_, rc)| rc.abs() <= 1e-7)
                    .map(|(id, _)| id.clone()),
            );
        }
        ids.iter()
            .zip(&point.primal()[first_flow..])
            .filter(|&(_, &value)| !sparse || value != 0.0)
            .map(|(id, &value)| (id.clone(), value))
            .collect()
    }

    pub fn solve_phase1(&self) -> Result<Phase1State<I>, ResolutionError> {
        let repair = self.problem.solve_phase1()?;
        let prices = repair.prices().as_slice();
        Ok(Phase1State {
            artificial_sum: repair.violation,
            effective_duals: self.extract_effective_duals(prices)?,
            side_duals: self.side_duals(prices),
        })
    }

    fn side_duals(&self, prices: &[f64]) -> Vec<f64> {
        self.side_rows
            .iter()
            .map(|r| prices[r.row.index()])
            .collect()
    }

    fn extract_effective_duals(
        &self,
        row_duals: &[f64],
    ) -> Result<AIndexMap<I, f64>, ResolutionError> {
        let mut effective: AIndexMap<I, f64> = AIndexMap::default();
        for (item, &row) in &self.item_to_row {
            let d = row_duals[row.index()];
            if d != 0.0 {
                effective.insert(item.clone(), d);
            }
        }
        for (item, terms) in &self.ports.targets {
            let mut value = None;
            for &(idx, coef) in terms {
                let dual = row_duals[self.target_rows[idx].index()];
                if dual != 0.0 {
                    value
                        .get_or_insert_with(CompensatedSum::default)
                        .add(coef * dual);
                }
            }
            if let Some(sum) = value {
                let value = sum.value();
                if !value.is_finite() {
                    return Err(ResolutionError::Str(format!(
                        "non-finite target price for {item:?}"
                    )));
                }
                effective.insert(item.clone(), value);
            }
        }
        Ok(effective)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_columns_cannot_change_the_missing_input_policy() {
        let problem = BalanceModel::new_simple(
            Flow::from_iter([("B", 1.)]),
            AIndexMap::from_iter([(7, (Flow::from_iter([("A", -1.), ("B", 1.)]), 1.))]),
        );
        // The closed, loose formulation waives A. A late producer of A
        // could revoke this waiver, changing a row on existing columns.
        assert!(matches!(
            problem.clone().solve(),
            crate::ProductionSolution::Solved { cost: 1., .. }
        ));
        assert!(matches!(
            HighsColumnGenMaster::from_seed(&problem),
            Err(ResolutionError::UnsupportedModel(_))
        ));
        let strict = problem.with_strict_source(true);
        let mut master = HighsColumnGenMaster::from_seed(&strict).unwrap();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
        master
            .add_flow(91, Flow::from_iter([("A", 1.)]), 2.)
            .unwrap();
        let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
            panic!("the explicit supply must satisfy A")
        };
        assert_eq!(cost, 3.);
    }

    #[test]
    fn duplicate_delayed_ids_cannot_overwrite_primal_values() {
        let data = BalanceModel::new_simple(
            Flow::from_iter([("A", 1.), ("B", 2.)]),
            AIndexMap::from_iter([(7, (Flow::from_iter([("A", 1.)]), 1.))]),
        )
        .with_strict_source(true);
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        for id in [7, 93] {
            let shape = (master.num_cols(), master.num_rows());
            assert!(
                master
                    .add_flow(id, Flow::from_iter([("B", 1.), ("new", 1.)]), 1.)
                    .is_err()
            );
            assert_eq!((master.num_cols(), master.num_rows()), shape);
            if id == 7 {
                master
                    .add_flow(93, Flow::from_iter([("B", 1.)]), 1.)
                    .unwrap();
            }
        }
        let MasterSolveState::Optimal { primal_flows, .. } = master.solve_phase2().unwrap() else {
            panic!("declared producers should cover both targets")
        };
        assert_eq!(primal_flows, Flow::from_iter([(7, 1.), (93, 2.)]));
    }

    #[test]
    fn tiny_independent_requirements_cannot_pass_on_an_empty_or_balanced_row() {
        let seed = BalanceModel::new_simple(
            Flow::from_iter([("first", 1.), ("second", 1.)]),
            AIndexMap::from_iter([
                (0, (Flow::from_iter([("first", 1.)]), 1.)),
                (1, (Flow::from_iter([("second", 1.)]), 1.)),
            ]),
        )
        .with_strict_source(true);
        for rhs in [1e-7, 1e-8, 1e-13] {
            for sign in [1., -1.] {
                for activities in [Flow::default(), Flow::from_iter([(0, 1.), (1, -1.)])] {
                    let row = SideRow {
                        cost_weight: 0.,
                        min: (sign > 0.).then_some(rhs),
                        max: (sign < 0.).then_some(-rhs),
                        penalty: None,
                        activities,
                        supplies: Flow::default(),
                    };
                    let mut master =
                        HighsColumnGenMaster::from_seed_with_side_rows(&seed, &[row]).unwrap();
                    match master.solve_phase2() {
                        Ok(MasterSolveState::Infeasible) => (),
                        Err(ResolutionError::Str(reason)) if rhs < 1e-10 => {
                            assert!(reason.contains("cannot verify"), "{reason}");
                        }
                        other => panic!("false feasible optimum for {rhs} ({sign}): {other:?}"),
                    }
                }
            }
        }
    }

    #[test]
    fn cancelled_master_cannot_report_a_terminal_status_in_either_phase() {
        let seed = BalanceModel::new_simple(
            Flow::from_iter([("product", 1.)]),
            AIndexMap::<usize, _>::default(),
        )
        .with_strict_source(true);
        let mut master = HighsColumnGenMaster::from_seed(&seed).unwrap();
        let token = metatorio_tasks::CancellationToken::default();
        token.cancel();
        token.scope(|| {
            assert!(
                master
                    .solve_phase1()
                    .unwrap_err()
                    .to_string()
                    .contains("cancelled")
            );
            assert!(
                master
                    .solve_phase2()
                    .unwrap_err()
                    .to_string()
                    .contains("cancelled")
            );
        });
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
    }

    #[test]
    fn side_rows_price_supplies_and_all_delayed_columns_in_both_phases() {
        let data = BalanceModel::new_simple(
            Flow::from_iter([("gear", 1.)]),
            AIndexMap::from_iter([
                ("target", (Flow::from_iter([("gear", 1.)]), 2.)),
                ("fast", (Flow::from_iter([("ore", -2.)]), 0.)),
            ]),
        )
        .with_strict_source(true)
        .with_sources(Flow::from_iter([("ore", 1.)]));
        let rows = [
            SideRow {
                cost_weight: 0.,
                min: Some(1.),
                max: None,
                penalty: None,
                activities: Flow::from_iter([("fast", 1.)]),
                supplies: Flow::default(),
            },
            SideRow {
                cost_weight: 0.,
                min: None,
                max: Some(1.5),
                penalty: None,
                activities: Flow::default(),
                supplies: Flow::from_iter([("ore", 1.)]),
            },
        ];
        let mut master = HighsColumnGenMaster::from_seed_with_side_rows(&data, &rows).unwrap();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
        let phase = master.solve_phase1().unwrap();
        assert!(phase.artificial_sum > 0.);
        assert!(phase.effective_duals["ore"] - phase.side_duals[0] < 0.);
        let size = (master.num_cols(), master.num_rows());
        let flow = Flow::from_iter([("ore", -1.), ("new-output", 2.)]);
        assert!(master.add_flow("bad", flow.clone(), 0.).is_err());
        assert_eq!(size, (master.num_cols(), master.num_rows()));
        for invalid in [&[1.][..], &[1., f64::NAN], &[1., 1e-13]] {
            assert!(
                master
                    .add_flow_with_side_rows("bad", flow.clone(), 0., invalid)
                    .is_err()
            );
            assert_eq!(size, (master.num_cols(), master.num_rows()));
        }
        master
            .add_flow_with_side_rows("slow", flow, 0., &[1., 0.])
            .unwrap();
        assert_eq!(master.num_rows(), size.1 + 1);
        let MasterSolveState::Optimal {
            cost,
            primal_flows,
            side_duals,
            ..
        } = master.solve_phase2().unwrap()
        else {
            panic!()
        };
        assert_eq!(cost, 3.);
        assert_eq!(primal_flows["slow"], 1.);
        assert_eq!(side_duals, [1., 0.]);
    }

    #[test]
    fn soft_intervals_cap_signed_prices_without_creating_production_ids() {
        let data = BalanceModel::new_simple(
            Flow::from_iter([("main", 1.)]),
            AIndexMap::from_iter([(7, (Flow::from_iter([("main", 1.)]), 1.))]),
        )
        .with_strict_source(true);
        for sign in [1., -1.] {
            let row = SideRow {
                cost_weight: 0.,
                min: Some(sign),
                max: Some(sign),
                penalty: Some(3.),
                activities: Flow::default(),
                supplies: Flow::default(),
            };
            let mut master = HighsColumnGenMaster::from_seed_with_side_rows(&data, &[row]).unwrap();
            master.use_compact_phase_one();
            let repair = master.solve_phase1().unwrap();
            assert_eq!(repair.artificial_sum, 0.);
            assert_eq!(repair.side_duals, [0.]);
            let MasterSolveState::Optimal {
                cost,
                primal_flows,
                side_duals,
                num_cols,
                nonzero_cols,
                ..
            } = master.solve_phase2_sparse().unwrap()
            else {
                panic!()
            };
            assert_eq!((cost, num_cols, nonzero_cols), (4., 3, 2));
            assert_eq!(side_duals, [sign * 3.]);
            assert_eq!(primal_flows, Flow::from_iter([(7, 1.)]));

            // No material prices help this delayed column. Its reduced cost
            // is 2 - sign*(sign*3) = -1, for both directions of violation.
            master
                .add_flow_with_side_rows(93, Flow::default(), 2., &[sign])
                .unwrap();
            let MasterSolveState::Optimal {
                cost,
                primal_flows,
                side_duals,
                num_cols,
                nonzero_cols,
                ..
            } = master.solve_phase2_sparse().unwrap()
            else {
                panic!()
            };
            assert_eq!((cost, num_cols, nonzero_cols), (3., 4, 2));
            assert_eq!(side_duals, [sign * 2.]);
            assert_eq!(primal_flows, Flow::from_iter([(7, 1.), (93, 1.)]));
            assert!(master.flow_ids().copied().eq([7, 93]));
        }
    }

    #[test]
    fn soft_side_rows_require_finite_positive_prices() {
        let data = BalanceModel::new_simple(Flow::<usize>::default(), AIndexMap::default())
            .with_strict_source(true);
        for price in [0., -1., f64::NAN, f64::INFINITY] {
            let row = SideRow {
                cost_weight: 0.,
                min: None,
                max: Some(1.),
                penalty: Some(price),
                activities: Flow::<usize>::default(),
                supplies: Flow::default(),
            };
            assert!(HighsColumnGenMaster::from_seed_with_side_rows(&data, &[row]).is_err());
        }
    }

    #[test]
    fn a_rescaled_budget_keeps_both_phase_prices_in_requested_units() {
        let required = 2f64.powi(34);
        let seed = BalanceModel::new_simple(
            Flow::from_iter([("trace", 2f64.powi(-22))]),
            AIndexMap::from_iter([(0, (Flow::from_iter([("trace", 1.)]), 0.))]),
        )
        .with_strict_source(true);
        let rows = [SideRow {
            cost_weight: 0.,
            min: Some(required),
            max: None,
            penalty: None,
            activities: Flow::default(),
            supplies: Flow::default(),
        }];
        let mut master = HighsColumnGenMaster::from_seed_with_side_rows(&seed, &rows).unwrap();
        assert!(master.side_rows[0].unit < 1.);
        let phase = master.solve_phase1().unwrap();
        assert_eq!(phase.artificial_sum, required);
        assert_eq!(phase.side_duals, [1.]);

        // Do not partially insert a column that HiGHS would truncate.
        let shape = (master.num_cols(), master.num_rows());
        let late = Flow::from_iter([("late", 1.)]);
        assert!(
            master
                .add_flow_with_side_rows(1, late, 3., &[1e-8])
                .is_err()
        );
        assert_eq!(shape, (master.num_cols(), master.num_rows()));
        for (id, factor, price) in [(1, 2., 3.), (2, 4., 5.)] {
            master
                .add_flow_with_side_rows(id, Flow::default(), price, &[factor])
                .unwrap();
            let MasterSolveState::Optimal {
                cost,
                primal_flows,
                side_duals,
                ..
            } = master.solve_phase2().unwrap()
            else {
                panic!()
            };
            assert_eq!(primal_flows[&0], 2f64.powi(-22));
            assert_eq!(primal_flows[&id], required / factor);
            assert_eq!(cost, required * price / factor);
            assert_eq!(side_duals, [price / factor]);
        }
    }

    #[test]
    fn an_empty_master_may_need_a_column_for_a_side_row_alone() {
        let data = BalanceModel::new_simple(Flow::<usize>::default(), AIndexMap::default())
            .with_strict_source(true);
        let rows = [SideRow {
            cost_weight: 0.,
            min: None,
            max: Some(-2.),
            penalty: None,
            activities: Flow::default(),
            supplies: Flow::default(),
        }];
        let mut master = HighsColumnGenMaster::from_seed_with_side_rows(&data, &rows).unwrap();
        master.use_compact_phase_one();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
        assert_eq!(master.solve_phase1().unwrap().side_duals, [-1.]);
        master
            .add_flow_with_side_rows(1, Flow::default(), 6., &[-2.])
            .unwrap();
        let MasterSolveState::Optimal {
            cost, side_duals, ..
        } = master.solve_phase2().unwrap()
        else {
            panic!()
        };
        assert_eq!(cost, 6.);
        assert_eq!(side_duals, [-3.]);
    }

    #[test]
    fn an_exact_coproduct_needs_its_consumer_even_when_both_columns_arrive_late() {
        let outputs = Flow::from_iter([("product", 1.), ("link", 2.), ("surplus", 3.)]);
        let use_link = Flow::from_iter([("link", -1.)]);
        let mut data =
            BalanceModel::new_simple(Flow::from_iter([("product", 1.)]), AIndexMap::default())
                .with_strict_source(true);
        data.exact_balance.extend(["link", "product"]);
        // Even a caller-supplied free-surplus filter cannot drop an exact row.
        let mut master = HighsColumnGenMaster::from_seed_with_useful_rows(
            &data,
            Some(AIndexSet::from_iter(["product"])),
        )
        .unwrap();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
        master.add_flow(1, outputs, 5.).unwrap();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));
        master.add_flow(2, use_link, 3.).unwrap();
        let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
            panic!("a consumer is now available");
        };
        assert_eq!(cost, 11.);
    }

    #[test]
    fn empty_seed_prices_the_first_delayed_producer() {
        for demand in [0., 3.] {
            let data = BalanceModel::new_simple(
                Flow::from_iter([("product", demand)]),
                AIndexMap::default(),
            )
            .with_strict_source(true);
            let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
            let result = master.solve_phase2().unwrap();
            if demand == 0. {
                assert!(matches!(result, MasterSolveState::Optimal { cost: 0., .. }));
            } else {
                assert!(matches!(result, MasterSolveState::Infeasible));
                let phase = master.solve_phase1().unwrap();
                assert_eq!(phase.artificial_sum, demand);
                assert_eq!(phase.effective_duals["product"], 1.);
            }
            master
                .add_flow(0, Flow::from_iter([("product", 1.)]), 2.)
                .unwrap();
            let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
                panic!("delayed producer was not admitted");
            };
            assert_eq!(cost, 2. * demand);
        }
    }

    #[test]
    fn explicit_targets_override_the_absence_of_a_balance_row() {
        // Indicators are not balanced by default. Once explicitly targeted,
        // they must also be priced on columns entering after the first solve.
        let mut data = BalanceModel::new_simple(
            Flow::from_iter([("pollution", 6.)]),
            AIndexMap::from_iter([(0, (Flow::from_iter([("pollution", 2.)]), 8.))]),
        )
        .with_strict_source(true);
        data.unconstrained.insert("pollution");
        assert_eq!(data.clone().solve().get_cost(), Some(24.));
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        let MasterSolveState::Optimal {
            cost,
            effective_duals,
            ..
        } = master.solve_phase2().unwrap()
        else {
            panic!("explicit target was dropped from seed");
        };
        assert_eq!(cost, 24.);
        assert_eq!(effective_duals["pollution"], 4.);
        master
            .add_flow(1, Flow::from_iter([("pollution", 3.)]), 3.)
            .unwrap();
        let MasterSolveState::Optimal {
            cost, primal_flows, ..
        } = master.solve_phase2().unwrap()
        else {
            panic!("explicit target was dropped from added column");
        };
        assert_eq!(cost, 6.);
        assert_eq!(primal_flows[&1], 2.);
    }

    #[test]
    fn explicit_indicators_can_be_supplied_and_disposed_of() {
        for target in [-2., 3.] {
            let mut data = BalanceModel::<_, usize>::new_simple(
                Flow::from_iter([("emission", target)]),
                AIndexMap::default(),
            )
            .with_strict_source(true);
            data.unconstrained.insert("emission");
            data.sources.insert("emission", 5.);
            data.sinks.insert("emission", 7.);
            let reference = data.clone().solve().get_cost().unwrap();
            let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
            let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
                panic!("source/sink did not contribute to target");
            };
            assert_eq!(cost, reference);
        }
    }

    #[test]
    fn zero_weights_do_not_open_ports_in_seed_or_delayed_columns() {
        let mut data = BalanceModel::new_simple(
            Flow::from_iter([("product", 1.)]),
            AIndexMap::from_iter([(0, (Flow::from_iter([("product", 1.), ("input", -1.)]), 7.))]),
        )
        .with_strict_source(true);
        for weight in [0., -0.] {
            data.target[0].coefficients.insert("input", weight);
            assert_eq!(data.clone().solve().get_cost(), None);
            let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
            assert_eq!(master.num_rows(), 2);
            assert!(matches!(
                master.solve_phase2().unwrap(),
                MasterSolveState::Infeasible
            ));
            master
                .add_flow(1, Flow::from_iter([("input", 1.)]), 3.)
                .unwrap();
            let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
                panic!("delayed producer must restore feasibility");
            };
            assert_eq!(cost, 10.);
        }
        // Inventory can still be left open deliberately. Both model
        // builders must honor that declaration independently of weights.
        data.unconstrained.insert("input");
        assert_eq!(data.clone().solve().get_cost(), Some(7.));
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        assert_eq!(master.num_rows(), 1);
        let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
            panic!("an explicit indicator should have no material row");
        };
        assert_eq!(cost, 7.);
    }

    #[test]
    fn phase_one_prices_a_forced_exact_coproduct_with_free_surplus_elsewhere() {
        let mut data = BalanceModel::new_simple(
            AIndexMap::from_iter([("target", 1.)]),
            AIndexMap::from_iter([(
                1,
                (
                    Flow::from_iter([("target", 1.), ("link", 1.), ("surplus", 3.)]),
                    2.,
                ),
            )]),
        )
        .with_strict_source(true);
        data.activities.fix(&1, Some(1.)).unwrap();
        data.strict_sink = false;
        data.exact_balance.insert("link");
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        master.use_compact_phase_one();
        let state = master.solve_phase1().unwrap();
        assert!((state.artificial_sum - 1.).abs() < 1e-9);
        assert!(state.effective_duals["link"] < 0.);
        master
            .add_flow(2, Flow::from_iter([("link", -1.)]), 5.)
            .unwrap();
        assert!(master.solve_phase1().unwrap().artificial_sum < 1e-9);
        let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
            panic!("the consumer must allow the fixed producer to run");
        };
        assert_eq!(cost, 7.);
    }

    #[test]
    fn phase_one_can_repair_forced_imbalance() {
        let mut data = BalanceModel::new_simple(
            AIndexMap::from_iter([("target", 1.0)]),
            AIndexMap::from_iter([(1, (Flow::from_iter([("target", 1.0), ("waste", 1.0)]), 1.0))]),
        )
        .with_strict_source(true);
        data.strict_sink = true;
        for fixed in [None, Some(1.0)] {
            data.activities.fix(&1, fixed).unwrap();
            let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
            master.use_compact_phase_one();
            let state = master.solve_phase1().unwrap();
            assert!((state.artificial_sum - 1.0).abs() < 1e-9);
            assert!(state.effective_duals["waste"] < 0.0);
            master
                .add_flow(2, Flow::from_iter([("waste", -1.0)]), 1.0)
                .unwrap();
            assert!(master.solve_phase1().unwrap().artificial_sum < 1e-9);
        }
    }

    #[test]
    fn fixed_seed_survives_reoptimization_with_overlapping_targets() {
        let mut data = BalanceModel::new_simple(
            AIndexMap::from_iter([("a", 5.0), ("b", 1.0)]),
            AIndexMap::from_iter([
                (1, (Flow::from_iter([("a", 1.0)]), 8.0)),
                (2, (Flow::from_iter([("b", 1.0)]), 2.0)),
                (3, (Flow::from_iter([("a", 1.0)]), 4.0)),
            ]),
        )
        .with_strict_source(true);
        data.target[0].coefficients.insert("b", 1.0);
        data.activities.fix(&1, Some(1.0)).unwrap();
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        master.use_primal_reoptimization();
        let MasterSolveState::Optimal { cost, .. } = master.solve_phase2().unwrap() else {
            panic!()
        };
        assert!((cost - 22.0).abs() < 1e-9);
        master
            .add_flow(4, Flow::from_iter([("a", 1.0), ("b", 1.0)]), 1.0)
            .unwrap();
        for fresh in [false, true] {
            master.set_prefer_fresh_presolve(fresh);
            let MasterSolveState::Optimal {
                cost, primal_flows, ..
            } = master.solve_phase2().unwrap()
            else {
                panic!()
            };
            assert!((cost - 17.0).abs() < 1e-9);
            assert_eq!(primal_flows[&1], 1.0);
        }
        data.activities.fix(&1, Some(-1.0)).unwrap();
        assert!(HighsColumnGenMaster::from_seed(&data).is_err());
    }

    #[test]
    fn phase2_dual_sign_and_incremental_add_col() {
        let mut flows: AIndexMap<u32, (Flow<&'static str>, f64)> = AIndexMap::default();
        let mut slow: Flow<&'static str> = AIndexMap::default();
        slow.insert("A", -1.0);
        slow.insert("B", 1.0);
        flows.insert(1, (slow, 10.0));

        let mut target: Flow<&'static str> = AIndexMap::default();
        target.insert("B", 1.0);

        let mut data = BalanceModel::new_simple(target, flows);
        data.sources.insert("A", 1.0);
        data.strict_source = true;

        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        let state = master.solve_phase2().unwrap();
        let MasterSolveState::Optimal {
            cost,
            effective_duals,
            ..
        } = state
        else {
            panic!("expected Optimal");
        };
        assert!((cost - 11.0).abs() < 1e-9, "cost={cost}");
        let pi_a = effective_duals.get(&"A").copied().unwrap_or(0.0);
        let pi_b = effective_duals.get(&"B").copied().unwrap_or(0.0);
        assert!((pi_a - 1.0).abs() < 1e-9, "pi_a={pi_a}");
        assert!((pi_b - 11.0).abs() < 1e-9, "pi_b={pi_b}");

        let rc = 2.0 - (pi_b * 1.0 + pi_a * (-1.0));
        assert!((rc - (-8.0)).abs() < 1e-9, "rc={rc}");

        let mut fast: Flow<&'static str> = AIndexMap::default();
        fast.insert("A", -1.0);
        fast.insert("B", 1.0);
        master.add_flow(2, fast, 2.0).unwrap();

        let state2 = master.solve_phase2_sparse().unwrap();
        let MasterSolveState::Optimal {
            cost: cost2,
            primal_flows,
            ..
        } = state2
        else {
            panic!("expected Optimal after add_flow");
        };
        assert_eq!(primal_flows.len(), 1);
        assert_eq!(primal_flows[&2], 1.0);
        assert!((cost2 - 3.0).abs() < 1e-9, "cost2={cost2}");
    }

    #[test]
    fn fresh_presolve_preserves_duals_of_rows_discovered_after_targets() {
        let flows = [(1, ([("target", 1.0)].into_iter().collect(), 20.0))]
            .into_iter()
            .collect();
        let target = [("target", 1.0)].into_iter().collect();
        let data = BalanceModel::new_simple(target, flows).with_strict_source(true);
        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        master.set_prefer_fresh_presolve(true);
        master
            .add_flow(
                2,
                [("new", -1.0), ("target", 1.0)].into_iter().collect(),
                3.0,
            )
            .unwrap();
        master
            .add_flow(3, [("new", 1.0)].into_iter().collect(), 2.0)
            .unwrap();

        for fresh in [true, false] {
            master.set_prefer_fresh_presolve(fresh);
            let MasterSolveState::Optimal {
                cost,
                effective_duals,
                primal_flows,
                ..
            } = master.solve_phase2().unwrap()
            else {
                panic!("expected an optimum")
            };
            assert!((cost - 5.0).abs() < 1e-9);
            assert!((effective_duals["target"] - 5.0).abs() < 1e-9);
            assert!((effective_duals["new"] - 2.0).abs() < 1e-9);
            assert!((primal_flows[&2] - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn phase1_recovers_missing_quality_tier_like_1000_percent_mod() {
        let mut flows: AIndexMap<u32, (Flow<&'static str>, f64)> = AIndexMap::default();
        let mut empty_slot: Flow<&'static str> = AIndexMap::default();
        empty_slot.insert("raw", -1.0);
        empty_slot.insert("A", 1.0);
        flows.insert(1, (empty_slot, 1.0));

        let mut pure_qual: Flow<&'static str> = AIndexMap::default();
        pure_qual.insert("raw", -1.0);
        pure_qual.insert("C", 1.0);
        flows.insert(2, (pure_qual, 1.0));

        let mut target: Flow<&'static str> = AIndexMap::default();
        target.insert("B", 1.0);

        let mut data = BalanceModel::new_simple(target, flows);
        data.sources.insert("raw", 1.0);
        data.strict_source = true;

        let mut master = HighsColumnGenMaster::from_seed(&data).unwrap();
        assert!(matches!(
            master.solve_phase2().unwrap(),
            MasterSolveState::Infeasible
        ));

        let p1 = master.solve_phase1().unwrap();
        assert!((p1.artificial_sum - 1.0).abs() < 1e-9);
        let y_b = p1.effective_duals.get(&"B").copied().unwrap_or(0.0);
        assert!((y_b - 1.0).abs() < 1e-9, "y_b={y_b}");

        let y_raw = p1.effective_duals.get(&"raw").copied().unwrap_or(0.0);
        let y_c = p1.effective_duals.get(&"C").copied().unwrap_or(0.0);
        let rc_p1 = 0.0 - (y_b * 0.1 + y_c * 0.9 + y_raw * (-1.0));
        assert!(
            rc_p1 < -1e-6,
            "Phase I reduced cost should be negative: {rc_p1}"
        );

        let mut mixed: Flow<&'static str> = AIndexMap::default();
        mixed.insert("raw", -1.0);
        mixed.insert("B", 0.1);
        mixed.insert("C", 0.9);
        master.add_flow(3, mixed, 1.0).unwrap();

        let p1_after = master.solve_phase1().unwrap();
        assert!(p1_after.artificial_sum < 1e-9, "now feasible");

        let state2 = master.solve_phase2().unwrap();
        let MasterSolveState::Optimal { cost, .. } = state2 else {
            panic!("expected Optimal");
        };
        assert!((cost - 20.0).abs() < 1e-9, "cost={cost}");
    }

    #[test]
    fn useful_rows_skips_surplus_only_rows_and_preserves_optimum() {
        let mut flows: AIndexMap<u32, (Flow<&'static str>, f64)> = AIndexMap::default();
        flows.insert(
            1,
            (
                [("raw", -1.0), ("target", 1.0), ("unused_byproduct", 5.0)]
                    .into_iter()
                    .collect(),
                4.0,
            ),
        );
        let mut data = BalanceModel::new_simple([("target", 1.0)].into_iter().collect(), flows);
        data.sources.insert("raw", 2.0);
        data.strict_source = true;
        data.strict_sink = false;

        let useful: AIndexSet<&'static str> = ["target", "raw"].into_iter().collect();
        let mut master =
            HighsColumnGenMaster::from_seed_with_useful_rows(&data, Some(useful)).unwrap();
        // 仅保留 raw + target 两行，跳过 unused_byproduct 纯盈余行
        assert_eq!(master.num_rows(), 2);

        master
            .add_flow(
                2,
                [("raw", -1.0), ("target", 1.0), ("another_unused", 3.0)]
                    .into_iter()
                    .collect(),
                1.0,
            )
            .unwrap();
        assert_eq!(master.num_rows(), 2);

        let MasterSolveState::Optimal {
            cost,
            effective_duals,
            ..
        } = master.solve_phase2().unwrap()
        else {
            panic!("expected Optimal");
        };
        assert!((cost - 3.0).abs() < 1e-9, "cost={cost}");
        assert!((effective_duals["target"] - 3.0).abs() < 1e-9);
        assert!((effective_duals["raw"] - 2.0).abs() < 1e-9);
    }
}
