//! Production balances, target membership and external supplies.
//! This adapter makes all boundary decisions before the numerical kernel runs.
mod readout;
#[cfg(test)]
mod trade_tests;
use readout::Output;
pub use readout::PreparedTargets;

use crate::ports::{Port, Ports};
use metatorio_solver::matrix::{Bounds, ColumnId, ColumnRange, Matrix, RowId, SparseRow};
use metatorio_solver::{AIndexMap, AIndexSet, CompensatedSum, IndexKey, Sparse as Flow};
use metatorio_solver::{Error, SolveReport};
use std::time::Instant;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct TargetSpec<I: IndexKey> {
    pub constant: f64,
    pub coefficients: Flow<I>,
}

#[derive(Debug, Clone)]
pub struct FlowSpec<I: IndexKey> {
    pub coefficients: Flow<I>,
    pub cost: f64,
    pub fixed: Option<f64>, // 如果是Some(v)，表示这个原始变量必须是v
}

impl<I: IndexKey> FlowSpec<I> {
    /// A nonnegative activity without a fixed throughput.
    pub fn variable(coefficients: Flow<I>, cost: f64) -> Self {
        Self {
            coefficients,
            cost,
            fixed: None,
        }
    }
}

/// 完整 LP 的维度（包含外部供需变量）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProblemSize {
    pub variables: usize,
    pub constraints: usize,
}

/// Both primal flows and projected target prices may involve cancellation.
/// Use the result map's insertion order as the only index into the sums.
pub(crate) fn totals<'a, I: IndexKey>(
    terms: impl IntoIterator<Item = (&'a I, f64)>,
) -> Result<Flow<I>, Error> {
    let mut out = Flow::default();
    let mut sums = Vec::<CompensatedSum>::new();
    for (key, value) in terms {
        let i = out.get_index_of(key).unwrap_or_else(|| {
            sums.push(CompensatedSum::default());
            out.insert_full(key.clone(), 0.).0
        });
        sums[i].add(value);
    }
    for ((key, total), sum) in out.iter_mut().zip(sums) {
        *total = sum.value();
        if !total.is_finite() {
            return Err(Error::Str(format!(
                "non-finite production projection for {key:?}"
            )));
        }
    }
    Ok(out)
}

/// A positive amount on one explicit purchase or disposal column.
#[derive(Debug, Clone, PartialEq)]
pub struct Trade<I> {
    pub resource: I,
    pub amount: f64,
    /// Signed total at this port's declared unit cost, including zero or revenue.
    pub cost: f64,
}

/// Capture all three blocks at assembly time. Study variables appended later
/// (e.g. a soft budget) are outside the disposal block.
#[derive(Debug)]
pub(crate) struct Columns<I> {
    pub activities: ColumnRange,
    pub supplies: ColumnRange,
    disposals: ColumnRange,
    /// Missing providers discovered while the full catalogue was present.
    /// A zero-load producer is still a declaration.
    open_inputs: Vec<I>,
}

/// Choose the readout only after solving. Pruning an idle candidate at
/// assembly would change declarations, prices and even feasibility.
#[derive(Clone, Copy)]
pub(crate) enum Readout {
    Full,
    Support,
}

impl<I: IndexKey> Columns<I> {
    pub(crate) fn decode<R: IndexKey>(
        &self,
        sol: metatorio_solver::LpSolution,
        data: &BalanceModel<I, R>,
        readout: Readout,
    ) -> Result<ProductionSolution<I, R>, Error> {
        self.project(
            sol,
            readout,
            data.flows.keys(),
            |i| data.sources.get_index(i),
            |i| data.sinks.get_index(i),
            |_, quantities| {
                let rows = data.flows.values().zip(quantities);
                totals(
                    rows.filter(|(_, x)| matches!(readout, Readout::Full) || **x != 0.)
                        .flat_map(|(flow, &x)| {
                            flow.coefficients
                                .iter()
                                .map(move |(item, &c)| (item, c * x))
                        }),
                )
            },
        )
    }

    fn project<'a, R: IndexKey>(
        &self,
        sol: metatorio_solver::LpSolution,
        readout: Readout,
        keys: impl ExactSizeIterator<Item = &'a R>,
        source: impl Fn(usize) -> Option<(&'a I, &'a f64)>,
        sink: impl Fn(usize) -> Option<(&'a I, &'a f64)>,
        read: impl FnOnce(&metatorio_solver::LpSolution, &[f64]) -> Result<Flow<I>, Error>,
    ) -> Result<ProductionSolution<I, R>, Error> {
        let values = |range: ColumnRange| {
            range.values(&sol).ok_or(Error::Other(
                "point does not belong to this production model",
            ))
        };
        let quantities = values(self.activities)?;
        if quantities.len() != keys.len() {
            return Err(Error::Other("production activity count mismatch"));
        }
        let purchases = trades(values(self.supplies)?, source)?;
        let disposals = trades(values(self.disposals)?, sink)?;
        let prim = match readout {
            // The report also counts purchases and auxiliary columns.
            // Use it only as a capacity hint, never to decide membership.
            Readout::Support
                if sol.report.columns.nonzero < quantities.len() || quantities.contains(&0.) =>
            {
                let mut active = Flow::with_capacity_and_hasher(
                    sol.report.columns.nonzero.min(quantities.len()),
                    Default::default(),
                );
                active.extend(
                    keys.zip(quantities)
                        .filter(|(_, x)| **x != 0.)
                        .map(|(key, &x)| (key.clone(), x)),
                );
                active
            }
            _ => keys.cloned().zip(quantities.iter().copied()).collect(),
        };
        let sum = read(&sol, quantities)?;
        Ok(ProductionSolution::Solved {
            prim,
            sum,
            purchases,
            disposals,
            open_inputs: self.open_inputs.clone(),
            cost: sol.cost,
            report: sol.report,
        })
    }
}

/// Scan a contiguous slice of primal values. Only active ports need their
/// resource and price, so a warm read never copies the entire supply table.
fn trades<'a, I: IndexKey>(
    values: &[f64],
    port: impl Fn(usize) -> Option<(&'a I, &'a f64)>,
) -> Result<Vec<Trade<I>>, Error> {
    let mut active = Vec::new();
    for (i, &amount) in values.iter().enumerate() {
        if amount <= 0. {
            continue;
        }
        let (resource, &unit) = port(i).ok_or(Error::Other("missing production port"))?;
        let cost = amount * unit;
        if !cost.is_finite() {
            return Err(Error::Str(format!(
                "non-finite trade cost for {resource:?}"
            )));
        }
        active.push(Trade {
            resource: resource.clone(),
            amount,
            cost,
        });
    }
    Ok(active)
}

#[derive(Debug, Clone)]
pub struct BalanceModel<I, R>
where
    I: IndexKey,
    R: IndexKey,
{
    /// Each expression is an equality. Only nonzero terms replace the
    /// ordinary balance for an item. An empty equality still constrains its RHS.
    pub target: Vec<TargetSpec<I>>,
    pub flows: AIndexMap<R, FlowSpec<I>>,
    /// Nonnegative purchase quantities, each contributing +1 at its unit cost.
    pub sources: Flow<I>,
    /// Nonnegative disposal quantities, each contributing −1 at its unit
    /// cost. A negative cost represents sale revenue. Simultaneous purchase
    /// and sale are allowed. Free surplus disposal, when enabled, remains
    /// available in addition to these explicit transactions.
    pub sinks: Flow<I>,
    /// When false, omit ordinary material balances with no declared
    /// provider. A positive coefficient on a fixed-zero flow still counts
    /// as a declaration. Delayed catalogues require strict supply.
    pub strict_source: bool,
    /// Require equality for every material balance that is present.
    pub strict_sink: bool,
    /// Indicators do not have ordinary material balances. Explicit target
    /// expressions can still constrain them.
    pub unconstrained: AIndexSet<I>,
    /// Rows which cannot discard surplus even when ordinary co-products can.
    /// Explicit targets still own their rows. This does not invent providers
    /// or alter the loose-source policy for inputs with no producer.
    pub exact_balance: AIndexSet<I>,
    /// 项目级 LP 后端；默认优先选用 HiGHS（随编译启用的 feature 回退）。
    pub solver: metatorio_solver::LpSolver,
}

/// Machine-readable status, independent of translated diagnostic text.
/// Only `Infeasible` reports a conflict in the assembled constraints.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "kebab-case")]
pub enum FailureReason {
    #[default]
    NotRun,
    Infeasible,
    Unbounded,
    InvalidModel,
    UnsupportedModel,
    /// A bounded search exhausted its declared iteration or coverage limit.
    Incomplete,
    /// No terminal mathematical status was established. This includes
    /// cancellation, a failed numerical check or a failed result projection.
    Backend,
}

impl From<&Error> for FailureReason {
    fn from(error: &Error) -> Self {
        match error {
            Error::Infeasible => Self::Infeasible,
            Error::Unbounded => Self::Unbounded,
            Error::UnsupportedModel(_) => Self::UnsupportedModel,
            Error::IncompletePricing { .. } => Self::Incomplete,
            Error::Other(_) | Error::Str(_) => Self::Backend,
        }
    }
}

impl FailureReason {
    /// Classify a failure before the LP has been handed to any backend.
    /// Cancellation cannot establish that the input model is invalid.
    pub fn during_assembly(error: &Error) -> Self {
        match Self::from(error) {
            Self::Backend if metatorio_tasks::check_cancelled().is_ok() => Self::InvalidModel,
            reason => reason,
        }
    }
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum ProductionSolution<I, R> {
    Solved {
        /// Quantities in declaration order. Explicit support reads omit
        /// exactly zero activities, including their keys.
        prim: Flow<R>,
        /// Net production before outside transactions. A support read
        /// visits resources in first active use order and omits resources
        /// touched only by idle activities. Exact cancellations remain.
        sum: Flow<I>,
        /// Positive purchases in declaration order, including zero-price inputs.
        purchases: Vec<Trade<I>>,
        /// Positive explicit disposals in declaration order. Free surplus from
        /// an inequality is not a transaction.
        disposals: Vec<Trade<I>>,
        /// Ordinary input keys for which the closed catalogue explicitly
        /// omitted the material row. Absence of a purchase is not evidence.
        open_inputs: Vec<I>,
        cost: f64,
        /// 本次求解的剪枝/后端记录（见 [`SolveReport`]）。
        report: SolveReport,
    },
    NotSolved {
        reason: FailureReason,
        /// Structural missing directions, including disconnected single-item
        /// demands. An unused alternative may contribute a hint too.
        no_provider: Vec<I>,
        no_consumer: Vec<I>,
        description: String,
    },
}

impl<I, R> Default for ProductionSolution<I, R>
where
    I: IndexKey,
    R: IndexKey,
{
    fn default() -> Self {
        ProductionSolution::NotSolved {
            reason: FailureReason::NotRun,
            no_provider: vec![],
            no_consumer: vec![],
            description: "未求解".to_string(),
        }
    }
}

impl<I, R> ProductionSolution<I, R>
where
    I: IndexKey,
    R: IndexKey,
{
    pub fn get_prim_of(&self, i: &R) -> Option<f64> {
        match self {
            ProductionSolution::Solved { prim, .. } => prim.get(i).cloned(),
            _ => None,
        }
    }

    pub fn get_cost(&self) -> Option<f64> {
        match self {
            ProductionSolution::Solved { cost, .. } => Some(*cost),
            _ => None,
        }
    }

    pub fn get_sum(&self) -> Option<&Flow<I>> {
        match self {
            ProductionSolution::Solved { sum, .. } => Some(sum),
            _ => None,
        }
    }

    pub fn get_sum_of(&self, i: &I) -> Option<f64> {
        match self {
            ProductionSolution::Solved { sum, .. } => sum.get(i).cloned(),
            _ => None,
        }
    }
}

/// Application projection and the model compiled in one pass over the flows.
pub(crate) struct Assembly<I> {
    pub matrix: Matrix,
    pub columns: Columns<I>,
    pub balances: AIndexMap<I, RowId>,
    pub targets: Vec<RowId>,
    pub no_providers: AIndexSet<I>,
    pub no_consumers: AIndexSet<I>,
}

/// The same structural hints apply with and without additional budget rows.
/// A failed numerical solve or an unbounded objective establishes no shortage.
pub(crate) fn missing_directions<I>(
    error: &Error,
    providers: AIndexSet<I>,
    consumers: AIndexSet<I>,
) -> (Vec<I>, Vec<I>) {
    if matches!(error, Error::Infeasible) {
        (
            providers.into_iter().collect(),
            consumers.into_iter().collect(),
        )
    } else {
        Default::default()
    }
}

struct Balance {
    row: SparseRow,
    directions: Directions,
}

#[derive(Clone, Copy, Default)]
struct Directions {
    // A declared producer prevents a free import even at fixed load zero.
    // Only a column capable of running is evidence for either direction.
    declared_supply: bool,
    supply: bool,
    consumption: bool,
}

impl Directions {
    fn observe(&mut self, weight: f64, active: bool) {
        self.declared_supply |= weight > 0.;
        self.supply |= active && weight > 0.;
        self.consumption |= active && weight < 0.;
    }

    fn check<I: IndexKey>(
        self,
        key: &I,
        bound: Bounds,
        missing: &mut AIndexSet<I>,
        excess: &mut AIndexSet<I>,
    ) {
        if self.consumption && !self.supply {
            missing.insert(key.clone());
        }
        if bound.upper == 0. && self.supply && !self.consumption {
            excess.insert(key.clone());
        }
    }
}

impl Balance {
    fn new(matrix: &Matrix) -> Self {
        Self {
            row: matrix.sparse_row(),
            directions: Directions::default(),
        }
    }
    fn add(&mut self, column: ColumnId, weight: f64, active: bool) -> Result<(), Error> {
        self.row.add(column, weight)?;
        self.directions.observe(weight, active);
        Ok(())
    }
}

impl<I, R> BalanceModel<I, R>
where
    I: IndexKey,
    R: IndexKey,
{
    pub fn new_simple(target: Flow<I>, flows: AIndexMap<R, (Flow<I>, f64)>) -> Self {
        let mut model = Self::from_targets(target);
        model.flows = flows
            .into_iter()
            .map(|(id, (flow, cost))| (id, FlowSpec::variable(flow, cost)))
            .collect();
        model
    }

    /// Begin with direct orders. Producers can fill the final column map
    /// in place instead of materializing and rehashing an intermediate one.
    pub fn from_targets(target: Flow<I>) -> Self {
        Self {
            target: target
                .into_iter()
                .map(|(item_id, constant)| TargetSpec {
                    constant,
                    coefficients: [(item_id, 1.0)].into_iter().collect(),
                })
                .collect(),
            flows: AIndexMap::default(),
            sources: AIndexMap::default(),
            sinks: AIndexMap::default(),
            strict_source: false,
            strict_sink: false,
            unconstrained: AIndexSet::default(),
            exact_balance: AIndexSet::default(),
            solver: metatorio_solver::LpSolver::default(),
        }
    }

    pub fn with_solver(mut self, solver: metatorio_solver::LpSolver) -> Self {
        self.solver = solver;
        self
    }

    /// Set the complete list. Use `model.sources.extend(...)` to append.
    pub fn with_sources(mut self, sources: Flow<I>) -> Self {
        self.sources = sources;
        self
    }

    /// Set the complete list. Use `model.sinks.extend(...)` to append.
    pub fn with_sinks(mut self, sinks: Flow<I>) -> Self {
        self.sinks = sinks;
        self
    }

    pub fn with_strict_source(mut self, strict: bool) -> Self {
        self.strict_source = strict;
        self
    }

    pub fn with_strict_sink(mut self, strict: bool) -> Self {
        self.strict_sink = strict;
        self
    }

    /// A nonzero, single-item expression requires a particular direction.
    /// A weighted basket in general does not require any one member.
    fn disconnected_targets(
        &self,
        directions: impl Fn(&I) -> Option<Directions>,
        missing: &mut AIndexSet<I>,
        excess: &mut AIndexSet<I>,
    ) {
        for target in &self.target {
            let mut terms = target.coefficients.iter().filter(|(_, c)| **c != 0.);
            if target.constant != 0.
                && let Some((item, &coef)) = terms.next()
                && terms.next().is_none()
                && let Some(row) = directions(item)
            {
                // Use signs directly. A ratio of unlike units could overflow.
                if coef.is_sign_positive() == target.constant.is_sign_positive() {
                    if !row.supply {
                        missing.insert(item.clone());
                    }
                } else if !row.consumption {
                    excess.insert(item.clone());
                }
            }
        }
    }

    /// Intersect a signed Phase I certificate with actual structural gaps.
    /// A price can propagate through a whole chain of working activities.
    /// The caller must also exclude directions available in delayed families.
    /// Track directions only for priced keys. No matrix is built here.
    pub fn phase_one_gaps(&self, prices: &Flow<I>) -> Result<(AIndexSet<I>, AIndexSet<I>), Error> {
        let ports = Ports::new(self)?;
        let mut directions = vec![Directions::default(); prices.len()];
        for (i, spec) in self.flows.values().enumerate() {
            if i.is_multiple_of(4096) {
                metatorio_tasks::check_cancelled().map_err(Error::Str)?;
            }
            let active = spec.bounds()?.upper > 0.;
            for (key, &weight) in &spec.coefficients {
                if let Some(index) = prices.get_index_of(key) {
                    directions[index].observe(weight, active);
                }
            }
        }
        for (key, d) in prices.keys().zip(&mut directions) {
            if self.sources.contains_key(key) {
                d.observe(1., true);
            }
            if self.sinks.contains_key(key) {
                d.observe(-1., true);
            }
        }
        let mut missing = AIndexSet::default();
        let mut excess = AIndexSet::default();
        self.disconnected_targets(
            |k| prices.get_index_of(k).map(|i| directions[i]),
            &mut missing,
            &mut excess,
        );
        for (key, d) in prices.keys().zip(directions) {
            if (self.strict_source || d.declared_supply)
                && let Port::Material(bound) = ports.classify(key)
            {
                d.check(key, bound, &mut missing, &mut excess);
            }
        }
        missing.retain(|k| prices.get(k).is_some_and(|&p| p > 0.));
        excess.retain(|k| prices.get(k).is_some_and(|&p| p < 0.));
        Ok((missing, excess))
    }

    /// Project the production boundary into an ordinary sparse LP. Target
    /// membership with a nonzero coefficient declares an order port.
    /// An indicator has no implicit balance. Unpriced missing inputs are a
    /// policy of the closed manual catalogue, never an LP presolve rule.
    pub(crate) fn assemble(&self, phase: impl Fn(&str, usize)) -> Result<Assembly<I>, Error> {
        self.compile(phase, None)
    }

    fn compile(
        &self,
        phase: impl Fn(&str, usize),
        mut outputs: Option<&mut Vec<(I, Output)>>,
    ) -> Result<Assembly<I>, Error> {
        let ports = Ports::new(self)?;
        let mut matrix = Matrix::new();
        let mut rows = AIndexMap::<I, Balance>::default();
        let mut early_zeros = AIndexMap::default();
        // Each immutable input map already owns the key → position index.
        // Build complete contiguous blocks in that same order, including
        // fixed and zero-coefficient columns.
        for (i, spec) in self.flows.values().enumerate() {
            if i.is_multiple_of(4096) {
                metatorio_tasks::check_cancelled().map_err(Error::Str)?;
            }
            let bounds = spec.bounds()?;
            let column = matrix.column(bounds, spec.cost)?;
            for (item, &weight) in &spec.coefficients {
                if weight == 0. {
                    if outputs.is_some() && !rows.contains_key(item) {
                        // It appears in the report before the next physical
                        // row but must not create or reorder an LP constraint.
                        early_zeros.entry(item).or_insert(rows.len());
                    }
                    continue;
                }
                if let Some(r) = rows.get_mut(item) {
                    r.add(column, weight, bounds.upper > 0.)?;
                } else {
                    let mut balance = Balance::new(&matrix);
                    balance.add(column, weight, bounds.upper > 0.)?;
                    rows.insert(item.clone(), balance);
                }
            }
        }
        let flow_vars = matrix.column_range(0..matrix.num_columns())?;
        let physical_rows = rows.len();
        if let Some(outputs) = &mut outputs {
            outputs.reserve_exact(physical_rows);
        }
        phase("variables-ready", flow_vars.len());
        for (item, &cost) in &self.sources {
            let id = matrix.column(Bounds::NONNEGATIVE, cost)?;
            rows.entry(item.clone())
                .or_insert_with(|| Balance::new(&matrix))
                .add(id, 1., true)?;
        }
        let source_vars = matrix.column_range(flow_vars.len()..matrix.num_columns())?;
        let first_sink = matrix.num_columns();
        for (item, &cost) in &self.sinks {
            let id = matrix.column(Bounds::NONNEGATIVE, cost)?;
            rows.entry(item.clone())
                .or_insert_with(|| Balance::new(&matrix))
                .add(id, -1., true)?;
        }
        let sink_vars = matrix.column_range(first_sink..matrix.num_columns())?;
        phase("balances-ready", rows.len());
        let mut no_providers = AIndexSet::default();
        let mut no_consumers = AIndexSet::default();
        let mut targets = Vec::with_capacity(self.target.len());
        let mut expressions: Vec<_> = self.target.iter().map(|_| matrix.sparse_row()).collect();
        let mut balances = AIndexMap::default();
        let mut open_inputs = Vec::new();
        self.disconnected_targets(
            |k| Some(rows.get(k).map(|r| r.directions).unwrap_or_default()),
            &mut no_providers,
            &mut no_consumers,
        );
        for (index, (key, balance)) in rows.into_iter().enumerate() {
            let output = match ports.classify(&key) {
                Port::Target(terms) => {
                    if let [(index, 1.)] = terms
                        && self.target[*index].coefficients.len() == 1
                    {
                        // A simple target is the balance itself. Only composite
                        // or overlapping targets need an additional weighted row.
                        expressions[*index] = balance.row;
                        Output::Target(*index)
                    } else {
                        for &(index, weight) in terms {
                            expressions[index].add_scaled(&balance.row, weight)?;
                        }
                        Output::Other(balance.row)
                    }
                }
                Port::Material(bound)
                    if self.strict_source || balance.directions.declared_supply =>
                {
                    balance
                        .directions
                        .check(&key, bound, &mut no_providers, &mut no_consumers);
                    let id = matrix.submit(bound, balance.row)?;
                    if outputs.is_none() {
                        balances.insert(key, id);
                        continue;
                    }
                    Output::Stored(id)
                }
                Port::Material(_) => {
                    open_inputs.push(key.clone());
                    Output::Other(balance.row)
                }
                Port::Indicator => Output::Other(balance.row),
            };
            // A source-only or sink-only port has no physical flow to report.
            if index < physical_rows
                && let Some(outputs) = &mut outputs
            {
                outputs.push((key, output));
            }
        }
        if !early_zeros.is_empty()
            && let Some(outputs) = outputs
        {
            readout::insert_zeros(outputs, early_zeros);
        }
        for (expr, t) in expressions.into_iter().zip(&self.target) {
            targets.push(matrix.submit(Bounds::fixed(t.constant), expr)?);
        }
        Ok(Assembly {
            matrix,
            columns: Columns {
                activities: flow_vars,
                supplies: source_vars,
                disposals: sink_vars,
                open_inputs,
            },
            balances,
            targets,
            no_providers,
            no_consumers,
        })
    }

    pub fn solve(self) -> ProductionSolution<I, R> {
        self.solve_with_progress(|_| {})
    }

    /// Report actual LP dimensions once built, before entering any backend.
    pub fn solve_with_progress(
        self,
        progress: impl FnMut(ProblemSize),
    ) -> ProductionSolution<I, R> {
        self.solve_for_edit(None, progress)
    }

    /// Only interactive solves opt in. Planning keeps its own column-generation model.
    pub fn solve_for_edit(
        self,
        session: Option<&metatorio_solver::EditSession>,
        progress: impl FnMut(ProblemSize),
    ) -> ProductionSolution<I, R> {
        self.solve_and_prepare(session, progress, None)
    }

    /// Cache only successful solves. Retain explicit target bindings.
    pub fn solve_and_prepare(
        self,
        session: Option<&metatorio_solver::EditSession>,
        progress: impl FnMut(ProblemSize),
        prepared: Option<&mut Option<PreparedTargets<I, R>>>,
    ) -> ProductionSolution<I, R> {
        self.solve_with_readout(session, progress, prepared, Readout::Full)
    }

    /// Solve the complete catalogue and read only its active support. See
    /// [ProductionSolution::Solved] for the membership of the two maps.
    pub fn solve_support_with_progress(
        self,
        progress: impl FnMut(ProblemSize),
    ) -> ProductionSolution<I, R> {
        self.solve_with_readout(None, progress, None, Readout::Support)
    }

    fn solve_with_readout(
        self,
        session: Option<&metatorio_solver::EditSession>,
        mut progress: impl FnMut(ProblemSize),
        mut prepared: Option<&mut Option<PreparedTargets<I, R>>>,
        readout: Readout,
    ) -> ProductionSolution<I, R> {
        if let Some(slot) = prepared.as_deref_mut() {
            *slot = None;
        }
        // Demand is one source of obligations. A fixed activity, an
        // external trade or a side constraint can also determine the optimum.
        let profile = std::env::var_os("METATORIO_PLAN_PROFILE").is_some();
        let profile_start = Instant::now();
        let phase = |stage: &str, count: usize| {
            if profile {
                eprintln!(
                    "[SOLVER-PREP-PHASE] stage={stage} seconds={:.6} count={count}",
                    profile_start.elapsed().as_secs_f64()
                );
            }
        };
        let mut outputs = prepared.is_some().then(Vec::new);
        let Assembly {
            matrix,
            columns,
            targets,
            no_providers,
            no_consumers,
            ..
        } = match self.compile(phase, outputs.as_mut()) {
            Ok(model) => model,
            Err(error) => {
                return ProductionSolution::NotSolved {
                    reason: FailureReason::during_assembly(&error),
                    no_provider: vec![],
                    no_consumer: vec![],
                    description: error.to_string(),
                };
            }
        };
        phase("model-ready", matrix.num_rows());
        progress(ProblemSize {
            variables: matrix.num_columns(),
            constraints: matrix.num_rows(),
        });
        let strict_source = self.strict_source;
        let result = if let (Some(slot), Some(outputs)) = (prepared, outputs) {
            let rhs = self.target.iter().map(|t| t.constant).collect::<Vec<_>>();
            PreparedTargets::new(matrix, targets, columns, self, outputs).and_then(|template| {
                let result = template.solve(&rhs, session)?;
                *slot = Some(template);
                Ok(result)
            })
        } else {
            matrix
                .solve_for_edit(self.solver, session)
                .and_then(|sol| columns.decode(sol, &self, readout))
        };
        match result {
            Ok(result) => result,
            Err(err) => {
                log::error!("求解器：求解失败，错误信息: {:?}", err);
                let reason = FailureReason::from(&err);
                let (no_provider, no_consumer) =
                    missing_directions(&err, no_providers, no_consumers);
                let mut description = match err {
                    Error::Unbounded => "求解无界（总成本可无限降低）".to_string(),
                    Error::Infeasible => "无可行解（目标不可达）".to_string(),
                    Error::IncompletePricing { passes } => {
                        format!("已完成 {passes} 轮定价，尚未确认搜索结束")
                    }
                    Error::UnsupportedModel(reason) => {
                        format!("当前求解后端不支持此模型（不代表无可行解）：{reason}")
                    }
                    // 保留后端诊断，避免把数值错误当成不可行证明。
                    Error::Other(reason) => {
                        format!("求解器内部错误（不代表问题无可行解，可重试）：{reason}")
                    }
                    Error::Str(s) => {
                        format!("求解器内部错误（不代表问题无可行解）：{s}")
                    }
                };
                if strict_source && !no_provider.is_empty() {
                    description.push_str(&format!("，有 {} 个流缺少供给", no_provider.len()));
                }
                ProductionSolution::NotSolved {
                    reason,
                    no_provider,
                    no_consumer,
                    description,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "highs")]
    use metatorio_solver::LpSolver;

    #[cfg(feature = "highs")]
    #[test]
    fn a_small_required_coproduct_purchase_still_costs_real_money() {
        for shift in [14, 22, 24, 26, 32, 40, 50, 53] {
            let price = 2f64.powi(if shift <= 40 { 26 } else { 42 });
            let delta = 2f64.powi(-shift);
            let make = 1. - delta;
            let mut model = BalanceModel::new_simple(
                [("a", make), ("b", 1.)].into_iter().collect(),
                [("line", ([("a", 1.), ("b", 1.)].into_iter().collect(), 1.))]
                    .into_iter()
                    .collect(),
            )
            .with_solver(LpSolver::Highs)
            .with_strict_source(true);
            model.sources.insert("b", price);
            let ProductionSolution::Solved { prim, cost, .. } = model.solve() else {
                panic!("exactly representable purchase 2^-{shift} was rejected")
            };
            assert_eq!(prim["line"], make);
            assert_eq!(cost, make + delta * price, "2^-{shift}");
        }
    }

    #[cfg(feature = "highs")]
    #[test]
    fn a_disconnected_large_demand_cannot_erase_a_small_paid_balance() {
        let session = metatorio_solver::EditSession::default();
        for power in [30, 40, 45, 55, 65] {
            for shift in [26, 32, 42] {
                let quantity = 2f64.powi(-30);
                let purchase = quantity * 2f64.powi(-shift);
                let make = quantity - purchase;
                let mut model = BalanceModel::new_simple(
                    [("a", make), ("b", quantity), ("other", 2f64.powi(power))]
                        .into_iter()
                        .collect(),
                    [("line", ([("a", 1.), ("b", 1.)].into_iter().collect(), 1.))]
                        .into_iter()
                        .collect(),
                )
                .with_solver(LpSolver::Highs)
                .with_strict_source(true);
                model.sources.insert("b", 2f64.powi(shift));
                model.sources.insert("other", 0.);
                for warm in [None, Some(&session)] {
                    let result = model.clone().solve_for_edit(warm, |_| {});
                    let ProductionSolution::Solved { prim, cost, .. } = result else {
                        panic!("2^{power} vs 2^-{shift}: {result:?}");
                    };
                    assert_eq!(prim["line"], make);
                    assert_eq!(cost, make + quantity);
                }
            }
        }
    }

    #[cfg(feature = "highs")]
    #[test]
    fn cancellation_cannot_turn_a_nonzero_target_into_a_certified_zero() {
        let mut model = BalanceModel::new_simple(
            [("a", 1e9)].into_iter().collect(),
            [
                ("x", ([("a", 1.)].into_iter().collect(), 1.)),
                ("y", ([("b", 1.)].into_iter().collect(), 1.)),
            ]
            .into_iter()
            .collect(),
        )
        .with_solver(LpSolver::Highs)
        .with_strict_source(true);
        model.target.push(TargetSpec {
            coefficients: [("a", 1.), ("b", -1.)].into_iter().collect(),
            constant: 1e-9,
        });
        let ProductionSolution::NotSolved {
            reason: FailureReason::Backend,
            description,
            ..
        } = model.solve()
        else {
            panic!("1e9 and 1e9 - 1e-9 are indistinguishable in binary64")
        };
        assert!(description.contains("残差"), "{description}");
    }

    /// 最简单的冶炼：1 铁矿 → 1 铁板，成本 1；目标产出 1 铁板
    fn smelting_problem() -> BalanceModel<&'static str, &'static str> {
        let mut target = AIndexMap::default();
        target.insert("iron-plate", 1.0);

        let mut flows = AIndexMap::default();
        let mut smelt = AIndexMap::default();
        smelt.insert("iron-ore", -1.0);
        smelt.insert("iron-plate", 1.0);
        flows.insert("smelt", (smelt, 1.0));

        BalanceModel::new_simple(target, flows)
    }

    #[test]
    fn solve_simple_recipe() {
        let solution = smelting_problem().solve();
        match solution {
            ProductionSolution::Solved {
                prim, sum, cost, ..
            } => {
                assert!((prim["smelt"] - 1.0).abs() < 1e-6, "prim: {prim:?}");
                assert!((sum["iron-plate"] - 1.0).abs() < 1e-6, "sum: {sum:?}");
                assert!((sum["iron-ore"] + 1.0).abs() < 1e-6, "sum: {sum:?}");
                assert!((cost - 1.0).abs() < 1e-6, "cost: {cost}");
            }
            ProductionSolution::NotSolved { description, .. } => {
                panic!("求解失败: {description}")
            }
        }
    }

    #[test]
    fn progress_reports_full_lp_including_external_source_and_balance_constraints() {
        let target = AIndexMap::from_iter([("plate", 1.0)]);
        let flows = AIndexMap::from_iter([(
            "smelt",
            (AIndexMap::from_iter([("ore", -1.0), ("plate", 1.0)]), 1.0),
        )]);
        let mut sizes = Vec::new();
        let result = BalanceModel::new_simple(target, flows)
            .with_sources(AIndexMap::from_iter([("ore", 2.0)]))
            .with_strict_source(true)
            .with_strict_sink(true)
            .solve_with_progress(|size| sizes.push(size));
        assert!(matches!(result, ProductionSolution::Solved { .. }));
        // Mechanism + external source; ore balance + target.
        assert_eq!(
            sizes,
            vec![ProblemSize {
                variables: 2,
                constraints: 2
            }]
        );
    }

    #[test]
    fn solve_chooses_cheapest_recipe() {
        // 两条配方产出同一物品，成本不同：求解器应选择成本低的
        let mut target = AIndexMap::default();
        target.insert("iron-plate", 1.0);
        let mut flows = AIndexMap::default();
        let mut cheap = AIndexMap::default();
        cheap.insert("iron-ore", -1.0);
        cheap.insert("iron-plate", 1.0);
        let mut expensive = AIndexMap::default();
        expensive.insert("iron-ore", -2.0);
        expensive.insert("iron-plate", 1.0);
        flows.insert("cheap", (cheap, 1.0));
        flows.insert("expensive", (expensive, 5.0));

        let solution = BalanceModel::new_simple(target, flows).solve();
        match solution {
            ProductionSolution::Solved { prim, cost, .. } => {
                assert!(
                    (prim["cheap"] - 1.0).abs() < 1e-5,
                    "应选择低成本配方: {prim:?}"
                );
                assert!(
                    (prim["expensive"]).abs() < 1e-5,
                    "不应选择高成本配方: {prim:?}"
                );
                assert!((cost - 1.0).abs() < 1e-5, "总成本应为 1: {cost}");
            }
            ProductionSolution::NotSolved { description, .. } => panic!("求解失败: {description}"),
        }
    }

    #[test]
    fn solve_with_sources_provides_missing_input() {
        // ore 无配方生产，由外部 source 提供；source 变量计入成本
        let mut target = AIndexMap::default();
        target.insert("iron-plate", 1.0);
        let mut flows = AIndexMap::default();
        let mut smelt = AIndexMap::default();
        smelt.insert("iron-ore", -1.0);
        smelt.insert("iron-plate", 1.0);
        flows.insert("smelt", (smelt, 1.0));

        let mut sources = AIndexMap::default();
        sources.insert("iron-ore", 2.0); // 每单位 ore 输入价值 2

        let solution = BalanceModel::new_simple(target, flows)
            .with_sources(sources)
            .solve();
        match solution {
            ProductionSolution::Solved { sum, cost, .. } => {
                assert!((sum["iron-ore"] + 1.0).abs() < 1e-5, "消耗 1 ore: {sum:?}");
                assert!((cost - 3.0).abs() < 1e-5, "成本 = 1 ore * 3: {cost}");
            }
            ProductionSolution::NotSolved { description, .. } => panic!("求解失败: {description}"),
        }
    }

    #[test]
    fn solve_negative_target_means_consume() {
        // target 为负 = 必须净消耗该物品（等式约束）
        let mut target = AIndexMap::default();
        target.insert("iron-plate", -1.0);
        let mut flows = AIndexMap::default();
        let mut burn = AIndexMap::default();
        burn.insert("iron-plate", -1.0);
        flows.insert("burn", (burn, 2.0));

        let solution = BalanceModel::new_simple(target, flows).solve();
        match solution {
            ProductionSolution::Solved { sum, cost, .. } => {
                assert!((sum["iron-plate"] + 1.0).abs() < 1e-5, "净消耗 1: {sum:?}");
                assert!((cost - 2.0).abs() < 1e-5, "成本 2: {cost}");
            }
            ProductionSolution::NotSolved { description, .. } => panic!("求解失败: {description}"),
        }
    }

    #[test]
    fn solve_unreachable_target_reports_not_solved() {
        // 目标物品没有任何配方可以生产（也无 sources），LP 不可行
        let mut target = AIndexMap::default();
        target.insert("mystery", 1.0);
        let mut flows = AIndexMap::default();
        let mut smelt = AIndexMap::default();
        smelt.insert("iron-ore", -1.0);
        smelt.insert("iron-plate", 1.0);
        flows.insert("smelt", (smelt, 1.0));
        let solution = BalanceModel::new_simple(target, flows).solve();
        assert!(matches!(solution, ProductionSolution::NotSolved { .. }));
    }

    #[test]
    fn solve_empty_flows_reports_no_recipe() {
        let mut target = AIndexMap::default();
        target.insert("iron-plate", 1.0);
        let flows: AIndexMap<&'static str, (AIndexMap<&'static str, f64>, f64)> =
            AIndexMap::default();
        let solution =
            BalanceModel::<&'static str, &'static str>::new_simple(target, flows).solve();
        assert!(matches!(
            solution,
            ProductionSolution::NotSolved {
                reason: FailureReason::Infeasible,
                ..
            }
        ));
    }

    #[test]
    fn cancellation_during_assembly_is_not_invalid_input() {
        let token = metatorio_tasks::CancellationToken::default();
        token.cancel();
        let solution = token.scope(|| smelting_problem().solve());
        assert!(matches!(
            solution,
            ProductionSolution::NotSolved {
                reason: FailureReason::Backend,
                ..
            }
        ));
    }

    #[test]
    fn unconnected_demands_have_directional_diagnostics_even_without_any_columns() {
        for with_other_source in [false, true] {
            let targets = [("power", 2.), ("waste", -1.), ("idle", 0.)];
            let mut data = BalanceModel::<_, &str>::new_simple(
                targets.into_iter().collect(),
                AIndexMap::default(),
            );
            data.target.extend([
                TargetSpec {
                    constant: -1.,
                    coefficients: [("ore", -1e-10), ("zero", 0.)].into_iter().collect(),
                },
                TargetSpec {
                    constant: 3.,
                    coefficients: [("a", 1.), ("b", 1.)].into_iter().collect(),
                },
                TargetSpec {
                    constant: 1.,
                    coefficients: [("power", 1.)].into_iter().collect(),
                },
            ]);
            if with_other_source {
                data.sources.insert("a", 1.);
            }
            let ProductionSolution::NotSolved {
                no_provider,
                no_consumer,
                ..
            } = data.solve()
            else {
                panic!("disconnected targets must be infeasible");
            };
            assert_eq!(no_provider, ["power", "ore"]);
            assert!(no_consumer.contains(&"waste"));
            for key in ["b", "zero", "idle", "power", "ore"] {
                assert!(!no_consumer.contains(&key));
            }
        }
    }

    #[test]
    fn assembly_keeps_missing_identity_in_no_provider_instead_of_debug_description() {
        // 严格供给：配方消耗 "uranium-ore"，但没有任何配方产出它、外部
        // 也不供给 → 缺失对象必须放在结构化集合，描述只说明原因与数量。
        let mut target = AIndexMap::default();
        target.insert("uranium-fuel-cell", 1.0);
        let mut flows = AIndexMap::default();
        let mut assemble = AIndexMap::default();
        assemble.insert("uranium-ore", -1.0);
        assemble.insert("uranium-fuel-cell", 1.0);
        flows.insert("assemble", (assemble, 1.0));
        let solution = BalanceModel::new_simple(target, flows)
            .with_strict_source(true)
            .solve();
        let ProductionSolution::NotSolved {
            no_provider,
            description,
            ..
        } = solution
        else {
            panic!("严格供给下缺少原料应不可行");
        };
        assert!(
            no_provider.contains(&"uranium-ore"),
            "NoProvider 应包含剪枝阶段缺的物品: {no_provider:?}"
        );
        assert!(
            description.contains("1 个") && !description.contains("uranium-ore"),
            "描述不应再拼接内部对象的 Debug 文本: {description}"
        );
    }

    #[test]
    fn solve_empty_network_has_zero_objective() {
        let result =
            BalanceModel::<&str, &str>::new_simple(Default::default(), Default::default()).solve();
        let ProductionSolution::Solved {
            cost,
            prim,
            purchases,
            disposals,
            ..
        } = result
        else {
            panic!("{result:?}")
        };
        assert_eq!(cost, 0.);
        assert!(prim.is_empty() && purchases.is_empty() && disposals.is_empty());
    }

    #[test]
    fn zero_cost_conversion_products_are_not_force_balanced() {
        // 0 成本转换流的产物**不强制配平**。
        //
        // 原来这里断言"0 成本转换流产出目标物品应不可行"——那正是 `force_zero_items`
        // 的行为，而它是错的：目标的**宽键**正是由零成本子类型边产出的，强制配平会让
        // `balance(目标键) == 0` 与 `target_expr == amount` 直接冲突，任何用区间
        // 命名的流体目标都恒不可行（实测 `steam@[15,500]`）。
        //
        // 「不能凭空拿到目标」这个性质由 **strict_source** 保证，不是靠强制配平：
        // 非严格模式允许借用无来源的 `raw`，严格模式不允许。两条一起钉住。
        let build = || {
            let mut target = AIndexMap::default();
            target.insert("plate", 1.0);
            let mut flows = AIndexMap::default();
            let mut conv = AIndexMap::default();
            conv.insert("ore", -1.0);
            conv.insert("plate", 1.0);
            flows.insert("conv", (conv, 0.0)); // 0 成本转换
            let mut prod = AIndexMap::default();
            prod.insert("raw", -1.0);
            prod.insert("ore", 1.0);
            flows.insert("prod", (prod, 1.0));
            (target, flows)
        };

        let (target, flows) = build();
        assert!(
            matches!(
                BalanceModel::new_simple(target, flows).solve(),
                ProductionSolution::Solved { .. }
            ),
            "非严格模式允许借用 raw，应当可行"
        );

        let (target, flows) = build();
        assert!(
            matches!(
                BalanceModel::new_simple(target, flows)
                    .with_strict_source(true)
                    .solve(),
                ProductionSolution::NotSolved { .. }
            ),
            "严格模式不允许凭空拿到 raw，应当不可行——这才是「不能凭空得到目标」的守卫"
        );
    }

    #[test]
    fn strict_sink_does_not_force_the_target_itself_to_balance() {
        // 严格产出下**目标物品不参与逐项配平**——它由目标约束独占管辖。
        //
        // 否则同一个表达式会被同时要求 `== 0`（逐项配平）和 `== amount`（目标约束），
        // 任何非零目标都必然不可行。严格产出模式因此从来没有真正跑通过——这也是
        // `force_zero_items` 当初被加进来的原因：它在局部模拟「不允许剩余」，因为
        // 全局的严格产出是坏的。
        let build = || {
            let mut target = AIndexMap::default();
            target.insert("plate", 1.0);
            let mut flows = AIndexMap::default();
            let mut smelt = AIndexMap::default();
            smelt.insert("ore", -1.0);
            smelt.insert("plate", 1.0);
            flows.insert("smelt", (smelt, 1.0));
            (target, flows)
        };
        let mut sources = AIndexMap::default();
        sources.insert("ore", 1.0); // 外部供矿，严格供给下也要有来源

        let (target, flows) = build();
        assert!(
            matches!(
                BalanceModel::new_simple(target, flows)
                    .with_sources(sources)
                    .with_strict_source(true)
                    .with_strict_sink(true)
                    .solve(),
                ProductionSolution::Solved { .. }
            ),
            "严格产出下目标物品由目标约束独占管辖，不能同时被要求配平为 0"
        );
    }

    #[test]
    fn unconstrained_items_are_never_balanced() {
        // 「指标」类坐标（污染）完全不受配平约束：一个**消耗污染**、产出目标的建筑，
        // 在没有污染来源时也必须能正常工作——吸收污染不等于「需要污染」。
        //
        // 不加 `unconstrained` 的话，严格模式下 `pollution` 会被要求 `== 0`，
        // 于是吸收建筑根本跑不起来、目标不可达。
        let build = || {
            let mut target = AIndexMap::default();
            target.insert("plate", 1.0);
            let mut flows = AIndexMap::default();
            let mut scrub = AIndexMap::default();
            scrub.insert("pollution", -1.0); // 吸收污染
            scrub.insert("plate", 1.0);
            flows.insert("scrub", (scrub, 1.0));
            (target, flows)
        };

        let (target, flows) = build();
        let mut problem = BalanceModel::new_simple(target, flows);
        problem.unconstrained.insert("pollution");
        assert!(matches!(
            problem
                .with_strict_sink(true)
                .with_strict_source(true)
                .solve(),
            ProductionSolution::Solved { .. }
        ));
    }

    #[test]
    fn solve_two_stage_recipe_chain() {
        // 两级配方：raw → ore → plate，中间物应配平
        let mut target = AIndexMap::default();
        target.insert("iron-plate", 1.0);
        let mut flows = AIndexMap::default();
        let mut mine = AIndexMap::default();
        mine.insert("raw-ore", -1.0);
        mine.insert("iron-ore", 1.0);
        flows.insert("mine", (mine, 1.0));
        let mut smelt = AIndexMap::default();
        smelt.insert("iron-ore", -1.0);
        smelt.insert("iron-plate", 1.0);
        flows.insert("smelt", (smelt, 2.0));

        let solution = BalanceModel::new_simple(target, flows).solve();
        match solution {
            ProductionSolution::Solved { prim, sum, .. } => {
                assert!((prim["mine"] - 1.0).abs() < 1e-5, "prim: {prim:?}");
                assert!((prim["smelt"] - 1.0).abs() < 1e-5, "prim: {prim:?}");
                assert!((sum["raw-ore"] + 1.0).abs() < 1e-5, "sum: {sum:?}");
                assert!((sum["iron-ore"]).abs() < 1e-5, "中间物应配平: {sum:?}");
                assert!((sum["iron-plate"] - 1.0).abs() < 1e-5, "sum: {sum:?}");
            }
            ProductionSolution::NotSolved { description, .. } => panic!("求解失败: {description}"),
        }
    }

    #[test]
    fn solve_accessors_consistent_with_fields() {
        let solution = smelting_problem().solve();
        match &solution {
            ProductionSolution::Solved {
                prim, sum, cost, ..
            } => {
                assert_eq!(solution.get_prim_of(&"smelt"), prim.get(&"smelt").copied());
                assert_eq!(
                    solution.get_sum_of(&"iron-plate"),
                    sum.get(&"iron-plate").copied()
                );
                assert_eq!(solution.get_cost(), Some(*cost));
            }
            ProductionSolution::NotSolved { description, .. } => panic!("求解失败: {description}"),
        }
    }

    #[test]
    fn assembly_retains_unusable_columns_for_exact_diagnostics() {
        // strict_source：孤立配方（消耗无法获得的物品且目标不需要）**只被记录，不被删除**。
        //
        // 删除曾经在这里做，而且会级联：删掉消费流 → 那条流产出的东西也没了生产者 →
        // 再删……实测把「1W 电力」的整条链剪空。而配平约束自己就把这类流的变量压成 0
        // （`-coef·var >= 0`、变量非负），不需要提前删。
        let mut target = AIndexMap::default();
        target.insert("plate", 1.0);
        let mut flows = AIndexMap::default();
        let mut usable = AIndexMap::default();
        usable.insert("ore", -1.0);
        usable.insert("plate", 1.0);
        flows.insert("smelt", (usable, 1.0));
        let mut miner = AIndexMap::default();
        miner.insert("rock", -1.0);
        miner.insert("ore", 1.0);
        flows.insert("miner", (miner, 1.0));
        let mut orphan = AIndexMap::default();
        orphan.insert("uranium", -1.0); // 无法获得
        orphan.insert("waste", 1.0); // 目标不需要
        flows.insert("react", (orphan, 1.0));

        let mut sources = AIndexMap::default();
        sources.insert("rock", 1.0); // 叶子输入由外部提供

        let data = BalanceModel::new_simple(target, flows)
            .with_sources(sources)
            .with_strict_source(true);
        let built = data.assemble(|_, _| {}).unwrap();
        assert_eq!(
            built
                .columns
                .activities
                .iter()
                .zip(data.flows.keys())
                .map(|(column, &key)| (column.index(), key))
                .collect::<Vec<_>>(),
            [(0, "smelt"), (1, "miner"), (2, "react")]
        );
        assert_eq!(built.columns.supplies.get(0).unwrap().index(), 3);
        assert_eq!(
            built.no_providers.into_iter().collect::<Vec<_>>(),
            ["uranium"]
        );
        let result = data.solve();
        assert!((result.get_prim_of(&"smelt").unwrap() - 1.).abs() < 1e-7);
        assert!((result.get_prim_of(&"miner").unwrap() - 1.).abs() < 1e-7);
        assert!(result.get_prim_of(&"react").unwrap().abs() < 1e-7);
    }

    #[test]
    fn manual_boundary_can_accept_a_missing_input_without_opening_every_balance() {
        let data = BalanceModel::new_simple(
            Flow::from_iter([("plate", 1.)]),
            AIndexMap::from_iter([
                (
                    "react",
                    (Flow::from_iter([("uranium", -1.), ("plate", 1.)]), 1.),
                ),
                (
                    "consume",
                    (Flow::from_iter([("plate", -1.), ("ash", 1.)]), 2.),
                ),
            ]),
        );
        let built = data.assemble(|_, _| {}).unwrap();
        assert!(!built.balances.contains_key("uranium"));
        assert!(built.balances.contains_key("ash"));
        assert_eq!(built.columns.activities.len(), 2);
        assert!((data.solve().get_prim_of(&"react").unwrap() - 1.).abs() < 1e-6);
    }

    #[test]
    fn missing_provider_diagnostics_handle_late_producers_and_external_sources() {
        let target = [("goal", 1.0)].into_iter().collect();
        let mut flows = AIndexMap::default();
        for id in 0..512 {
            let coefficients = [
                ("external", -1.0),
                ("late", -1.0),
                ("missing", -1.0),
                ("zero", 0.0),
                ("goal", 1.0),
            ]
            .into_iter()
            .collect();
            flows.insert(id, (coefficients, 1.0));
        }
        flows.insert(512, ([("late", 1.0)].into_iter().collect(), 1.0));
        let data = BalanceModel::new_simple(target, flows)
            .with_strict_source(true)
            .with_sources([("external", 0.0)].into_iter().collect());
        let built = data.assemble(|_, _| {}).unwrap();
        assert_eq!(
            built.no_providers.into_iter().collect::<Vec<_>>(),
            ["missing"]
        );
        assert_eq!(built.columns.activities.len(), 513);
        assert_eq!(data.flows.len(), 513);
        assert_eq!(data.flows[&0].coefficients["missing"], -1.0);
    }

    #[test]
    fn flow_spec_fixed_constrains_variable_value() {
        let mut target = AIndexMap::default();
        target.insert("out", 10.0);

        let mut flows = AIndexMap::default();
        flows.insert(
            "cheap_fixed",
            FlowSpec {
                coefficients: [("out", 1.0)].into_iter().collect(),
                cost: 1.0,
                fixed: Some(4.0),
            },
        );
        flows.insert(
            "expensive_flex",
            FlowSpec {
                coefficients: [("out", 1.0)].into_iter().collect(),
                cost: 10.0,
                fixed: None,
            },
        );

        let data = BalanceModel {
            target: vec![TargetSpec {
                constant: 10.0,
                coefficients: [("out", 1.0)].into_iter().collect(),
            }],
            flows,
            sources: AIndexMap::default(),
            sinks: AIndexMap::default(),
            strict_source: true,
            strict_sink: true,
            unconstrained: AIndexSet::default(),
            exact_balance: AIndexSet::default(),
            solver: metatorio_solver::LpSolver::default(),
        };

        match data.solve() {
            ProductionSolution::Solved { prim, cost, .. } => {
                assert!((prim["cheap_fixed"] - 4.0).abs() < 1e-6, "{prim:?}");
                assert!((prim["expensive_flex"] - 6.0).abs() < 1e-6, "{prim:?}");
                assert!((cost - 64.0).abs() < 1e-6, "cost={cost}");
            }
            ProductionSolution::NotSolved { description, .. } => panic!("应可解: {description}"),
        }
    }

    #[test]
    fn flow_spec_fixed_rejects_negative_or_nonfinite() {
        let mut flows = AIndexMap::default();
        flows.insert(
            "bad",
            FlowSpec {
                coefficients: [("out", 1.0)].into_iter().collect(),
                cost: 1.0,
                fixed: Some(-1.0),
            },
        );
        let data = BalanceModel {
            target: vec![TargetSpec {
                constant: 1.0,
                coefficients: [("out", 1.0)].into_iter().collect(),
            }],
            flows,
            sources: AIndexMap::default(),
            sinks: AIndexMap::default(),
            strict_source: true,
            strict_sink: true,
            unconstrained: AIndexSet::default(),
            exact_balance: AIndexSet::default(),
            solver: metatorio_solver::LpSolver::default(),
        };
        assert!(matches!(
            data.solve(),
            ProductionSolution::NotSolved {
                reason: FailureReason::InvalidModel,
                ..
            }
        ));
    }

    #[test]
    fn overlapping_sparse_targets_combine_signed_terms() {
        let mut data = BalanceModel::new_simple(
            AIndexMap::from_iter([("a", 5.0), ("b", 1.0)]),
            AIndexMap::from_iter([
                ("x", (AIndexMap::from_iter([("a", 1.0), ("b", 1.0)]), 1.0)),
                ("y", (AIndexMap::from_iter([("a", 1.0)]), 2.0)),
            ]),
        );
        data.target[0].coefficients.insert("b", 1.0);
        data.target[1].coefficients.insert("a", -1.0);
        data.target[1].constant = -1.0;
        let ProductionSolution::Solved { prim, .. } = data.solve() else {
            panic!("expected feasible targets")
        };
        assert!((prim["x"] - 2.0).abs() < 1e-6);
        assert!((prim["y"] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn prepared_targets_reprice_independent_equalities_and_recover_from_failure() {
        let mut data = BalanceModel::new_simple(
            AIndexMap::from_iter([("a", 5.0), ("b", 1.0)]),
            AIndexMap::from_iter([
                ("x", (AIndexMap::from_iter([("a", 1.0), ("b", 1.0)]), 1.0)),
                ("y", (AIndexMap::from_iter([("a", 1.0)]), 2.0)),
            ]),
        );
        data.target[0].coefficients.insert("b", 1.0);
        let mut template = None;
        let session = metatorio_solver::EditSession::default();
        let _ = data.solve_and_prepare(Some(&session), |_| {}, Some(&mut template));
        let template = template.unwrap();
        assert!(template.resolve(&[1.0], &session).is_none());
        assert!(template.resolve(&[1.0, <f64>::NAN], &session).is_none());
        assert!(template.resolve(&[1.0, 2.0], &session).is_none());
        let Some(ProductionSolution::Solved {
            prim, cost, sum, ..
        }) = template.resolve(&[7.0, 3.0], &session)
        else {
            panic!("expected feasible targets")
        };
        assert!((prim["x"] - 3.0).abs() < 1e-6);
        assert!((sum["a"] - 4.0).abs() < 1e-6);
        assert!((cost - 5.0).abs() < 1e-6);
    }

    #[test]
    #[ignore = "release timing"]
    fn sparse_model_timing() {
        for targets in [1usize, 2000] {
            for _ in 0..7 {
                let flows = (0..20000)
                    .map(|i| {
                        (
                            i,
                            (
                                AIndexMap::from_iter([
                                    (i % targets, 1.0),
                                    (targets + i % 500, -1.0),
                                ]),
                                1.0,
                            ),
                        )
                    })
                    .collect();
                let data =
                    BalanceModel::new_simple((0..targets).map(|i| (i, 1.0)).collect(), flows);
                let start = Instant::now();
                let result =
                    data.solve_with_progress(|_| eprintln!("prep {targets} {:?}", start.elapsed()));
                assert!(matches!(result, ProductionSolution::Solved { .. }));
            }
        }
    }
}
