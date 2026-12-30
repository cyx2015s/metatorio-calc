//! Analyse the same native decisions as a full solve, including shared
//! limits. A non-basic activity also needs its own exact process identity.
use crate::{
    Document,
    model::{Activity, Problem, Resource, describe},
    order::Line,
};
use metatorio_insights::{Named, Report};
use metatorio_solver::LpSolver;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// 同时评估自动规划允许的所有生产方式。
    #[serde(default)]
    #[schemars(title = "自动规划")]
    pub automatic: bool,
    #[serde(default)]
    #[schemars(title = "求解器", schema_with = "LpSolver::available_schema")]
    pub solver: LpSolver,
    /// 估算候选可能改变边际价格，即使最终没有使用。
    #[serde(default)]
    #[schemars(title = "允许估算")]
    pub allow_approximate: bool,
}

#[derive(Serialize)]
pub struct LineKey {
    /// Zero-based index used by line limits within this report only.
    pub index: usize,
    pub configured: bool,
    pub line: Line,
}

pub type Marginals =
    metatorio_insights::Marginals<Document, Options, Report<Resource, Activity<LineKey>, Options>>;

pub fn install(app: &mut ecs_app::App) {
    Marginals::install(app, prices);
}

fn prices(
    document: &Document,
    input: Options,
) -> Result<Report<Resource, Activity<LineKey>, Options>, String> {
    let Problem {
        choices,
        model,
        excluded,
    } = document.problem(
        input.solver,
        input.automatic,
        input.allow_approximate,
        false,
    )?;
    let catalog = document.catalog();
    let label = |i: usize| {
        let c = &choices.candidates[i];
        format!("#{} · {} · {}", i + 1, c.process.title, c.process.machine)
    };
    let mut report = metatorio_insights::analyze(
        model,
        input.solver,
        input,
        |resource| {
            let (title, unit) = match &resource {
                Resource::Material(m) => (m.label(catalog)?, "个/秒"),
                Resource::Site(id) => (format!("矿区 {id}"), "位置"),
                Resource::RatedPower => ("额定工作功率".to_owned(), "kW"),
                Resource::PurchaseLimit(id) => {
                    (format!("外供上限 · {}", catalog.item(*id)?.name), "个/秒")
                }
                Resource::LineLimit(i) => (format!("设备上限 · {}", label(*i)), "台"),
                Resource::Capacity(id) => {
                    let cap = &choices.capacities[id];
                    (cap.label.clone(), cap.unit.as_str())
                }
            };
            Ok(Named::new(resource, title, unit))
        },
        |activity| {
            Ok(match activity {
                Activity::Purchase(id) => Named::new(
                    Activity::Purchase(id),
                    format!("外购 · {}", catalog.item(id)?.name),
                    "个/秒",
                ),
                Activity::Run(index) => {
                    let c = &choices.candidates[index];
                    Named::new(
                        Activity::Run(LineKey {
                            index,
                            configured: c.configured,
                            line: c.line.clone(),
                        }),
                        label(index),
                        format!("{}/秒", c.process.unit),
                    )
                }
            })
        },
    )
    .map_err(|e| describe(e, &excluded))?;
    report
        .notes
        .push("价格来自连续稳态模型，不能据此推断整机占位、初装或运输可行性。".to_owned());
    report
        .notes
        .extend(excluded.iter().map(|group| group.note()));
    let assumptions: BTreeSet<_> = choices
        .candidates
        .into_iter()
        .filter_map(|c| c.process.approximation)
        .collect();
    report.notes.extend(assumptions);
    Ok(report)
}
