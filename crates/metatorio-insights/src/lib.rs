//! Optional sensitivity report for an explicit finite production model.
//! A game authorizes the analysis, supplies native identities and units,
//! and chooses the actual set of decisions. No inferred supplies, startup
//! inventory or new candidate search takes place inside this service.
use ecs_app::App;
use metatorio_games::{Capability, Document, Operation, Provider, ReportView, Selected, Service};
use metatorio_production::IndexKey;
use metatorio_production::Program;
use metatorio_solver::{Error, LpSolver};
use schemars::JsonSchema;
use serde::{Serialize, de::DeserializeOwned};
use std::{marker::PhantomData, sync::Arc};

/// Identical captions and units need not imply identical economic decisions.
#[derive(Serialize)]
pub struct Named<K> {
    pub key: K,
    pub label: String,
    pub unit: String,
}

impl<K> Named<K> {
    pub fn new(key: K, label: impl Into<String>, unit: impl Into<String>) -> Self {
        Self {
            key,
            label: label.into(),
            unit: unit.into(),
        }
    }
}

#[derive(Serialize)]
pub struct Constraint<K> {
    #[serde(flatten)]
    pub resource: Named<K>,
    pub lower: Option<f64>,
    pub upper: Option<f64>,
    pub net: f64,
    /// A signed price for increasing the RHS in the declared unit.
    pub price: f64,
}

#[derive(Serialize)]
pub struct Decision<K> {
    #[serde(flatten)]
    pub activity: Named<K>,
    pub amount: f64,
    pub reduced_cost: f64,
}

#[derive(Serialize)]
pub struct Report<I, A, M> {
    pub model: M,
    pub solver: LpSolver,
    pub objective: f64,
    pub dual_objective: f64,
    pub constraints: Vec<Constraint<I>>,
    pub decisions: Vec<Decision<A>>,
    pub notes: Vec<String>,
}

/// Take ownership so the solver can release the column catalogue. Do not
/// solve twice or price a full programme with a restricted master's duals.
pub fn analyze<R: IndexKey, C: IndexKey, I, A, M>(
    program: Program<R, C>,
    solver: LpSolver,
    model: M,
    mut resource: impl FnMut(R) -> Result<Named<I>, String>,
    mut activity: impl FnMut(C) -> Result<Named<A>, String>,
) -> Result<Report<I, A, M>, Error> {
    let (study, keys) = program.into_study(solver)?;
    let point = study.sensitivity()?;
    let solution = point.solution();
    let (rows, columns) = keys.into_bindings();
    let mut constraints = Vec::with_capacity(rows.len());
    let mut decisions = Vec::with_capacity(columns.len());
    for (i, (key, row, id)) in rows.enumerate() {
        if i.is_multiple_of(4096) {
            metatorio_tasks::check_cancelled().map_err(Error::Str)?;
        }
        let bounds = row.bounds();
        constraints.push(Constraint {
            resource: resource(key).map_err(Error::Str)?,
            lower: bounds.lower.is_finite().then_some(bounds.lower),
            upper: bounds.upper.is_finite().then_some(bounds.upper),
            net: study
                .net(id, solution)
                .ok_or(Error::Other("没有对应的原始约束值"))?,
            price: point.price(id).ok_or(Error::Other("缺少原始约束价格"))?,
        });
    }
    for (j, (key, id)) in columns.enumerate() {
        if j.is_multiple_of(4096) {
            metatorio_tasks::check_cancelled().map_err(Error::Str)?;
        }
        decisions.push(Decision {
            activity: activity(key).map_err(Error::Str)?,
            amount: solution.get(id).ok_or(Error::Other("缺少原始决策量"))?,
            reduced_cost: point
                .reduced(id)
                .ok_or(Error::Other("缺少原始决策检验数"))?,
        });
    }
    Ok(Report {
        model,
        solver: solution.report.solver,
        objective: solution.cost,
        dual_objective: point.dual_cost(),
        constraints,
        decisions,
        notes: Vec::new(),
    })
}

/// A structured report can retain game-specific duals (e.g. joint
/// delivery expressions or soft limits). The host only consumes its view.
pub trait PriceReport: Serialize + 'static {
    fn view(&self) -> ReportView;
}

pub fn overview(solver: LpSolver, objective: f64, dual: f64) -> ReportView {
    let mut v = ReportView::default();
    v.fact("目标成本", objective);
    v.fact("对偶目标", dual);
    v.fact("求解器", solver.label());
    v.notes.push("影子价格是当前最优点对约束右端每增加一单位的局部估值。对容量上限，负值表示增加容量可能节省成本。退化时价格可能不唯一，较大改动请重新求解。".into());
    v.notes.push("检验数按单个活动单位计算，已包含所有约束。未采用的活动即使检验数为零，也不保证能单独替换。".into());
    v
}

pub fn number(n: f64) -> String {
    if n == 0. {
        return "0".to_owned();
    }
    if !(1e-5..1e9).contains(&n.abs()) {
        return format!("{n:.6e}");
    }
    format!("{n:.7}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

impl<I: Serialize + 'static, A: Serialize + 'static, M: Serialize + 'static> PriceReport
    for Report<I, A, M>
{
    fn view(&self) -> ReportView {
        let mut v = overview(self.solver, self.objective, self.dual_objective);
        v.notes.extend(self.notes.iter().cloned());
        v.table_first(
            "约束与影子价格",
            ["约束", "单位", "净值", "下限", "上限", "影子价格"],
            &self.constraints,
            |r| {
                r.net != 0.
                    || r.lower.is_some_and(|b| b != 0.)
                    || (r.lower.is_none() && r.price != 0.)
            },
            |r| {
                let end = |x: Option<f64>| x.map_or_else(|| "—".to_owned(), number);
                [
                    r.resource.label.clone(),
                    r.resource.unit.clone(),
                    number(r.net),
                    end(r.lower),
                    end(r.upper),
                    number(r.price),
                ]
            },
        );
        v.table_first(
            "活动与检验数",
            ["活动", "单位", "用量", "检验数"],
            &self.decisions,
            |c| c.amount != 0.,
            |c| {
                [
                    c.activity.label.clone(),
                    c.activity.unit.clone(),
                    number(c.amount),
                    number(c.reduced_cost),
                ]
            },
        );
        v
    }
}

/// This contract does not require implementing a foreign trait on a
/// foreign game. A third party can introduce the first provider as well
/// as replace its algorithm once the game has published a signature.
pub struct Marginals<D, Q, R>(PhantomData<fn(&D, Q) -> R>);

impl<D: Document, Q: 'static, R: 'static> Capability for Marginals<D, Q, R> {
    const GAME: &'static str = D::GAME;
    const ID: &'static str = "marginals";
    type Provider = dyn Fn(&D, Q) -> Result<R, String> + Send + Sync;
}

impl<D, Q, R> Operation for Marginals<D, Q, R>
where
    D: Document,
    Q: DeserializeOwned + JsonSchema + 'static,
    R: PriceReport,
{
    type Document = D;
    type Input = Q;
    fn invoke<'a>(
        doc: &'a D,
        selected: Selected<'a, Self>,
        input: Q,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        Ok(metatorio_games::present(
            (selected.provider)(doc, input)?,
            R::view,
        ))
    }
}

impl<D, Q, R> Marginals<D, Q, R>
where
    D: Document,
    Q: DeserializeOwned + JsonSchema + 'static,
    R: PriceReport,
{
    pub fn service() -> Service {
        Service::command::<Self>("边际成本", "按当前设置求解，解释影子价格与活动检验数")
    }
    pub fn install(app: &mut App, analyze: fn(&D, Q) -> Result<R, String>) {
        app.provide::<Service>(Self::service());
        app.provide::<Provider>(
            Provider::new::<Self>(
                "dual",
                "线性对偶",
                "按原始单位核对原问题与对偶目标",
                Arc::new(analyze),
            )
            .preferred(),
        );
    }
}
