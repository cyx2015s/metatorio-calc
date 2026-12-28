//! Format published solver results once on the worker, not on every frame.
use crate::project::Scope;
use metatorio_core::{DualVar, IdWithQuality};
use metatorio_runtime::{
    MechanicId, SolveStatus, UniverseSolveStatus,
    solve::{SolveDiagnostics, WorkspaceId},
};
use metatorio_shell::host::Solution;
use std::collections::HashMap;

pub(crate) struct Readings {
    pub cost: f64,
    pub loads: HashMap<MechanicId, f64>,
    pub flows: Vec<(String, f64)>,
    transactions: Vec<Transaction>,
}

// These are separate positive LP quantities. Net flows do not identify
// purchases, sales or the total charge on a particular resource.
struct Transaction {
    caption: String,
    amount: String,
    charge: String,
    detail: String,
}

fn transactions(report: &SolveDiagnostics) -> Vec<Transaction> {
    let mut rows = Vec::with_capacity(report.supplies.len() + report.disposals.len());
    for (kind, items) in [
        ("实际外供", &report.supplies),
        ("实际处置", &report.disposals),
    ] {
        for item in items {
            let flow = &item.resource.flow;
            let name = label(flow);
            let unit = unit(flow);
            rows.push(Transaction {
                caption: match &item.resource.location {
                    Some(place) => format!("{kind} · {place} · {name}"),
                    None => format!("{kind} · {name}"),
                },
                amount: format!("{} {unit}", number(item.amount)),
                charge: format!("费用 {}", number(item.cost)),
                detail: format!(
                    "{} {unit}，总费用 {}。负费用表示收益。",
                    item.amount, item.cost
                ),
            });
        }
    }
    rows
}

impl Readings {
    pub fn show_transactions(&self, ui: &mut egui::Ui) {
        if !self.transactions.is_empty() {
            // Leave room for the separately scrollable net-flow table.
            let height = ui.spacing().interact_size.y;
            let row_height = 2. * height + ui.spacing().item_spacing.y;
            let limit = ui.available_height() * if self.flows.is_empty() { 0.85 } else { 0.5 };
            egui::ScrollArea::vertical()
                .id_salt("transactions")
                .max_height(limit)
                .show_rows(ui, row_height, self.transactions.len(), |ui, range| {
                    for row in &self.transactions[range] {
                        ui.add_sized(
                            [ui.available_width(), height],
                            egui::Label::new(&row.caption).truncate(),
                        )
                        .on_hover_text(&row.caption);
                        ui.horizontal(|ui| {
                            ui.monospace(&row.amount).on_hover_text(&row.detail);
                            ui.monospace(&row.charge).on_hover_text(&row.detail);
                        });
                    }
                });
            ui.separator();
        }
        if self.flows.is_empty() {
            ui.weak("无机制净流量");
        } else {
            ui.strong("机制净流量");
        }
    }
}

pub(super) fn number(x: f64) -> String {
    if x == 0. {
        return "0".into();
    }
    if !(0.001..1e6).contains(&x.abs()) {
        return format!("{x:.3e}");
    }
    format!("{x:.4}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}

pub(crate) struct ResultView {
    pub workspace: WorkspaceId,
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
    pub fn new(workspace: WorkspaceId, solution: Solution<'_>) -> Self {
        let (scope, revision, report, readings) = match solution {
            Solution::Factory(r) => (
                Scope::new(r.project, r.factory),
                r.revision,
                &r.report,
                match &r.status {
                    SolveStatus::Solved {
                        cost,
                        mechanics,
                        flows,
                    } => Ok(Readings {
                        cost: *cost,
                        transactions: transactions(&r.report),
                        loads: mechanics.iter().map(|m| (m.mechanic, m.amount)).collect(),
                        flows: flows
                            .iter()
                            .map(|b| (format!("{}  {}", label(&b.flow), unit(&b.flow)), b.amount))
                            .collect(),
                    }),
                    SolveStatus::NotSolved { description, .. } => Err(description.clone()),
                },
            ),
            Solution::Universe(r) => (
                Scope::new(r.project, r.universe),
                r.revision,
                &r.report,
                match &r.status {
                    UniverseSolveStatus::Solved {
                        cost,
                        mechanics,
                        flows,
                    } => Ok(Readings {
                        cost: *cost,
                        transactions: transactions(&r.report),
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
        if let Some(count) = report.conversion_witnesses {
            notices.push(format!(
                "保留 {count} 条用于温度转换或燃料分配的零负荷配置。"
            ));
        }
        Self {
            workspace,
            revision,
            context_generation: report.context_generation,
            scope,
            readings,
            notices,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::Location;
    use metatorio_runtime::{
        FactoryId, ProjectId, Runtime, SolveResult, UniverseId, UniverseSolveResult,
        analysis::{Resource, SupplyUsage},
    };

    fn render(result: Solution<'_>) -> Vec<String> {
        let version = Runtime::new().input_version();
        let readings = ResultView::new(version.workspace_id(), result)
            .readings
            .unwrap();
        assert!(
            readings.flows.is_empty(),
            "transactions became net production"
        );
        let ctx = egui::Context::default();
        crate::configure(&ctx);
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_max_width(270.);
                readings.show_transactions(ui);
            });
        });
        output
            .shapes
            .iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape {
                    Some(text.galley.text().to_owned())
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn purchases_without_mechanisms_are_visible() {
        let result = SolveResult {
            project: ProjectId(1),
            factory: FactoryId(2),
            revision: 1,
            status: SolveStatus::Solved {
                cost: 3.,
                mechanics: vec![],
                flows: vec![],
            },
            report: SolveDiagnostics {
                supplies: vec![SupplyUsage {
                    resource: Resource {
                        location: None,
                        flow: DualVar::Item(IdWithQuality::new("A", "normal")),
                    },
                    amount: 3.,
                    cost: 3.,
                }],
                ..Default::default()
            },
        };
        let text = render(Solution::Factory(&result));
        for expected in ["实际外供 · A", "3 /s", "费用 3", "无机制净流量"] {
            assert!(text.iter().any(|s| s == expected), "{text:?}");
        }
        assert!(text.iter().all(|s| !s.contains("处置")));
    }

    #[test]
    fn located_transactions_preserve_free_supply_and_tiny_sales() {
        let result = UniverseSolveResult {
            project: ProjectId(1),
            universe: UniverseId(2),
            revision: 1,
            status: UniverseSolveStatus::Solved {
                cost: -2.,
                mechanics: vec![],
                flows: vec![],
            },
            report: SolveDiagnostics {
                supplies: vec![SupplyUsage {
                    resource: Resource {
                        location: Some(Location::planet("fulgora")),
                        flow: DualVar::Electricity,
                    },
                    amount: 900.,
                    cost: 0.,
                }],
                disposals: vec![SupplyUsage {
                    resource: Resource {
                        location: Some(Location::planet("nauvis")),
                        flow: DualVar::Item(IdWithQuality::new("A", "rare")),
                    },
                    amount: 1e-20,
                    cost: -2.,
                }],
                ..Default::default()
            },
        };
        let text = render(Solution::Universe(&result));
        for expected in [
            "fulgora",
            "实际处置",
            "nauvis",
            "A · rare",
            "900 W",
            "费用 0",
            "1.000e-20 /s",
            "费用 -2",
        ] {
            assert!(text.iter().any(|s| s.contains(expected)), "{text:?}");
        }
    }
}
