//! Format published solver results once on the worker, not on every frame.
use crate::project::Scope;
use metatorio_core::{DualVar, IdWithQuality};
use metatorio_runtime::{MechanicId, SolveStatus, UniverseSolveStatus};
use metatorio_shell::host::Solution;
use std::collections::HashMap;

pub(crate) struct Readings {
    pub cost: f64,
    pub loads: HashMap<MechanicId, f64>,
    pub flows: Vec<(String, f64)>,
}

pub(crate) struct ResultView {
    pub revision: u64,
    pub context_generation: Option<u64>,
    pub scope: Scope,
    pub readings: Result<Readings, String>,
    pub notices: Vec<String>,
}

fn qualified(id: &IdWithQuality) -> String {
    if id.quality == "normal" {
        id.id.clone()
    } else {
        format!("{} · {}", id.id, id.quality)
    }
}

pub(crate) fn label(flow: &DualVar) -> String {
    match flow {
        DualVar::Item(id) => qualified(id),
        DualVar::Entity(id) => format!("实体 · {}", qualified(id)),
        DualVar::Fluid {
            name,
            temperature: [lo, hi],
        } if lo == hi => format!("{name} · {lo} °C"),
        DualVar::Fluid {
            name,
            temperature: [lo, hi],
        } => format!("{name} · {lo}–{hi} °C"),
        DualVar::Electricity => "电力".into(),
        DualVar::Heat => "热量".into(),
        DualVar::HeatAt { temperature } => format!("热量 · {} °C", temperature.0),
        DualVar::Pollution { name } => format!("排放 · {name}"),
        // Preserve filters, fuel categories and any future identities.
        other => format!("{other:?}"),
    }
}
pub(crate) fn unit(flow: &DualVar) -> &'static str {
    if flow.is_energy() { "W" } else { "/s" }
}

impl ResultView {
    pub fn new(solution: Solution<'_>) -> Self {
        let (scope, revision, report, readings) = match solution {
            Solution::Factory(r) => (
                Scope::factory(r.project, r.factory),
                r.revision,
                &r.report,
                match &r.status {
                    SolveStatus::Solved {
                        cost,
                        mechanics,
                        flows,
                    } => Ok(Readings {
                        cost: *cost,
                        loads: mechanics
                            .iter()
                            .filter(|m| !m.is_virtual)
                            .map(|m| (m.mechanic, m.amount))
                            .collect(),
                        flows: flows
                            .iter()
                            .map(|b| (format!("{}  {}", label(&b.flow), unit(&b.flow)), b.amount))
                            .collect(),
                    }),
                    SolveStatus::NotSolved { description, .. } => Err(description.clone()),
                },
            ),
            Solution::Universe(r) => (
                Scope::universe(r.project, r.universe),
                r.revision,
                &r.report,
                match &r.status {
                    UniverseSolveStatus::Solved {
                        cost,
                        mechanics,
                        flows,
                    } => Ok(Readings {
                        cost: *cost,
                        loads: mechanics.iter().map(|m| (m.mechanic, m.amount)).collect(),
                        flows: flows
                            .iter()
                            .map(|b| {
                                (
                                    format!(
                                        "{} · {}  {}",
                                        b.flow.location,
                                        label(&b.flow.flow),
                                        unit(&b.flow.flow)
                                    ),
                                    b.amount,
                                )
                            })
                            .collect(),
                    }),
                    UniverseSolveStatus::NotSolved { description, .. } => Err(description.clone()),
                },
            ),
        };
        let mut notices = report.planning_notices.clone();
        if let Some(limit) = &report.module_search_limit {
            notices.push(format!(
                "{} 只枚举了 {} 个插件组合，可能有更优方案。",
                limit.machine, limit.combinations
            ));
        }
        if let Some(count) = report.temperature_witnesses {
            notices.push(format!("保留 {count} 条用于温度转换的零负荷配置。"));
        }
        Self {
            revision,
            context_generation: report.context_generation,
            scope,
            readings,
            notices,
        }
    }
}
