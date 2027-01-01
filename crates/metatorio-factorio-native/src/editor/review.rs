//! A failed solve is not a selection. Show only the conflicts identified by
//! the domain inspection, and commit only explicitly chosen stable IDs.
use super::{ACCENT, Intent, Scope, View, WARN};
use egui::{Button, Context, Label, RichText, ScrollArea, Ui};
use metatorio_factorio_model::MechanicId;
use metatorio_factorio_project::AppMessage;
use metatorio_runtime::{EditGuard, MachineReview};
use std::collections::BTreeSet;

pub(super) struct Panel {
    scope: Scope,
    title: String,
    displayed: EditGuard,
    result: Option<Result<MachineReview, String>>,
    selected: BTreeSet<MechanicId>,
    page: usize,
}

impl Panel {
    pub(super) fn open(state: &View, scope: Scope) -> Option<Self> {
        Some(Self {
            scope,
            title: super::scope_title(state, scope)?,
            displayed: state.guard(scope.project)?.clone(),
            result: None,
            selected: BTreeSet::new(),
            page: 0,
        })
    }

    pub(super) fn receive(&mut self, result: Result<MachineReview, String>) {
        self.result = Some(result.and_then(|review| {
            if review.guard == self.displayed && review.target == self.scope.target {
                Ok(review)
            } else {
                Err("检查期间工程或游戏数据已更换，请重新检查。".to_owned())
            }
        }));
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        state: &View,
        submitting: bool,
    ) -> (Option<Intent>, bool) {
        let current =
            self.scope.rows(state).is_some() && state.context_store(self.scope.project).is_some();
        let stale = !current || state.guard(self.scope.project) != Some(&self.displayed);
        let mut action = None;
        let mut close = false;
        let id = egui::Id::new("machine-review");
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).fade_in(false))
            .frame(egui::Frame::window(&ctx.style()).fill(egui::Color32::WHITE))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 84.).clamp(500., 740.));
                ui.horizontal(|ui| {
                    ui.heading("设备检查");
                    ui.add_sized(
                        [ui.available_width() - 94., 25.],
                        Label::new(&self.title).truncate(),
                    )
                    .on_hover_text(&self.title);
                    close = ui
                        .add_enabled(!submitting, Button::new("关闭检查"))
                        .clicked();
                });
                ui.separator();
                if submitting {
                    ui.spinner();
                    ui.weak("正在停用所选机制…");
                    return;
                }
                if stale {
                    ui.colored_label(WARN, "工程或游戏数据已更改，不能用旧结果停用机制。");
                } else {
                    match &self.result {
                        None => {
                            ui.spinner();
                            ui.weak("正在检查已启用的机制…");
                            return;
                        }
                        Some(Err(e)) => {
                            ui.colored_label(WARN, e);
                        }
                        Some(Ok(review)) if review.issues.is_empty() => {
                            ui.label("已启用的机制中未发现明确的设备冲突。");
                            ui.weak("检查只覆盖已知设备限制，不保证工厂可行。");
                            return;
                        }
                        Some(Ok(review)) => {
                            action = choices(ui, review, &mut self.selected, &mut self.page);
                            return;
                        }
                    }
                }
                if current
                    && ui.button("重新检查").clicked()
                    && let Some(next) = Self::open(state, self.scope)
                {
                    *self = next;
                    action = Some(Intent::Review(self.scope));
                }
            });
        let close = !submitting && action.is_none() && (close || modal.should_close());
        (action, close)
    }
}

fn choices(
    ui: &mut Ui,
    review: &MachineReview,
    selected: &mut BTreeSet<MechanicId>,
    page: &mut usize,
) -> Option<Intent> {
    // Diagnostic text can wrap to several lines in heavily modded games.
    // Bound the number laid out each frame without truncating the reason.
    const PAGE: usize = 12;
    let total = review.issues.len();
    let pages = total.div_ceil(PAGE);
    ui.horizontal(|ui| {
        ui.colored_label(ACCENT, format!("已启用机制中有 {total} 项冲突"));
        if ui
            .button("全选冲突项")
            .on_hover_text("选中所有页中的冲突项")
            .clicked()
        {
            selected.extend(review.issues.iter().map(|i| i.mechanic));
        }
        if ui.button("清空选择").clicked() {
            selected.clear();
        }
        if pages > 1 {
            if ui.add_enabled(*page > 0, Button::new("上一页")).clicked() {
                *page -= 1;
            }
            ui.label(format!("第 {} / {pages} 页", *page + 1));
            if ui
                .add_enabled(*page + 1 < pages, Button::new("下一页"))
                .clicked()
            {
                *page += 1;
            }
        }
    });
    let height = (ui.ctx().screen_rect().height() - 294.).clamp(130., 430.);
    ScrollArea::vertical()
        .id_salt(("issues", *page))
        .max_height(height)
        .show(ui, |ui| {
            for issue in review.issues.iter().skip(*page * PAGE).take(PAGE) {
                ui.push_id(issue.mechanic, |ui| {
                    ui.separator();
                    ui.horizontal(|ui| {
                        let mut checked = selected.contains(&issue.mechanic);
                        if ui
                            .checkbox(&mut checked, format!("机制 #{}", issue.mechanic.0))
                            .changed()
                        {
                            if checked {
                                selected.insert(issue.mechanic);
                            } else {
                                selected.remove(&issue.mechanic);
                            }
                        }
                        if let Some(location) = &issue.location {
                            let name = location.to_string();
                            ui.add_sized(
                                [ui.available_width(), 25.],
                                Label::new(RichText::new(&name).color(ACCENT)).truncate(),
                            )
                            .on_hover_text(name);
                        }
                    });
                    ui.label(&issue.diagnostic.message)
                        .on_hover_text(&issue.diagnostic.code);
                });
            }
        });
    ui.separator();
    ui.label("停用会保留配置，可一次撤销。已绑定文件的项目可能自动保存。");
    ui.colored_label(WARN, "停用后工厂仍可能不可行，请核对目标与供需。");
    ui.horizontal(|ui| {
        ui.strong(format!("已选 {} / {total} 项", selected.len()));
        let button =
            Button::new(RichText::new("确认停用所选机制").color(egui::Color32::WHITE)).fill(WARN);
        ui.add_enabled(!selected.is_empty(), button)
            .clicked()
            .then(|| Intent::Adjust {
                base: review.guard.clone(),
                message: AppMessage::DisableIncompatible {
                    project: review.guard.project,
                    target: review.target,
                    mechanics: selected.iter().copied().collect(),
                },
            })
    })
    .inner
}
