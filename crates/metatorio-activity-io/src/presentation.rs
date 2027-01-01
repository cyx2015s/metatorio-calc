//! A host hands one request to a native compiler. The compiler lends the
//! resulting sparse program to the shared runner. Only the matched adapter
//! can turn its own typed solution into a native document.
use crate::compiled::{Compiled, ProgramData};
use crate::revision::Revision;
use crate::{
    Activity, Balance, Catalog, Constraint, Failure, Fidelity, Mode, Model, Outcome, Report, Term,
    Usage, check_cancelled, identity,
};
use metatorio_production::IndexKey;
use metatorio_production::{ActivityTable, Plan, Program};
use metatorio_solver::LpSolver;
use serde::Serialize;
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::hash::{BuildHasher, RandomState};

/// Optional output from the very same solution, never a second optimization.
/// The host treats JSON as text. An unavailable export does not invalidate
/// the mathematical answer.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case", rename = "ActivityExport")]
pub enum NativeExport {
    Ready {
        title: String,
        details: Vec<String>,
        json: String,
    },
    Unavailable {
        reason: String,
    },
}

impl NativeExport {
    pub fn json(title: impl Into<String>, details: Vec<String>, value: &impl Serialize) -> Self {
        match serde_json::to_string_pretty(value) {
            Ok(json) => Self::Ready {
                title: title.into(),
                details,
                json,
            },
            Err(e) => Self::Unavailable {
                reason: e.to_string(),
            },
        }
    }
}

/// Implemented by a *compiled* game model, which may borrow its input.
/// Native keys never need to implement Serialize, nor be parsed back from
/// display strings. Each label is (stable ID, unit) within its namespace.
/// Labels must be deterministic. A preview reads each key once. Solving can
/// request it again to avoid keeping display strings for unused activities.
pub trait NativeProgram {
    type Resource: IndexKey;
    type Activity: IndexKey;

    fn program(&self) -> &Program<Self::Resource, Self::Activity>;
    fn model(&self) -> Model;
    fn row(&self, key: &Self::Resource) -> (String, String);
    fn activity(&self, key: &Self::Activity) -> (String, String);

    /// The runner passes the plan for this exact program. Implementations
    /// supporting direct callers should also check [Program::owns_plan]
    /// before joining plan quantities to their own native data.
    fn export(
        &self,
        _plan: &Plan<Self::Resource, Self::Activity>,
        _solver: LpSolver,
        _column_generation: bool,
    ) -> Option<NativeExport> {
        None
    }
}

/// Only the host selects the output, and a native loader has no access
/// to the inner fields. This prevents an adapter confusing a solved report
/// with the original, unpruned input to a downstream analysis.
pub struct Evaluated<'request> {
    // Invariant in this invocation. A cached completion cannot satisfy the
    // higher-ranked loader callback for a different host request.
    request: std::marker::PhantomData<fn(&'request ()) -> &'request ()>,
    revision: String,
    model: Model,
    output: Output,
}

enum Output {
    Report(Outcome),
    Compiled(Box<ProgramData>),
}

impl Evaluated<'_> {
    pub(crate) fn report(self) -> Result<Report, Failure> {
        let Output::Report(outcome) = self.output else {
            return Err(Failure::new(
                "loader-contract",
                "加载器没有返回所请求的报告",
            ));
        };
        Ok(Report {
            version: 1,
            revision: self.revision,
            model: self.model,
            outcome,
        })
    }

    pub(crate) fn compiled(self) -> Result<Compiled, Failure> {
        let Output::Compiled(data) = self.output else {
            return Err(Failure::new(
                "loader-contract",
                "加载器没有返回所请求的完整活动模型",
            ));
        };
        Ok(Compiled {
            revision: self.revision,
            model: self.model,
            data: *data,
        })
    }
}

enum Target<'a> {
    Report(Mode<'a>),
    Compile,
}

/// A single-use, host-owned selection. A loader does not need to know the
/// available backends or implement the approval policy.
pub struct Evaluation<'a> {
    target: Target<'a>,
    allow_approximate: bool,
    export: bool,
    expected: Option<&'a str>,
}

impl<'a> Evaluation<'a> {
    pub fn new(mode: Mode<'a>) -> Self {
        Self {
            target: Target::Report(mode),
            allow_approximate: false,
            export: false,
            expected: None,
        }
    }

    pub fn allow_approximate(mut self, allow: bool) -> Self {
        self.allow_approximate = allow;
        self
    }

    pub fn export(mut self, enabled: bool) -> Self {
        self.export = enabled;
        self
    }

    /// Reject a different compiled model before solving or invoking an exporter.
    pub fn expect_revision(mut self, revision: Option<&'a str>) -> Self {
        self.expected = revision;
        self
    }

    pub(crate) fn compile(expected: Option<&'a str>, allow_approximate: bool) -> Self {
        Self {
            target: Target::Compile,
            expected,
            allow_approximate,
            export: false,
        }
    }

    pub(crate) fn bind(self) -> NativeRequest<'a> {
        NativeRequest(self)
    }
}

/// A single-use request bound by the host. Only the host can choose the
/// backend, authorize approximations, enable exports or set a revision guard.
///
/// ```compile_fail
/// use metatorio_activity_io::NativeRequest;
/// fn approve(request: NativeRequest<'_>) {
///     request.allow_approximate(true);
/// }
/// ```
///
/// ```compile_fail
/// use metatorio_activity_io::Evaluated;
/// fn reuse<'a>(previous: Evaluated<'static>) -> Evaluated<'a> {
///     previous
/// }
/// ```
pub struct NativeRequest<'a>(Evaluation<'a>);

impl<'a> NativeRequest<'a> {
    pub fn native<N: NativeProgram>(self, source: &N) -> Result<Evaluated<'a>, Failure> {
        self.native_with(
            source,
            || source.program().solve_generated().map_err(Failure::solve),
            |plan| source.export(plan, plan.solver, plan.column_generation),
        )
    }

    /// A native game can supply its own pricing algorithm and exporter.
    /// Run pricing only for an authorized generated solve of the reviewed
    /// input. Check the resulting plan's owner and method before *any*
    /// report or export callback. The ordinary LP always remains available.
    pub fn native_with<N: NativeProgram>(
        self,
        source: &N,
        generate: impl FnOnce() -> Result<Plan<N::Resource, N::Activity>, Failure>,
        export_plan: impl FnOnce(&Plan<N::Resource, N::Activity>) -> Option<NativeExport>,
    ) -> Result<Evaluated<'a>, Failure> {
        let export_plan = self.on_export(export_plan);
        self.run(source.model(), |target, digest| {
            let Target::Report(mode) = target else {
                let (version, data) = ProgramData::native(source, digest)?;
                return Ok((version, Output::Compiled(Box::new(data))));
            };
            let program = source.program();
            let rows = |_: usize, k: &N::Resource| source.row(k);
            let activities = |_: usize, k: &N::Activity| source.activity(k);
            if matches!(mode, Mode::Preview) {
                // Bind the revision to the labels the caller will actually see
                // and freeze. Check it before expanding any per-term strings.
                let (rows, activities) = catalog_labels(program, rows, activities)?;
                let revision = verify_labels(program, &rows, &activities, digest)?;
                let outcome = preview(program, rows, activities)?;
                return Ok((revision, Output::Report(outcome)));
            }
            let revision = digest.verify(program, rows, activities)?;
            let hasher = RandomState::new();
            check_activity_ids(program, |k| source.activity(k), |id| hasher.hash_one(id))?;
            let outcome = solve(program, mode, rows, activities, generate, export_plan)?;
            Ok((revision, Output::Report(outcome)))
        })
    }

    pub(crate) fn catalog(self, catalog: Catalog) -> Result<Evaluated<'a>, Failure> {
        self.catalog_with_export(catalog, |_| None)
    }

    /// For adapters which lower to portable rows. Call the adapter only
    /// once, on explicit export, with the verified solution in native units.
    /// A declined approximation or failed solve never reaches the callback.
    pub fn catalog_with_export(
        self,
        catalog: Catalog,
        export_plan: impl FnOnce(&Plan<String, String>) -> Option<NativeExport>,
    ) -> Result<Evaluated<'a>, Failure> {
        let Catalog {
            version,
            model,
            rows,
            mut activities,
        } = catalog;
        check_version(version)?;
        let export_plan = self.on_export(export_plan);
        self.run(model, |target, digest| {
            let (program, revision) = compile(&rows, &mut activities, digest)?;
            let Target::Report(mode) = target else {
                let data = ProgramData::catalog(program, rows, activities);
                return Ok((revision, Output::Compiled(Box::new(data))));
            };
            if matches!(mode, Mode::Preview) {
                // compile already validated these IDs and took the raw terms.
                let outcome = preview(&program, rows, activities)?;
                return Ok((revision, Output::Report(outcome)));
            }
            // Transfer only labels needed in the sparse result.
            let mut rows = rows;
            let row = |i: usize, _: &String| {
                (
                    std::mem::take(&mut rows[i].id),
                    std::mem::take(&mut rows[i].unit),
                )
            };
            let activity = |i: usize, _: &String| {
                (
                    std::mem::take(&mut activities[i].id),
                    std::mem::take(&mut activities[i].unit),
                )
            };
            let outcome = solve(
                &program,
                mode,
                row,
                activity,
                || program.solve_generated().map_err(Failure::solve),
                export_plan,
            )?;
            Ok((revision, Output::Report(outcome)))
        })
    }

    // Release captured input or a script VM before allocating the program
    // on paths where the caller did not request a solution export.
    fn on_export<E>(&self, render: E) -> Option<E> {
        (self.0.export
            && !matches!(
                self.0.target,
                Target::Compile | Target::Report(Mode::Preview)
            ))
        .then_some(render)
    }

    fn run(
        self,
        model: Model,
        work: impl FnOnce(Target<'a>, Revision<'a>) -> Result<(String, Output), Failure>,
    ) -> Result<Evaluated<'a>, Failure> {
        check_cancelled()?;
        let result = (|| {
            authorize(
                &model,
                self.0.allow_approximate,
                !matches!(self.0.target, Target::Report(Mode::Preview)),
            )?;
            let digest = Revision::new(&model, self.0.expected)?;
            work(self.0.target, digest)
        })();
        check_cancelled()?;
        match result {
            Ok((revision, output)) => Ok(Evaluated {
                request: std::marker::PhantomData,
                revision,
                model,
                output,
            }),
            Err(mut failure) => {
                failure.model = Some(Box::new(model));
                Err(failure)
            }
        }
    }
}

fn check_version(version: u32) -> Result<(), Failure> {
    if version != 1 {
        return Err(Failure::new(
            "unsupported-version",
            format!("需要活动格式版本 1，收到 {version}"),
        ));
    }
    Ok(())
}

/// Recompute the digest with the built-in compiler, but do not construct
/// a full display table, execute a loader, or authorize a solve.
pub(crate) fn verify_frozen(text: &str, revision: &str) -> Result<(), Failure> {
    let Catalog {
        version,
        model,
        rows,
        mut activities,
    } = crate::parse_catalog(text)?;
    check_version(version)?;
    authorize(&model, false, false)?;
    let digest = Revision::new(&model, Some(revision))?;
    compile(&rows, &mut activities, digest)?;
    Ok(())
}

impl Model {
    /// Apply the same fidelity check to native runs that never build a
    /// portable catalog (e.g. game-specific column generation).
    pub fn authorize_solve(&self, allow_approximate: bool) -> Result<(), Failure> {
        authorize(self, allow_approximate, true)
    }
}

fn authorize(model: &Model, allow_approximate: bool, solving: bool) -> Result<(), Failure> {
    model.validate()?;
    if model.fidelity == Fidelity::Unsupported {
        return Err(Failure::new(
            "unsupported-model",
            "作者声明存在无法表达的机制，拒绝部分求解",
        ));
    }
    if model.fidelity == Fidelity::Approximate && !allow_approximate && solving {
        return Err(Failure::new(
            "approximation-not-authorized",
            "请先预览假设，接受近似后使用 --allow-approximate",
        ));
    }
    Ok(())
}

/// Portable lowering shared by standalone and joint optimization. Moves
/// terms out of their exchange records and keeps only the ordered labels.
fn compile(
    rows: &[Constraint],
    activities: &mut [Activity],
    digest: Revision<'_>,
) -> Result<(Program<String, String>, String), Failure> {
    let mut builder = ActivityTable::new();
    for row in rows {
        check_cancelled()?;
        identity("约束", &row.id, &row.unit)?;
        builder
            .row(row.id.clone(), row.bound)
            .map_err(Failure::invalid)?;
    }
    for activity in activities.iter_mut() {
        check_cancelled()?;
        identity("活动", &activity.id, &activity.unit)?;
        let terms = std::mem::take(&mut activity.terms)
            .into_iter()
            .map(|t| (t.row, t.rate));
        builder
            .activity(activity.id.clone(), activity.cost, terms)
            .map_err(Failure::invalid)?;
    }
    let program = builder.finish().map_err(Failure::invalid)?;
    let revision = verify_labels(&program, rows, activities, digest)?;
    Ok((program, revision))
}

fn verify_labels<I: IndexKey, A: IndexKey>(
    program: &Program<I, A>,
    rows: &[Constraint],
    activities: &[Activity],
    digest: Revision<'_>,
) -> Result<String, Failure> {
    digest.verify(
        program,
        |i, _| (&rows[i].id, &rows[i].unit),
        |i, _| (&activities[i].id, &activities[i].unit),
    )
}

// A selected activity cannot safely be identified by an ID that also names a
// dormant alternative. Check every native label once before building the LP.
// Keep a fingerprint and a borrowed key per column, no per-term labels.
// Only a hash collision requires regenerating a label and keeping the extra
// strings. The catalog path already validates its string keys in ActivityTable.
fn check_activity_ids<I: IndexKey, A: IndexKey>(
    program: &Program<I, A>,
    label: impl Fn(&A) -> (String, String),
    fingerprint: impl Fn(&str) -> u64,
) -> Result<(), Failure> {
    let mut first = HashMap::with_capacity(program.activities().len());
    let mut collisions = HashSet::new();
    for (i, column) in program.activities().enumerate() {
        if i.is_multiple_of(4096) {
            check_cancelled()?;
        }
        let (id, unit) = label(column.key);
        identity("活动", &id, &unit)?;
        match first.entry(fingerprint(&id)) {
            Entry::Vacant(slot) => {
                slot.insert(column.key);
            }
            Entry::Occupied(slot) => {
                if label(slot.get()).0 == id || collisions.contains(&id) {
                    return Err(Failure::invalid(format!("活动 ID 重复 {id:?}")));
                }
                collisions.insert(id);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn fingerprint_collisions_do_not_create_or_hide_duplicate_ids() {
    let mut builder = ActivityTable::new();
    builder.row(0, crate::Row::Equal(1.)).unwrap();
    for key in 0..3 {
        builder.activity(key, 1., [(0, 1.)]).unwrap();
    }
    let program = builder.finish().unwrap();
    let check = |ids: [&str; 3]| {
        check_activity_ids(&program, |i: &usize| (ids[*i].into(), "u".into()), |_| 0)
    };
    check(["x", "y", "z"]).unwrap();
    assert!(check(["x", "y", "x"]).is_err());
    assert!(check(["x", "y", "y"]).is_err());
}

// Check every ID being published. The LP itself always uses native keys.
fn distinct<'a>(
    kind: &str,
    labels: impl Iterator<Item = (&'a str, &'a str)>,
) -> Result<(), Failure> {
    let mut seen = std::collections::HashSet::new();
    for (id, unit) in labels {
        identity(kind, id, unit)?;
        if !seen.insert(id) {
            return Err(Failure::invalid(format!("{kind} ID 重复 {id:?}")));
        }
    }
    Ok(())
}

fn constraints<I: IndexKey, A: IndexKey>(
    program: &Program<I, A>,
    mut name: impl FnMut(usize, &I) -> (String, String),
) -> Result<Vec<Constraint>, Failure> {
    let mut rows = Vec::with_capacity(program.rows().len());
    for (i, (key, &bound)) in program.rows().iter().enumerate() {
        if i.is_multiple_of(4096) {
            check_cancelled()?;
        }
        let (id, unit) = name(i, key);
        rows.push(Constraint { id, unit, bound });
    }
    distinct(
        "约束",
        rows.iter().map(|r| (r.id.as_str(), r.unit.as_str())),
    )?;
    Ok(rows)
}

fn catalog_labels<I: IndexKey, A: IndexKey>(
    program: &Program<I, A>,
    row: impl FnMut(usize, &I) -> (String, String),
    mut activity: impl FnMut(usize, &A) -> (String, String),
) -> Result<(Vec<Constraint>, Vec<Activity>), Failure> {
    let rows = constraints(program, row)?;
    let mut activities = Vec::with_capacity(program.activities().len());
    for (i, column) in program.activities().enumerate() {
        if i.is_multiple_of(4096) {
            check_cancelled()?;
        }
        let (id, unit) = activity(i, column.key);
        activities.push(Activity {
            id,
            unit,
            cost: column.cost,
            terms: Vec::new(),
        });
    }
    distinct(
        "活动",
        activities.iter().map(|a| (a.id.as_str(), a.unit.as_str())),
    )?;
    Ok((rows, activities))
}

/// Only a preview or an explicit exchange-file export needs to expand every
/// coefficient to a string key. Solving a native program skips this path.
fn fill_terms<I: IndexKey, A: IndexKey>(
    program: &Program<I, A>,
    rows: &[Constraint],
    activities: &mut [Activity],
) -> Result<(), Failure> {
    for (i, column) in program.activities().enumerate() {
        if i.is_multiple_of(4096) {
            check_cancelled()?;
        }
        activities[i].terms = column
            .indexed_terms()
            .iter()
            .map(|&(index, rate)| Term {
                row: rows[index].id.clone(),
                rate,
            })
            .collect();
    }
    Ok(())
}

pub(super) fn catalog_parts<I: IndexKey, A: IndexKey>(
    program: &Program<I, A>,
    row: impl FnMut(usize, &I) -> (String, String),
    activity: impl FnMut(usize, &A) -> (String, String),
) -> Result<(Vec<Constraint>, Vec<Activity>), Failure> {
    let (rows, mut activities) = catalog_labels(program, row, activity)?;
    fill_terms(program, &rows, &mut activities)?;
    Ok((rows, activities))
}

fn preview<I: IndexKey, A: IndexKey>(
    program: &Program<I, A>,
    rows: Vec<Constraint>,
    mut activities: Vec<Activity>,
) -> Result<Outcome, Failure> {
    fill_terms(program, &rows, &mut activities)?;
    let mut available_solvers: Vec<_> = LpSolver::ALL
        .into_iter()
        .filter(|s| s.is_available())
        .collect();
    available_solvers.sort_by_key(|s| *s != LpSolver::default());
    Ok(Outcome::Preview {
        available_solvers,
        rows,
        activities,
    })
}

fn solve<I: IndexKey, A: IndexKey>(
    program: &Program<I, A>,
    mode: Mode<'_>,
    row: impl FnMut(usize, &I) -> (String, String),
    mut activity: impl FnMut(usize, &A) -> (String, String),
    generate: impl FnOnce() -> Result<Plan<I, A>, Failure>,
    export: Option<impl FnOnce(&Plan<I, A>) -> Option<NativeExport>>,
) -> Result<Outcome, Failure> {
    let (solver, cg) = match mode {
        Mode::Preview => unreachable!("handled before solving"),
        Mode::Full(name) => (
            name.map(str::parse)
                .transpose()
                .map_err(|e| Failure::new("unknown-solver", e))?
                .unwrap_or_default(),
            false,
        ),
        Mode::ColumnGeneration => (LpSolver::Highs, true),
    };
    if !solver.is_available() {
        return Err(Failure::new(
            "backend-unavailable",
            solver.unavailable_reason(),
        ));
    }
    let plan = if cg {
        let plan = generate()?;
        if !program.owns_plan(&plan) || plan.solver != solver || !plan.column_generation {
            return Err(Failure::new(
                "invalid-solution",
                "定价结果和当前活动模型或求解方式不匹配",
            ));
        }
        plan
    } else {
        program.solve(solver).map_err(Failure::solve)?
    };
    check_cancelled()?;
    let rows = constraints(program, row)?;
    let mut balances = Vec::with_capacity(rows.len());
    for (constraint, key) in rows.into_iter().zip(program.rows().keys()) {
        let total = plan.totals[key];
        let row = constraint.bound;
        let residual = total - row.rhs();
        if !residual.is_finite() {
            return Err(Failure::new(
                "non-finite-result",
                format!("约束 {} 残差溢出", constraint.id),
            ));
        }
        balances.push(Balance {
            constraint,
            total,
            residual,
            violation: row.violation(total),
        });
    }
    let mut used = Vec::with_capacity(plan.amounts.len());
    for (i, column) in program.activities().enumerate() {
        if i.is_multiple_of(4096) {
            check_cancelled()?;
        }
        if let Some(&amount) = plan.amounts.get(column.key) {
            let (id, unit) = activity(i, column.key);
            let cost = amount * column.cost;
            if !cost.is_finite() {
                return Err(Failure::new(
                    "non-finite-result",
                    format!("活动 {id} 成本溢出"),
                ));
            }
            used.push(Usage {
                id,
                unit,
                amount,
                unit_cost: column.cost,
                cost,
            });
        }
    }
    distinct(
        "活动",
        used.iter().map(|a| (a.id.as_str(), a.unit.as_str())),
    )?;
    check_cancelled()?;
    Ok(Outcome::Solved {
        solver,
        method: if cg { "column-generation" } else { "full" },
        cost: plan.cost,
        max_violation: plan.max_violation,
        submitted: plan.submitted,
        pricing_passes: plan.pricing_passes,
        rows: balances,
        activities: used,
        export: export.and_then(|render| render(&plan)),
    })
}
