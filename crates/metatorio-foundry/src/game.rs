//! The foundry game's public extension contract. The application installs
//! these services independently of the text loader and optional form.

use super::{Activity, Compiled, Exclusion, LOADER_ID, Project, Report, Resource};
use ecs_app::App;
use metatorio_activity_io::NativeExport;
use metatorio_games::{Capability, Game, Provider, Service};
use metatorio_solver::activities::{Plan, PlanValues};
use std::sync::Arc;

#[cfg(feature = "highs")]
pub mod pricing;

/// An exporter receives the original document and the matching sparse
/// solution. It may use the game's equipment report or read native keys
/// directly without constructing that report.
pub struct Export;
impl Capability for Export {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "export";
    type Provider = dyn Fn(Solution<'_>) -> NativeExport + Send + Sync;
}

pub const EQUIPMENT: &str = "equipment";

/// The domain SDK without any default implementation.
pub fn contracts(app: &mut App) {
    app.provide::<Game>(
        Game::new(LOADER_ID, "黄铜混料", "热模式、设备与应力网络").with_adapters(super::bind),
    );
    app.provide::<Service>(Service::new::<Export>(
        "导出",
        "使用同一次求解的原生工程与负荷",
    ));
    #[cfg(feature = "highs")]
    app.provide::<Service>(Service::new::<pricing::Pricer>(
        "混料设备定价",
        "按需向主问题提交设备方案",
    ));
}

/// Installs the contracts and standard implementations. Other plugins
/// need only register a [Provider] for [Export] to add another option.
pub fn install(app: &mut App) {
    contracts(app);
    app.provide::<Provider>(
        Provider::new::<Export>(
            EQUIPMENT,
            "设备与端口清单",
            "列出连续负荷、初装工具和端口朝向",
            Arc::new(equipment),
        )
        .preferred(),
    );
    #[cfg(feature = "highs")]
    pricing::install(app);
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
