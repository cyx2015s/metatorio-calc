//! The foundry game's public extension contract. The application installs
//! these services independently of the text loader and optional form.

use super::{Activity, Compiled, Exclusion, LOADER_ID, Project, Report, Resource};
use ecs_app::App;
use metatorio_activity_io::NativeExport;
use metatorio_games::{Capability, Game, Provider, Selected, Service};
use metatorio_production::{Plan, PlanValues};
use std::sync::{Arc, LazyLock};

pub mod candidates;
#[cfg(feature = "highs")]
pub mod dispatch;
mod editor;
#[cfg(feature = "marginals")]
pub mod prices;
pub use editor::Parameters;
#[cfg(feature = "highs")]
pub mod pricing;
pub mod worksheet;

/// An exporter receives the original document and the matching sparse
/// solution. It may use the game's equipment report or read native keys
/// directly without constructing that report.
pub struct Export;
impl Capability for Export {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "export";
    type Provider = dyn Fn(Solution<'_>) -> NativeExport + Send + Sync;
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Solve {
    /// Accept continuous steady-state estimates, time-averaged fuel and
    /// unlimited unworn tools. No startup inventory or layout guarantee.
    #[serde(default)]
    pub allow_approximate: bool,
    pub solver: Option<String>,
}

/// The native answer and the assumptions under which it was computed.
#[derive(serde::Serialize)]
pub struct Estimate<T> {
    pub model: metatorio_activity_io::Model,
    pub answer: T,
}

impl Project {
    // Opening and editing check the same physical constraints. An order
    // need not be feasible (or authorized for a solve) to be saved.
    fn validate_order(&self) -> Result<(), String> {
        let networks = self.declare_rows(|_, _| Ok(()))?;
        self.mixers(&networks, |_| Ok(()))?;
        Ok(())
    }

    fn authorized(&self, allow: bool) -> Result<metatorio_activity_io::Model, String> {
        let model = self.model();
        model.authorize_solve(allow).map_err(|e| {
            format!(
                "{} — {}. {}",
                e.code,
                e.message,
                model.assumptions.join(" ")
            )
        })?;
        Ok(model)
    }
}

impl Solve {
    fn backend(&self) -> Result<metatorio_solver::LpSolver, String> {
        self.solver
            .as_deref()
            .map(str::parse)
            .transpose()
            .map(Option::unwrap_or_default)
    }
}

/// A validated order. The session owns the provider choices, so editing
/// the order cannot accidentally discard or change the selected algorithms.
pub struct Document {
    project: Project,
}

impl TryFrom<Project> for Document {
    type Error = String;

    fn try_from(project: Project) -> Result<Self, Self::Error> {
        project.validate_order()?;
        Ok(Self { project })
    }
}

impl Document {
    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Run the same authorized solve as the basic game command. A game
    /// extension can inspect its typed result without a transport round trip.
    pub fn evaluate(&self, input: Solve) -> Result<Estimate<Report<'_>>, String> {
        let model = self.project.authorized(input.allow_approximate)?;
        let answer = self
            .project
            .compile()?
            .solve(input.backend()?)
            .map_err(|e| e.to_string())?;
        Ok(Estimate { model, answer })
    }
}

impl metatorio_games::Document for Document {
    const GAME: &'static str = LOADER_ID;
    const EXAMPLE: Option<&'static str> = Some(super::EXAMPLE);
    type Selection = metatorio_games::Empty;
    type Solve = Solve;

    fn open(
        _: &metatorio_games::Games,
        _: &mut metatorio_games::Slots<'_>,
        source: metatorio_games::Source<'_>,
        _: Self::Selection,
    ) -> Result<Self, String> {
        let project = super::parse_project(source.document)
            .map_err(|e| format!("{} — {}", e.code, e.message))?;
        project.try_into()
    }

    fn solve(&self, input: Solve) -> Result<impl metatorio_games::Response, String> {
        Ok(metatorio_games::present(self.evaluate(input)?, |solved| {
            let mut v = metatorio_games::ReportView::default();
            let r = &solved.answer;
            v.fact("目标 /s", r.target_per_second);
            v.fact("连续成本", r.cost);
            v.fact("求解器", r.solver.label());
            v.table(
                "设备负荷",
                ["设备", "等效台数"],
                &r.equipment,
                |e| [e.machine.id.clone(), e.equivalents.to_string()],
            );
            v.table(
                "外购物料",
                ["物品", "变体", "每秒外购"],
                &r.imports,
                |i| {
                    [
                        i.supply.item.id.clone(),
                        i.supply.item.variant.clone(),
                        i.per_second.to_string(),
                    ]
                },
            );
            v.table(
                "应力网络",
                ["网络", "使用量", "上限"],
                &r.stress,
                |s| {
                    [
                        s.network.id.clone(),
                        s.used.to_string(),
                        s.network.capacity.to_string(),
                    ]
                },
            );
            v
        }))
    }
}

impl metatorio_games::Editable for Document {
    // This game permits editors of the whole order, including geometry.
    // Saving an edited order requires the same checks as opening a new one.
    type Draft<'a> = Project;
    fn propose(
        &self,
        apply: impl FnOnce(&mut Project) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        let mut project = self.project.clone();
        apply(&mut project)?;
        if project == self.project {
            return Ok(None);
        }
        Self::try_from(project).map(Some)
    }
}

impl metatorio_games::Writable for Document {
    fn save(&self) -> Result<String, String> {
        serde_json::to_string_pretty(&self.project).map_err(|e| e.to_string())
    }

    fn selection(&self) -> Self::Selection {
        metatorio_games::Empty {}
    }
}

impl metatorio_games::Operation<Document> for Export {
    type Input = Solve;
    fn invoke<'a>(
        document: &'a Document,
        exporter: Selected<'a, Self>,
        input: Solve,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let project = document.project();
        let model = project.authorized(input.allow_approximate)?;
        let compiled = project.compile()?;
        let plan = compiled
            .program
            .solve(input.backend()?)
            .map_err(|e| e.to_string())?;
        Ok(Estimate {
            model,
            answer: compiled.export_with(&plan, exporter.provider),
        })
    }
}

pub const EQUIPMENT: &str = "equipment";

fn base_contracts(app: &mut App) {
    app.provide::<Game>(
        Game::writable::<Document>("黄铜混料", "热模式、设备与应力网络").with_adapters(super::bind),
    );
    app.provide::<Service>(Service::editor::<Document, Parameters>(
        "调整参数",
        "按字段修改原生混料工程，保留物料、设备与端口定义",
    ));
    app.provide::<Service>(
        Service::worksheet::<Document, worksheet::Orders>(
            "混料订单",
            "调整目标、选机、应力和原料采购",
        )
        .requires::<Parameters>(),
    );
    app.provide::<Service>(Service::command::<Document, Export>(
        "导出",
        "使用同一次求解的原生工程与负荷",
    ));
    app.provide::<Service>(Service::command::<Document, candidates::Candidates>(
        "混料设备候选",
        "查看物理筛选、保留设备和等量替代依据",
    ));
}

#[cfg(feature = "highs")]
fn pricing_contract(app: &mut App) {
    app.provide::<Service>(
        Service::command::<Document, pricing::Pricer>("混料设备定价", "按需向主问题提交设备方案")
            .requires::<candidates::Candidates>(),
    );
}

/// The domain SDK without any default implementation.
pub fn contracts(app: &mut App) {
    base_contracts(app);
    #[cfg(feature = "highs")]
    pricing_contract(app);
}

/// The game and its candidate algorithm, without column pricing.
pub fn install_base(app: &mut App) {
    base_contracts(app);
    candidates::install(app);
}

#[cfg(feature = "highs")]
pub fn install_pricing(app: &mut App) {
    pricing_contract(app);
    pricing::install(app);
}

/// Install the game with its standard candidate and pricing algorithms.
/// Hosts may supply their own parameter editor and exporter independently.
pub fn install_core(app: &mut App) {
    install_base(app);
    #[cfg(feature = "highs")]
    install_pricing(app);
}

// The loader revision covers this exact editor. An independent provider
// may legitimately reuse its wire ID in a different installation.
static STANDARD_PARAMETERS: LazyLock<Arc<<Parameters as Capability>::Provider>> =
    LazyLock::new(|| Arc::new(crate::edit_project));

impl Parameters {
    pub(super) fn is_standard(selected: &Selected<'_, Self>) -> bool {
        selected.is_implementation(&STANDARD_PARAMETERS)
    }
}

pub fn install_parameters(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Parameters>(
            "standard",
            "混料参数",
            "调整产量、网络应力上限、混料设备及端口朝向",
            Arc::clone(&STANDARD_PARAMETERS),
        )
        .preferred(),
    );
    worksheet::install(app);
}

pub fn install_export(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Export>(
            EQUIPMENT,
            "设备与端口清单",
            "列出连续负荷、初装工具和端口朝向",
            Arc::new(equipment),
        )
        .preferred(),
    );
}

/// Install all standard implementations, including the optional analysis
/// when compiled in. See [install_core] for selective installation.
pub fn install(app: &mut App) {
    install_core(app);
    install_parameters(app);
    install_export(app);
    #[cfg(feature = "marginals")]
    prices::install(app);
}

/// Borrowed directly from an on-demand run, or created after checking
/// the finite program's in-process identity. Callers cannot mix documents.
pub struct Solution<'a> {
    project: &'a Project,
    plan: &'a PlanValues<Resource, Activity>,
    excluded: &'a [Exclusion<'a>],
}

impl<'a> Solution<'a> {
    pub fn project(&self) -> &'a Project {
        self.project
    }

    pub fn plan(&self) -> &'a PlanValues<Resource, Activity> {
        self.plan
    }

    pub fn report(&self) -> Report<'a> {
        self.project.report(self.plan, self.excluded)
    }
}

impl Compiled<'_> {
    /// A native application may run multiple exporters on the same plan.
    /// Even a recompilation of identical input has a different plan owner.
    pub fn export_with(
        &self,
        plan: &Plan<Resource, Activity>,
        exporter: &<Export as Capability>::Provider,
    ) -> NativeExport {
        if !self.program.owns_plan(plan) {
            return NativeExport::Unavailable {
                reason: "方案来自另一份编译结果，请用当前混料工程重新求解".into(),
            };
        }
        exporter(Solution {
            project: self.project,
            plan,
            excluded: &self.excluded,
        })
    }
}

pub(crate) fn equipment(solution: Solution<'_>) -> NativeExport {
    let report = solution.report();
    let tool = &report.recipe.installed_tool;
    let mut details = vec![format!(
        "每台混料机初装 1 件 {}（{}）。按连续负荷计算，未验证整机部署或启动库存。",
        tool.id, tool.variant,
    )];
    for eq in &report.equipment {
        let machine = &eq.machine;
        let footprint = &machine.footprint;
        if let Some(layout) = &eq.layout {
            details.push(format!(
                "{} · {} 台等效负荷 · {} {} × {} 格 · {} 入 {} 出 · 网络 {}",
                machine.id,
                eq.equivalents,
                layout.orientation.label(),
                layout.width,
                layout.height,
                footprint.north_inputs.len(),
                footprint.south_outputs.len(),
                machine.network
            ));
            continue;
        }
        details.push(format!(
            "{} · {} 台等效负荷 · {} × {} 格 · {} 个端口 · 网络 {}",
            machine.id,
            eq.equivalents,
            footprint.width,
            footprint.height,
            eq.exterior_tiles.len(),
            machine.network
        ));
    }
    for load in &report.stress {
        details.push(format!(
            "{} · 已用 {} / {} SU",
            load.network.id, load.used, load.network.capacity
        ));
    }
    for excluded in &report.excluded {
        details.push(format!("未选入 {} · {}", excluded.machine, excluded.reason));
    }
    NativeExport::json("混料设备与端口清单", details, &report)
}
