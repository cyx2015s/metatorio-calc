//! Properties of one configuration, not the net balance of the whole plant.
use super::{ACCENT, WARN, number};
use crate::{
    project::{Scope, resource_name},
    solution::unit,
};
use egui::{Align, Layout, Ui};
use metatorio_core::dual_var::role as port;
use metatorio_factorio_host::{FactorioEditor, app};
use metatorio_factorio_project::MechanicId;
use metatorio_runtime::InputVersion;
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
    result: Result<app::MechanicPreview, String>,
}

impl Request {
    pub async fn read(self, host: &Arc<FactorioEditor>) -> Preview {
        let result = app::mechanic_preview(
            host,
            self.scope.project,
            self.scope.target,
            self.version,
            self.index,
            self.id,
        )
        .await;
        Preview { key: self, result }
    }
}

impl Preview {
    pub fn show(&self, ui: &mut Ui, store: Option<&metatorio_data::store::PrototypeStore>) {
        let preview = match &self.result {
            Ok(value) => value,
            Err(reason) => {
                ui.colored_label(WARN, reason);
                return;
            }
        };
        if let Some(error) = &preview.expansion.error {
            ui.colored_label(WARN, error);
            return;
        }
        let Some(column) = &preview.expansion.flows else {
            ui.weak("当前配置没有展开出生产列。");
            return;
        };
        if column.is_empty() {
            ui.weak("单位负荷下的净流量为零。");
        }
        if column
            .iter()
            .any(|(key, value)| key.flow.is::<port::ItemFuel>() && *value < 0.)
        {
            ui.weak("物品燃料按基础排放率预览。求解后的流量平衡包含实际燃料倍率。");
        }
        for (key, amount) in column {
            let name = resource_name(store, key);
            let flow = &key.flow;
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
                    ui.colored_label(color, format!("{sign}{} {}", number(*amount), unit(flow)))
                        .on_hover_text(format!("{name}  {amount} {}", unit(flow)));
                });
            });
        }
        for (key, input, output) in &preview.expansion.returns {
            ui.label(format!(
                "{}  输入 {} · 返还 {} {}",
                resource_name(store, key),
                number(-input),
                number(*output),
                unit(&key.flow)
            ));
        }
    }
}
