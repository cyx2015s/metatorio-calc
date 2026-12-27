//! Properties of one configuration, not the net balance of the whole plant.
use super::{ACCENT, WARN, number};
use crate::{
    project::Scope,
    solution::{label, unit},
};
use egui::{Align, Layout, Ui};
use metatorio_runtime::{InputVersion, MechanicId};
use metatorio_shell::{Host, app};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Request {
    pub version: InputVersion,
    pub scope: Scope,
    pub index: usize,
    pub id: MechanicId,
}

pub(crate) struct Preview {
    pub key: Request,
    columns: Result<Vec<app::MechanicColumn>, String>,
}

impl Request {
    pub async fn read(self, host: &Arc<dyn Host>) -> Preview {
        let columns = app::mechanic_columns(
            host,
            self.scope.project,
            self.scope.target,
            self.version,
            self.index,
            self.id,
        )
        .await;
        Preview { key: self, columns }
    }
}

impl Preview {
    pub fn show(&self, ui: &mut Ui) {
        let columns = match &self.columns {
            Err(reason) => {
                ui.colored_label(WARN, reason);
                return;
            }
            Ok(columns) if columns.is_empty() => {
                ui.weak("此配置没有展开出有效生产列。");
                return;
            }
            Ok(columns) => columns,
        };
        if columns.len() > 1 {
            ui.weak("不同生产列可分别分配负荷。");
        }
        if columns.iter().flatten().any(|(_, flow, value)| {
            matches!(flow, metatorio_core::DualVar::ItemFuel { .. }) && *value < 0.
        }) {
            ui.weak("物品燃料按基础排放率预览。求解后的流量平衡包含实际燃料倍率。");
        }
        for (i, column) in columns.iter().enumerate() {
            if columns.len() > 1 {
                ui.strong(format!("生产列 {}", i + 1));
            }
            if column.is_empty() {
                ui.weak("无流量系数");
            }
            for (location, flow, amount) in column {
                let mut name = label(flow);
                if let Some(loc) = location {
                    name = format!("{loc} · {name}");
                }
                let color = if *amount > 0. {
                    ACCENT
                } else {
                    ui.visuals().text_color()
                };
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [(ui.available_width() - 104.).max(64.), 21.],
                        egui::Label::new(&name).truncate(),
                    )
                    .on_hover_text(&name);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let sign = if *amount > 0. { "+" } else { "" };
                        ui.colored_label(
                            color,
                            format!("{sign}{} {}", number(*amount), unit(flow)),
                        )
                        .on_hover_text(format!("{name}  {amount} {}", unit(flow)));
                    });
                });
            }
        }
    }
}
