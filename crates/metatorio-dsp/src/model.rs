//! The only projection from gross physical processes to net LP activities.
//! Site scarcity, external trade, machine caps and rated power are real
//! rows in every solve and both pricing phases.
use crate::{
    Document,
    catalog::Catalog,
    mechanism::{
        Candidate, Capacity, CapacityKey, CapacityOwner, Choices, Direction, Material, Port,
    },
    order::{Project, RecordedLine, Site, Supply, Target},
};
use metatorio_production::Delivery;
use metatorio_production::{ActivityTable, Plan, Program, Row};
use metatorio_solver::{CompensatedSum as Sum, Error, LpSolver};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

mod diagnostics;
pub use diagnostics::Gap;

#[derive(Debug)]
pub(crate) struct SolveFailure {
    pub message: String,
    pub gap: Option<Gap>,
}

impl From<String> for SolveFailure {
    fn from(message: String) -> Self {
        Self { message, gap: None }
    }
}

impl From<&str> for SolveFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    Material(Material),
    Site(String),
    RatedPower,
    PurchaseLimit(i32),
    LineLimit(usize),
    Capacity(#[serde(serialize_with = "CapacityKey::serialize")] Arc<CapacityKey>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Activity<L = usize> {
    /// In a compiled model the key is an index into its admitted candidates,
    /// not a column number or an index into the original order.
    Run(L),
    Purchase(i32),
}

#[derive(Default, Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Use column generation for automatic planning with HiGHS when available.
    #[default]
    Default,
    Full,
    Columns,
}

#[derive(Default, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Solve {
    /// 保留已配置的产线和上限，同时尝试其他可用设备和生产机制。
    #[schemars(title = "自动规划")]
    #[serde(default)]
    pub automatic: bool,
    #[serde(default)]
    #[schemars(title = "求解器", schema_with = "LpSolver::available_schema")]
    pub solver: LpSolver,
    #[serde(default)]
    #[cfg_attr(not(feature = "highs"), schemars(schema_with = "without_columns"))]
    /// default 自动选择，full 使用完整模型，columns 显式要求列生成。
    #[schemars(title = "建模方法")]
    pub method: Method,
    /// 留空使用默认定价。指定实现时需启用列生成。
    #[schemars(title = "定价实现")]
    pub pricing: Option<String>,
    /// 默认排除自动生成的估算候选。工程中已配置的估算产线需要显式允许。
    #[schemars(title = "允许估算")]
    #[serde(default)]
    pub allow_approximate: bool,
}

/// A finite analysis includes every admitted decision, even a line that
/// cannot run at the current optimum. Pricing strategies do not apply.
#[derive(Default, Debug, Clone, Copy)]
pub struct AnalysisOptions {
    /// Also include generated alternatives, retaining configured limits.
    pub automatic: bool,
    /// Estimated lines can change prices even if they have zero load.
    pub allow_approximate: bool,
}

#[cfg(not(feature = "highs"))]
fn without_columns(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type":"string","enum":["default","full"],"default":"default"})
}

#[derive(Debug, Serialize)]
pub struct ExcludedApproximation {
    pub kind: String,
    pub reason: String,
    pub count: usize,
}

impl ExcludedApproximation {
    pub fn note(&self) -> String {
        format!(
            "已排除 {} 的 {} 个估算候选。{}。如接受估算，请启用“允许估算”（allow_approximate）。",
            self.kind, self.count, self.reason
        )
    }
}

/// Run only after validation and deduplication. A generated copy cannot
/// turn a configured line into an optional alternative. Keep the order of
/// all admitted decisions before assigning LP and pricing indices.
fn retain_exact(choices: &mut Choices) -> Result<Vec<ExcludedApproximation>, String> {
    let mut groups = BTreeMap::new();
    for c in &choices.candidates {
        let Some(reason) = &c.process.approximation else {
            continue;
        };
        if c.configured {
            return Err(format!(
                "工程中已配置 {} 产线。{reason}。如接受估算，请启用“允许估算”（allow_approximate）。",
                c.line.kind
            ));
        }
        *groups.entry((&c.line.kind, reason)).or_insert(0) += 1;
    }
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let excluded = groups
        .into_iter()
        .map(|((kind, reason), count)| ExcludedApproximation {
            kind: kind.clone(),
            reason: reason.clone(),
            count,
        })
        .collect();
    choices
        .candidates
        .retain(|c| c.process.approximation.is_none());
    Ok(excluded)
}

fn compile(
    project: &Project,
    choices: &Choices,
) -> Result<ActivityTable<Resource, Activity>, String> {
    let mut input = ActivityTable::new();
    let candidates = &choices.candidates;
    for (key, cap) in &choices.capacities {
        input.row(Resource::Capacity(key.clone()), Row::AtMost(cap.maximum))?;
    }
    let rules = project.rules();
    let w = project.world();
    let mut targets = BTreeMap::new();
    for (_, t) in w.iter::<Target>() {
        targets.insert(Material::raw(t.item), t.per_second);
    }
    for (_, s) in w.iter::<Supply>() {
        targets.entry(Material::raw(s.item)).or_insert(0.);
    }
    for candidate in candidates {
        for p in &candidate.process.ports {
            targets.entry(p.material).or_insert(0.);
        }
    }
    for (id, target) in targets {
        let delivery = Delivery {
            target,
            allow_surplus: id.points == 0 && rules.allow_surplus.contains(&id.item),
        };
        input.row(Resource::Material(id), delivery.row())?;
    }
    let mut uncapped_sites = BTreeSet::new();
    for (_, site) in w.iter::<Site>() {
        if let Some(positions) = site.positions {
            input.row(
                Resource::Site(site.id.clone()),
                Row::AtMost(f64::from(positions)),
            )?;
        } else {
            uncapped_sites.insert(site.id.as_str());
        }
    }
    if let Some(cap) = rules.max_rated_kw {
        input.row(Resource::RatedPower, Row::AtMost(cap))?;
    }
    for (_, s) in w.iter::<Supply>() {
        let mut terms = vec![(Resource::Material(Material::raw(s.item)), 1.)];
        if let Some(cap) = s.max_per_second {
            let key = Resource::PurchaseLimit(s.item);
            input.row(key.clone(), Row::AtMost(cap))?;
            terms.push((key, 1.));
        }
        input.activity(Activity::Purchase(s.item), s.cost, terms)?;
    }
    for (i, c) in candidates.iter().enumerate() {
        let mut terms: Vec<_> = c
            .process
            .contributions()
            .map(|(i, n)| (Resource::Material(i), n))
            .collect();
        terms.extend(
            c.process
                .draws
                .iter()
                .map(|d| (Resource::Capacity(d.key.clone()), d.amount)),
        );
        let seconds = c.process.machine_seconds;
        if let Some(site) = &c.process.site
            && !uncapped_sites.contains(site.as_str())
        {
            terms.push((Resource::Site(site.clone()), seconds));
        }
        if rules.max_rated_kw.is_some() {
            terms.push((Resource::RatedPower, c.rated_kw * seconds));
        }
        if let Some(cap) = c.line.max_machines {
            let key = Resource::LineLimit(i);
            input.row(key.clone(), Row::AtMost(cap))?;
            terms.push((key, seconds));
        }
        let cost = seconds * (1.0 + rules.cost_per_kw * c.rated_kw);
        input.activity(Activity::Run(i), cost, terms)?;
    }
    Ok(input)
}

#[derive(Debug, Serialize)]
pub struct Running {
    pub candidate: Candidate<RecordedLine>,
    pub machine_name: String,
    pub activity_per_second: f64,
    pub machines: f64,
    /// Gross throughput in the same order as the recorded process ports.
    /// Only active lines own these values. Use [Self::port_rates] to pair them.
    port_rates: Box<[f64]>,
}

impl Running {
    /// Physical items per second. The native unit quantities remain in
    /// the candidate record. Do not reconstruct these rates from net flow
    /// or by round-tripping an exact order through the machine duty.
    pub fn port_rates(&self) -> impl ExactSizeIterator<Item = (&Port, f64)> {
        self.candidate
            .process
            .ports
            .iter()
            .zip(self.port_rates.iter().copied())
    }
}

/// Direct unmet prerequisites of a line in this answer. The line index
/// addresses the active solution, not a candidate, ECS or document offset.
#[derive(Debug, Serialize)]
pub struct StartupBlock {
    pub line: usize,
    pub missing: Vec<Material>,
}

#[derive(Debug, Serialize)]
pub struct Balance {
    #[serde(flatten)]
    pub material: Material,
    pub name: String,
    pub feed: f64,
    pub product: f64,
    pub returned: f64,
    pub purchase: f64,
    pub target: f64,
    pub surplus: f64,
}

/// Identical equipment may share duty within this one site. The line
/// indices retain the physical ports performing that work.
#[derive(Debug, Serialize)]
pub struct SiteMachine {
    pub machine: i32,
    pub lines: Vec<usize>,
    pub active: f64,
    pub minimum: u64,
}

/// Necessary positions for a fixed installation. Identical machines at one
/// site share load before rounding. Meeting the bound does not certify layout.
#[derive(Debug, Serialize)]
pub struct SiteLoad {
    pub site: String,
    pub positions: Option<u32>,
    pub active: f64,
    pub equipment: Vec<SiteMachine>,
    pub minimum_installed: u64,
    /// Unknown when the plan did not impose an on-site position limit.
    pub shortfall: Option<u64>,
}

fn site_loads(project: &Project, lines: &[Running]) -> Result<Vec<SiteLoad>, String> {
    let mut usage = BTreeMap::<&str, BTreeMap<i32, Vec<usize>>>::new();
    for (line, run) in lines.iter().enumerate() {
        let process = &run.candidate.process;
        if let Some(id) = &process.site {
            usage
                .entry(id)
                .or_default()
                .entry(process.machine)
                .or_default()
                .push(line);
        }
    }
    usage
        .into_iter()
        .map(|(id, equipment)| {
            let positions = project.site(id)?.positions;
            let mut total = Sum::default();
            let mut minimum = 0u64;
            let mut devices = Vec::new();
            for (machine, indices) in equipment {
                let mut amount = Sum::default();
                for &i in &indices {
                    amount.add(lines[i].machines);
                }
                total.add(amount.value());
                let units = amount.value().ceil();
                if !(0.0..u64::MAX as f64).contains(&units) {
                    return Err(format!("{id} 安装位置无法表示"));
                }
                minimum = minimum.checked_add(units as u64).ok_or("安装位置溢出")?;
                devices.push(SiteMachine {
                    machine,
                    lines: indices,
                    active: amount.value(),
                    minimum: units as u64,
                });
            }
            Ok(SiteLoad {
                site: id.into(),
                positions,
                active: total.value(),
                equipment: devices,
                minimum_installed: minimum,
                shortfall: positions.map(|n| minimum.saturating_sub(u64::from(n))),
            })
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct CapacityLoad {
    pub owner: CapacityOwner,
    #[serde(flatten)]
    pub capacity: Capacity,
    pub used: f64,
}

/// A published answer carries the project identity used to offer edits.
/// Plugins may inspect any value, but cannot rewrite the selected lines
/// and keep the same publication ticket.
///
/// ```compile_fail
/// fn replace(mut answer: metatorio_dsp::model::Answer) {
///     answer.lines.clear();
/// }
/// ```
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Answer {
    /// Only the solving snapshot can provide the editor context. Holding
    /// this report does not keep its World alive. Detached edits carry
    /// portable physical records instead of a process-local identifier.
    #[serde(skip)]
    origin: std::sync::Weak<Project>,
    values: AnswerValues,
}

impl std::ops::Deref for Answer {
    type Target = AnswerValues;
    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

#[derive(Debug, Serialize)]
pub struct AnswerValues {
    pub solver: LpSolver,
    pub automatic: bool,
    pub column_generation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing: Option<String>,
    /// Eligible decisions before the solver's support reduction.
    pub candidates: usize,
    pub retained_activities: usize,
    pub submitted: usize,
    pub pricing_passes: usize,
    pub max_violation: f64,
    pub objective: f64,
    pub active_machines: f64,
    pub rated_kw: f64,
    pub lines: Vec<Running>,
    pub balances: Vec<Balance>,
    pub sites: Vec<SiteLoad>,
    pub capacities: Vec<CapacityLoad>,
    pub installation_warnings: Vec<String>,
    /// Assumptions used by running lines only.
    pub approximation: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub excluded_approximations: Vec<ExcludedApproximation>,
    /// These items occur on both sides of the same running process. Their
    /// steady-state balance says nothing about how to prime it.
    pub recirculated: Vec<Material>,
    /// Empty-start check with this plan's actual purchases. Neither a bill
    /// of initial stock nor a guarantee of timed deployment.
    pub startup_blocked: Vec<StartupBlock>,
}

#[derive(Default)]
struct Flows {
    feed: Sum,
    product: Sum,
    sole_product: Option<(usize, usize)>,
    returned: Sum,
    purchase: f64,
}

fn summarize(
    doc: &Document,
    choices: Choices,
    excluded_approximations: Vec<ExcludedApproximation>,
    plan: Plan<Resource, Activity>,
    automatic: bool,
    pricing: Option<String>,
    program: &Program<Resource, Activity>,
) -> Result<Answer, String> {
    let catalog = doc.catalog();
    let project = doc.project();
    let Choices {
        candidates,
        capacities,
    } = choices;
    let count = candidates.len();
    let mut lines = Vec::new();
    let mut flows = BTreeMap::<Material, Flows>::new();
    let mut active = Sum::default();
    let mut power = Sum::default();
    let mut approximation = BTreeSet::new();
    for (_, target) in project.world().iter::<Target>() {
        flows.entry(Material::raw(target.item)).or_default();
    }
    for (&activity, &rate) in &plan.amounts {
        if let Activity::Purchase(item) = activity {
            flows.entry(Material::raw(item)).or_default().purchase = rate;
        }
    }
    for (i, candidate) in candidates.into_iter().enumerate() {
        let Some(&activity_per_second) = plan.amounts.get(&Activity::Run(i)) else {
            continue;
        };
        let machines = candidate.process.machine_seconds * activity_per_second;
        if !machines.is_finite() || machines <= 0. {
            return Err(format!("产线 {} 无法表示设备占用", i + 1));
        }
        active.add(machines);
        power.add(candidate.rated_kw * machines);
        if let Some(message) = &candidate.process.approximation {
            approximation.insert(message.clone());
        }
        let mut rates = Vec::with_capacity(candidate.process.ports.len());
        for port in &candidate.process.ports {
            let amount = port.units * activity_per_second;
            let flow = flows.entry(port.material).or_default();
            if !amount.is_finite() || amount <= 0. {
                return Err(format!("产线 {} 无法表示端口通量", i + 1));
            }
            match port.direction {
                Direction::Feed => flow.feed.add(amount),
                Direction::Product => {
                    flow.sole_product =
                        (flow.product.value() == 0.).then_some((lines.len(), rates.len()));
                    flow.product.add(amount);
                }
                Direction::Return => flow.returned.add(amount),
            }
            rates.push(amount);
        }
        let machine_name = catalog.item(candidate.process.machine)?.name.clone();
        lines.push(Running {
            candidate: candidate.recorded(&capacities),
            machine_name,
            activity_per_second,
            machines,
            port_rates: rates.into_boxed_slice(),
        });
    }
    let capacities = capacities
        .into_iter()
        .map(|(key, capacity)| {
            let owner = key.owner.clone();
            let used = plan.totals[&Resource::Capacity(key)];
            CapacityLoad {
                owner,
                capacity,
                used,
            }
        })
        .collect();
    let mut balances = Vec::new();
    for (material, f) in flows {
        let key = Resource::Material(material);
        // The original declaration survives both the full and reduced
        // catalogues. Never infer an outlet again from the item name.
        let delivery = Delivery::from_row(program.rows()[&key]).map_err(|e| e.to_string())?;
        let receipt = delivery
            .settle(plan.totals[&key])
            .map_err(|e| e.to_string())?;
        let mut amounts = [f.feed.value(), f.product.value(), f.returned.value()];
        if amounts.iter().any(|x| !x.is_finite()) {
            return Err(format!("物品 {material:?} 总流量溢出"));
        }
        // A single gross product with no other active terms has an
        // independent measurement: its equality RHS. Keep it only when
        // it implies this exact selected duty. Two adjacent orders can
        // round to identical machine loads (e.g. 120 / 159). No tolerance,
        // no redistribution among co-producers, no snapping inequalities.
        if !delivery.allow_surplus
            && delivery.target > 0.
            && f.purchase == 0.
            && amounts[0] == 0.
            && amounts[2] == 0.
            && let Some((line, port)) = f.sole_product
        {
            let run = &mut lines[line];
            if delivery.target / run.candidate.process.ports[port].units == run.activity_per_second
            {
                run.port_rates[port] = delivery.target;
                amounts[1] = delivery.target;
            }
        }
        balances.push(Balance {
            material,
            name: material.label(catalog)?,
            feed: amounts[0],
            product: amounts[1],
            returned: amounts[2],
            purchase: f.purchase,
            target: delivery.target,
            surplus: receipt.surplus,
        });
    }
    if !power.value().is_finite() || !active.value().is_finite() {
        return Err("设备总量或额定功率溢出".into());
    }
    let (recirculated, startup_blocked) = startup(&lines, &balances);
    let sites = site_loads(project, &lines)?;
    let mut installation_warnings = Vec::new();
    if sites.iter().any(|load| load.positions.is_none()) {
        installation_warnings
            .push("部分采集地点未限制位置数，安装前请按各地点的最少安装台数核实可用位置。".into());
    }
    for load in &sites {
        if let Some(positions) = load.positions
            && load.shortfall.is_some_and(|n| n > 0)
        {
            installation_warnings.push(format!(
                "{} 的连续解按机型取整后至少需要 {} 个位置，现有 {} 个。此方案无法直接安装。",
                load.site, load.minimum_installed, positions
            ));
        }
    }
    if !startup_blocked.is_empty() {
        installation_warnings.push(format!(
            "按本方案的实际采购，从空库存开始有 {} 条产线无法取得首批进料。表中列出直接等待的物料，补充上游库存可能同时解除多项等待。稳态结果仍有效。",
            startup_blocked.len()
        ));
    } else if !recirculated.is_empty() {
        installation_warnings.push("有物料在同一设备回流。请核对首批用量与回流优先级。".into());
    }
    Ok(Answer {
        origin: std::sync::Arc::downgrade(&doc.project),
        values: AnswerValues {
            sites,
            capacities,
            installation_warnings,
            solver: plan.solver,
            automatic,
            column_generation: plan.column_generation,
            pricing,
            candidates: count,
            retained_activities: program.activities().len(),
            submitted: plan.submitted,
            pricing_passes: plan.pricing_passes,
            max_violation: plan.max_violation,
            objective: plan.cost,
            active_machines: active.value(),
            rated_kw: power.value(),
            lines,
            balances,
            approximation: approximation.into_iter().collect(),
            excluded_approximations,
            recirculated,
            startup_blocked,
        },
    })
}

/// The number of enabled or retained candidates is immaterial here. All
/// running lines have strictly positive activity and strictly positive gross
/// ports. Keep coating points, including those of the agent itself.
fn startup(lines: &[Running], balances: &[Balance]) -> (Vec<Material>, Vec<StartupBlock>) {
    let mut recirculated = BTreeSet::new();
    let active = lines.iter().enumerate().map(|(line, work)| {
        let ports = &work.candidate.process.ports;
        let mut feeds = Vec::new();
        let mut products = Vec::new();
        for p in ports {
            match p.direction {
                Direction::Feed => feeds.push(p.material),
                Direction::Product | Direction::Return => products.push(p.material),
            }
        }
        recirculated.extend(products.iter().copied().filter(|m| feeds.contains(m)));
        (line, feeds, products)
    });
    let purchases = balances
        .iter()
        .filter(|b| b.purchase > 0.)
        .map(|b| b.material);
    let blocked = metatorio_reachability::blocked_inputs(active, purchases)
        .into_iter()
        .map(|(line, missing)| StartupBlock { line, missing })
        .collect();
    (recirculated.into_iter().collect(), blocked)
}

/// The program can be inspected or consumed by a solver. Its native keys
/// remain meaningful through the accompanying bindings after that move.
pub struct AnalysisModel<'a> {
    pub program: Program<Resource, Activity>,
    pub bindings: ModelBindings<'a>,
}

/// `Run(i)` and `LineLimit(i)` refer to the same physical candidate.
/// Use its gross ports for feeds and returns, not the net LP coefficients.
pub struct ModelBindings<'a> {
    pub catalog: &'a Catalog,
    pub choices: Choices,
    pub excluded: Vec<ExcludedApproximation>,
}

impl ModelBindings<'_> {
    /// Explain infeasibility in the admitted model without attributing a
    /// solver or numerical failure to the exclusion of estimated lines.
    pub fn describe(&self, error: Error) -> String {
        let mut message = error.to_string();
        if matches!(error, Error::Infeasible) {
            for group in &self.excluded {
                message.push('\n');
                message.push_str(&group.note());
            }
        }
        message
    }

    fn order_error(&self, error: Error, project: &Project, automatic: bool) -> SolveFailure {
        if !matches!(error, Error::Infeasible) {
            return self.describe(error).into();
        }
        let mut failure = SolveFailure::from(self.describe(error));
        if let Some(reason) = diagnostics::explain(project, self) {
            failure.message.push('\n');
            failure.message.push_str(&reason.message);
            failure.gap = reason.gap;
        }
        if !automatic {
            failure.message.push_str("\n本次仅使用已配置的产线。可开启“自动规划”尝试其他工艺和设备，采集地点和外供仍需在订单中指定。");
        }
        failure
    }
}

// Backend-specific commands must report an unavailable backend before
// generating alternatives or diagnosing even a structurally empty order.
pub(crate) fn require_backend(solver: LpSolver) -> Result<(), String> {
    if solver.is_available() {
        Ok(())
    } else {
        Err(solver.unavailable_reason())
    }
}

impl Document {
    /// Clones share the solved snapshot. Editing or independently loading
    /// even the same bytes produces a new owner for images and suggestions.
    pub(crate) fn owns(&self, plan: &Answer) -> bool {
        plan.origin
            .ptr_eq(&std::sync::Arc::downgrade(&self.project))
    }

    /// Compile the full LP for an independent analysis, using the same
    /// configured limits, constraints and approximation policy as a solve.
    /// Reading its coefficients does not require a local solver.
    pub fn analysis_model(&self, input: AnalysisOptions) -> Result<AnalysisModel<'_>, String> {
        self.problem(input, false).map_err(|e| e.message)
    }

    fn problem(
        &self,
        input: AnalysisOptions,
        reduce: bool,
    ) -> Result<AnalysisModel<'_>, SolveFailure> {
        let mut choices = self.candidates(input.automatic)?;
        let excluded = if input.allow_approximate {
            Vec::new()
        } else {
            retain_exact(&mut choices)?
        };
        let bindings = ModelBindings {
            catalog: self.catalog(),
            choices,
            excluded,
        };
        // Orders always have a positive delivery. An empty model cannot
        // supply it, and the full LP builder requires at least one activity.
        if bindings.choices.candidates.is_empty()
            && self.project.world().iter::<Supply>().next().is_none()
        {
            return Err(bindings.order_error(Error::Infeasible, &self.project, input.automatic));
        }
        // Full is the independent unpruned reference. A reduced program
        // retains original activity keys, so it can borrow the same ports.
        let builder = compile(&self.project, &bindings.choices)?;
        let program = if reduce {
            builder.finish_relevant()
        } else {
            builder.finish().map_err(Error::Str)
        }
        .map_err(|e| bindings.order_error(e, &self.project, input.automatic))?;
        Ok(AnalysisModel { program, bindings })
    }

    /// Optional analyses and exporters consume the same validated physical
    /// decisions as a headless or GUI solve.
    pub fn evaluate(&self, input: Solve) -> Result<Answer, String> {
        self.evaluate_diagnosed(input).map_err(|e| e.message)
    }

    pub(crate) fn evaluate_diagnosed(&self, input: Solve) -> Result<Answer, SolveFailure> {
        if matches!(input.method, Method::Full) && input.pricing.is_some() {
            return Err("全量 LP 不接受定价提供者".into());
        }
        let required = matches!(input.method, Method::Columns) || input.pricing.is_some();
        if required && input.solver != LpSolver::Highs {
            return Err("列生成需要 HiGHS".into());
        }
        // Resolve before running any candidate generators. Only a default
        // request may use the full model when pricing is disabled.
        #[cfg(feature = "highs")]
        let selected = if required {
            Some(
                self.games
                    .select::<crate::pricing::Pricing>(input.pricing.as_deref())?,
            )
        } else if matches!(input.method, Method::Default)
            && input.automatic
            && input.solver == LpSolver::Highs
        {
            self.games.optional::<crate::pricing::Pricing>()?
        } else {
            None
        };
        #[cfg(feature = "highs")]
        let reduce = selected.is_some();
        #[cfg(not(feature = "highs"))]
        let reduce = {
            if required {
                return Err("当前戴森球计划插件未编译 HiGHS 定价".into());
            }
            false
        };
        require_backend(input.solver)?;
        let AnalysisModel { program, bindings } = self.problem(
            AnalysisOptions {
                automatic: input.automatic,
                allow_approximate: input.allow_approximate,
            },
            reduce,
        )?;
        let full = || program.solve(input.solver).map(|plan| (plan, None));
        #[cfg(feature = "highs")]
        let result = if let Some(pricer) = selected {
            program
                .solve_generated_by(Default::default(), |r| {
                    (pricer.provider)(&bindings.choices.candidates, r)
                })
                .map(|plan| (plan, Some(pricer.id().to_owned())))
        } else {
            full()
        };
        #[cfg(not(feature = "highs"))]
        let result = full();
        let (plan, pricing) =
            result.map_err(|error| bindings.order_error(error, &self.project, input.automatic))?;
        summarize(
            self,
            bindings.choices,
            bindings.excluded,
            plan,
            input.automatic,
            pricing,
            &program,
        )
        .map_err(Into::into)
    }
}
