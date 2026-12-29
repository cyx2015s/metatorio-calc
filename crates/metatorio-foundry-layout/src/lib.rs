//! A Foundry extension built only on public native equipment and solution APIs.
//! Providers choose geometry. They do not control the factory quantities,
//! declare the receipt, or certify their own proposals.

mod duty;
mod geometry;

use ecs_app::App;
use metatorio_foundry::{
    LOADER_ID, Report,
    game::{Document, Estimate, Solution, Solve},
};
use metatorio_games::{Capability, Operation, Provider, Selected, Service};
use metatorio_tasks::check_cancelled;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub use duty::{Boundary, Exchange, Mixer, NetworkCheck, PortRate};
pub use geometry::{Grid, Space, rows};

pub struct Blueprint;

/// Place each solved mixer type, including its reserved exterior strips.
/// An individual grid may cover part of one type. The verifier will
/// check the complete multiset and all inter-grid clearances.
pub type Planner = dyn Fn(&[Mixer<'_>], Site) -> Result<Vec<Grid>, String> + Send + Sync;

impl Capability for Blueprint {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "blueprint";
    type Provider = Planner;
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, schemars::JsonSchema)]
pub struct Site {
    /// 含端口外侧的预留格，留空不限。
    #[schemars(title = "场地最大宽度（格）", range(min = 1))]
    pub max_width: Option<u64>,
    /// 含端口外侧的预留格，留空不限。
    #[schemars(title = "场地最大高度（格）", range(min = 1))]
    pub max_height: Option<u64>,
    /// 默认按实际负荷计应力。启用后，整机同时满载超出网络容量时拒绝交付这份布局。
    #[serde(default)]
    #[schemars(title = "要求整机满载时应力也不超限")]
    pub require_installed_stress: bool,
}

impl Site {
    fn validate(self) -> Result<(), String> {
        if self.max_width == Some(0) || self.max_height == Some(0) {
            return Err("场地宽高须为正整数，留空表示不限制。".into());
        }
        Ok(())
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// 连续设备负荷、按次平均燃料和充足的初装工具。二维布局不验证传输速度与逐刻调度。
    #[serde(default)]
    #[schemars(title = "接受稳态近似")]
    pub allow_approximate: bool,
    /// 使用已编译的后端名称，留空使用默认值。
    #[schemars(title = "求解器")]
    pub solver: Option<String>,
    #[serde(flatten)]
    pub site: Site,
}

/// A checked construction sheet. A grid encodes a Cartesian repetition
/// of one mixer template, including port locations, load and tool count.
#[derive(Debug, Serialize)]
pub struct Layout<'a> {
    pub recipe: &'a str,
    pub solver: &'static str,
    pub column_generation: bool,
    pub continuous_cost: f64,
    pub site: Site,
    pub space: Space,
    pub mixers: Vec<Mixer<'a>>,
    pub grids: Vec<Grid>,
    pub installed_machines: u64,
    pub tool: &'a metatorio_foundry::Item,
    pub installed_tools: u64,
    pub networks: Vec<NetworkCheck<'a>>,
    pub boundary: Boundary<'a>,
    pub notes: Vec<String>,
}

impl Operation for Blueprint {
    type Document = Document;
    type Input = Input;

    fn invoke<'a>(
        document: &'a Document,
        selected: Selected<'a, Self>,
        input: Input,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        input.site.validate()?;
        let Estimate { model, answer } = document.evaluate(Solve {
            allow_approximate: input.allow_approximate,
            solver: input.solver,
        })?;
        let estimate = Estimate {
            model,
            answer: build(answer, input.site, selected.provider)?,
        };
        Ok(metatorio_games::present(estimate, |r| {
            let layout = &r.answer;
            let mut view = metatorio_games::ReportView::default();
            view.fact("安装台数", layout.installed_machines);
            view.fact("初装工具", layout.installed_tools);
            view.fact(
                "占地范围",
                format!("{} × {}", layout.space.width, layout.space.height),
            );
            view.table(
                "设备阵列",
                ["设备", "左上角", "列", "行"],
                &layout.grids,
                |g| {
                    [
                        g.machine.clone(),
                        format!("{}, {}", g.origin[0], g.origin[1]),
                        g.columns.to_string(),
                        g.rows.to_string(),
                    ]
                },
            );
            view.table(
                "应力校核",
                ["网络", "运行", "全开", "上限", "超额"],
                &layout.networks,
                |n| {
                    [
                        n.network.to_owned(),
                        n.used.to_string(),
                        n.installed.to_string(),
                        n.capacity.to_string(),
                        n.overload.to_string(),
                    ]
                },
            );
            view.notes = layout.notes.clone();
            view
        }))
    }
}

/// Use exactly the solution already selected by an on-demand planner or
/// an in-process exporter. There is no recompilation or second LP solve.
pub fn from_solution<'a>(
    solution: &Solution<'a>,
    site: Site,
    planner: &Planner,
) -> Result<Layout<'a>, String> {
    site.validate()?;
    build(solution.report(), site, planner)
}

/// Recheck a proposed or edited set of placements against the original
/// solved order. Only coordinates, native mixer IDs and repetition counts
/// are imported. Every rate, dimension and verdict is rebuilt.
pub fn verify<'a>(
    solution: &Solution<'a>,
    site: Site,
    grids: Vec<Grid>,
) -> Result<Layout<'a>, String> {
    site.validate()?;
    build(solution.report(), site, |_, _| Ok(grids))
}

fn build<'a>(
    mut report: Report<'a>,
    site: Site,
    propose: impl FnOnce(&[Mixer<'a>], Site) -> Result<Vec<Grid>, String>,
) -> Result<Layout<'a>, String> {
    check_cancelled()?;
    let equipment = std::mem::take(&mut report.equipment);
    let mixers = equipment
        .into_iter()
        .map(|e| Mixer::new(e, &report))
        .collect::<Result<Vec<_>, _>>()?;
    let mut notes = vec![
        "每种设备按求解负荷向上取整并均摊任务，每台安装一把工具。成本保持原连续解。".into(),
        "坐标以格计，原点在左上，向右和向下为正。端口预留接入格，燃料独立供应。未布线、铺带或验证逐刻调度。".into(),
    ];
    if mixers.iter().any(|m| m.implicit_north) {
        notes.push("未设置朝向的设备采用原文坐标，北侧进料、南侧出料。".into());
    }
    let grids = propose(&mixers, site)?;
    check_cancelled()?;
    let (space, installed_machines) = geometry::verify(&mixers, site, &grids)?;
    let (boundary, networks) = duty::verify(&report, &mixers, site, &mut notes)?;
    Ok(Layout {
        recipe: &report.recipe.id,
        solver: report.solver.as_str(),
        column_generation: report.column_generation,
        continuous_cost: report.cost,
        site,
        space,
        mixers,
        grids,
        installed_machines,
        tool: &report.recipe.installed_tool,
        installed_tools: installed_machines,
        networks,
        boundary,
        notes,
    })
}

/// Register only the command. A host may then install a different
/// implementation with Provider::new::<Blueprint>(...).
pub fn install_service(app: &mut App) {
    app.provide::<Service>(Service::command::<Blueprint>(
        "混料车间蓝图",
        "按求解负荷排布整机，核对占地、物料、燃料、初装工具与网络应力。输出可展开的二维网格和端口。",
    ));
}

pub fn install(app: &mut App) {
    install_service(app);
    app.provide::<Provider>(
        Provider::new::<Blueprint>(
            "rows",
            "按机型分行",
            "同型号设备紧邻排布，为进出口保留独立接入格。场地不足时报告该排布的限制。",
            Arc::new(rows),
        )
        .preferred(),
    );
}
