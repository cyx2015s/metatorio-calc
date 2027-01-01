use super::{
    Document, Fidelity, Form, LpSolver, Method, Outcome, ProcessPanel, Report, Row, Transition,
    Update, graph,
};
use egui::{Button, Color32, ComboBox, Frame, Label, RichText, ScrollArea, TextEdit, Ui, vec2};
use graph::{OCHRE, TEAL, number};
use metatorio_factorio_host::activities::{NativeExport, editor::FieldKind};

#[derive(PartialEq)]
pub(super) enum Tab {
    Rows,
    Terms,
    Usage,
    Export,
}

pub(super) enum ImportAction {
    Example(String, String),
    Return,
    Open,
    ReadFields,
    ApplyRepair,
    ReturnToText,
}

fn card(ui: &mut Ui, width: f32, contents: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(Color32::WHITE)
        .stroke((1., Color32::from_rgb(212, 226, 231)))
        .corner_radius(9)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(width - 26.);
                contents(ui);
            });
        });
}

fn primary(ui: &mut Ui, title: &str, enabled: bool) -> bool {
    let text = RichText::new(title).strong().color(Color32::WHITE);
    ui.add_enabled(
        enabled,
        Button::new(text).fill(TEAL).min_size(vec2(90., 28.)),
    )
    .clicked()
}

impl ProcessPanel {
    pub(super) fn render(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = vec2(9., 7.);
        if let Some(job) = &self.job {
            let message = job.label;
            let writing = job.writing;
            ui.horizontal(|ui| {
                ui.spinner();
                ui.strong(message);
                if !writing && ui.button("取消").clicked() {
                    self.job = None;
                }
            });
        }
        if let Some(error) = &self.error {
            // Adapter diagnostics can include a long list of unsupported
            // mechanisms. Keep the original text and the editor reachable.
            let mut dismiss = false;
            ui.horizontal_top(|ui| {
                dismiss = ui.small_button("关闭").clicked();
                ScrollArea::vertical()
                    .id_salt("activity-error")
                    .max_height(96.)
                    .show(ui, |ui| {
                        let text = RichText::new(error).color(ui.visuals().error_fg_color);
                        ui.add(Label::new(text).wrap());
                    });
            });
            if dismiss {
                self.error = None;
            }
        }
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_enabled_ui(self.job.is_none(), |ui| {
                    if self.review.is_some() {
                        self.review_view(ui);
                        return;
                    }
                    self.project_bar(ui);
                    if self.import.is_some() || self.document.is_none() {
                        if self.job.is_none() {
                            self.import_view(ui);
                        }
                    } else {
                        self.workspace(ui);
                    }
                });
            });
        if self.job.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));
        }
    }

    // TextEdit's undo snapshots retain entire source documents. Clear both
    // widgets on a real source change, never on a failed validation.
    pub(super) fn clear_source_editor(&mut self, ctx: &egui::Context) {
        if let Some((scroll, input)) = self.source_editor.take() {
            ctx.memory_mut(|memory| {
                memory.surrender_focus(input);
                memory.data.remove::<egui::text_edit::TextEditState>(input);
                memory.data.remove::<egui::scroll_area::State>(scroll);
            });
        }
    }

    fn source_view(
        &mut self,
        ui: &mut Ui,
        id: &mut String,
        text: &mut String,
    ) -> Option<ImportAction> {
        let mut action = None;
        ui.heading("载入生产模型");
        ui.label("选择加载器，粘贴原生工程或活动目录。校验通过后将替换试算副本及其独立历史。");
        ui.horizontal_wrapped(|ui| {
            ComboBox::from_id_salt("loader")
                .width(170.)
                .selected_text(
                    self.providers
                        .iter()
                        .find(|d| d.id == *id)
                        .map_or("选择加载器", |d| &d.label),
                )
                .show_ui(ui, |ui| {
                    for p in &self.providers {
                        if ui
                            .selectable_value(id, p.id.clone(), &p.label)
                            .on_hover_text(&p.description)
                            .changed()
                        {
                            self.error = None;
                        }
                    }
                });
            for provider in &self.providers {
                if let Some(example) = &provider.example
                    && ui.button(&example.label).clicked()
                {
                    action = Some(ImportAction::Example(
                        provider.id.clone(),
                        example.document.clone(),
                    ));
                }
            }
        });
        let source = ScrollArea::vertical()
            .id_salt("activity-source")
            .max_height(if self.error.is_some() { 246. } else { 320. })
            .show(ui, |ui| {
                ui.add(
                    TextEdit::multiline(text)
                        .id_salt("source")
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(14)
                        .hint_text("粘贴模型文本"),
                )
            });
        self.source_editor = Some((source.id, source.inner.id));
        if source.inner.changed() {
            self.error = None;
        }
        ui.horizontal_wrapped(|ui| {
            // A native format may encode default settings as zero bytes.
            // The selected loader owns validation, including JSON syntax.
            if primary(ui, "校验并载入", !id.is_empty()) {
                action = Some(ImportAction::Open);
            }
            if self.providers.iter().any(|p| p.id == *id && p.editable)
                && ui.button("尝试修复参数…").clicked()
            {
                action = Some(ImportAction::ReadFields);
            }
            if self.document.is_some() && ui.button("返回原副本").clicked() {
                action = Some(ImportAction::Return);
            }
        });
        action
    }

    fn import_view(&mut self, ui: &mut Ui) {
        let (mut id, mut text) = self.import.take().unwrap_or_default();
        let mut action = match &mut self.repair {
            Some(form) => repair_view(ui, &id, &text, form, self.form_version),
            None => self.source_view(ui, &mut id, &mut text),
        };
        if let Some(request) = &action
            && match request {
                ImportAction::Open | ImportAction::ApplyRepair => self.edited_copy(),
                ImportAction::ReturnToText => self.repair.as_ref().is_some_and(Form::changed),
                ImportAction::ReadFields => false,
                ImportAction::Example(..) | ImportAction::Return => self.custom_source(&id, &text),
            }
        {
            self.confirm_import = action.take();
        }
        if let Some(request) = &self.confirm_import {
            let (warning, accept) = match request {
                ImportAction::Open | ImportAction::ApplyRepair => (
                    "当前副本有未保存的更改。校验成功后将替换此副本及其历史。",
                    "确认替换",
                ),
                ImportAction::ReturnToText => {
                    ("将放弃尚未应用的修复草稿。原文保持不变。", "确认放弃草稿")
                }
                _ => ("将放弃尚未载入的模型文本。", "确认放弃输入"),
            };
            let modal = egui::Modal::new(ui.id().with("discard-source")).show(ui.ctx(), |ui| {
                ui.label(warning);
                ui.horizontal(|ui| {
                    let cancel = ui.button("继续编辑").clicked();
                    let confirm = ui.button(accept).clicked();
                    (cancel, confirm)
                })
                .inner
            });
            let (cancel, confirm) = modal.inner;
            if cancel || modal.should_close() {
                self.confirm_import = None;
            } else if confirm {
                action = self.confirm_import.take();
            }
        }
        match action {
            Some(ImportAction::Return) => {
                self.clear_source_editor(ui.ctx());
                self.error = None;
                return;
            }
            Some(ImportAction::Example(loader, example)) => {
                self.clear_source_editor(ui.ctx());
                id = loader;
                text = example;
                self.error = None;
            }
            Some(ImportAction::Open) => {
                self.load(id.clone(), text.clone().into(), vec![], Transition::Open)
            }
            Some(ImportAction::ReadFields) => self.read_form(id.clone(), text.clone()),
            Some(ImportAction::ApplyRepair) => {
                if let Some(form) = &self.repair
                    && form.changed()
                {
                    self.load(
                        id.clone(),
                        text.clone().into(),
                        form.changes(),
                        Transition::Repair,
                    );
                }
            }
            Some(ImportAction::ReturnToText) => {
                self.repair = None;
                self.error = None;
            }
            None => {}
        }
        self.import = Some((id, text));
    }

    fn workspace(&mut self, ui: &mut Ui) {
        let Some(doc) = self.document.as_deref_mut() else {
            return;
        };
        let model = doc.preview.model();
        let dirty = doc.changed();
        let title = self
            .providers
            .iter()
            .find(|d| d.id == doc.loader)
            .map_or(doc.loader.as_str(), |d| d.label.as_str());
        let mut replay = None;
        ui.horizontal_wrapped(|ui| {
            ui.heading(title);
            ui.add(Label::new(&model.id).truncate())
                .on_hover_text(&model.id);
            if ui.add_enabled(!dirty, Button::new("载入模型")).clicked() {
                self.import = Some((doc.loader.clone(), String::new()));
                self.error = None;
            }
            if ui
                .add_enabled(!dirty && self.cursor > 0, Button::new("撤销"))
                .clicked()
            {
                replay = Some(self.cursor - 1);
            }
            if ui
                .add_enabled(
                    !dirty && self.cursor + 1 < self.history.len(),
                    Button::new("重做"),
                )
                .clicked()
            {
                replay = Some(self.cursor + 1);
            }
            if ui.add_enabled(!dirty, Button::new("复制工程")).clicked() {
                ui.ctx().copy_text((*doc.text).clone());
            }
            if ui
                .add_enabled(!dirty, Button::new("复制活动目录"))
                .on_hover_text("保留全部候选和假设。可用通用加载器独立复算，无法继续编辑原生参数。")
                .clicked()
                && let Some(catalog) = doc.preview.frozen_catalog()
            {
                match serde_json::to_string(&catalog) {
                    Ok(text) => ui.ctx().copy_text(text),
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
        if let Some(index) = replay {
            self.replay(index);
            return;
        }
        ui.weak("独立试算 · 保留最近 20 次修改，与生产工程历史分开。请另存或复制要保留的副本。");
        let width = ui.available_width();
        let horizontal = width >= 730.;
        let left = if horizontal {
            (width * 0.32).clamp(267., 356.)
        } else {
            width
        };
        let right = if horizontal {
            width - left - ui.spacing().item_spacing.x
        } else {
            width
        };
        let mut apply = false;
        let mut solve = false;
        let previous = (self.method, self.accepted);
        let mut body = |ui: &mut Ui| {
            card(ui, left, |ui| {
                if let Some(reason) = &doc.form_warning {
                    ui.colored_label(OCHRE, "参数只读，可继续试算");
                    ui.add(Label::new(reason).truncate()).on_hover_text(reason);
                    ui.separator();
                } else if !doc.form.fields.is_empty() {
                    ui.strong("原生参数");
                    ui.push_id(self.form_version, |ui| fields(ui, &mut doc.form));
                    let changed = doc.changed();
                    ui.horizontal(|ui| {
                        apply = ui.add_enabled(changed, Button::new("应用并预览")).clicked();
                        if ui.add_enabled(changed, Button::new("还原草稿")).clicked() {
                            doc.form.draft = doc
                                .form
                                .fields
                                .iter()
                                .map(|field| field.value.clone())
                                .collect();
                            self.form_version = self.form_version.wrapping_add(1);
                            self.error = None;
                        }
                    });
                    if changed {
                        ui.colored_label(OCHRE, "草稿未应用，图表仍对应上一次预览。");
                    }
                    ui.separator();
                }
                solve = calculation(ui, doc, &mut self.method, &mut self.accepted);
            });
            if previous != (self.method, self.accepted) {
                self.solution = None;
                self.tab = Tab::Rows;
            }
            card(ui, right, |ui| {
                graph::show(ui, doc, &mut self.activity, self.solution.as_deref());
            });
        };
        if horizontal {
            ui.horizontal_top(body);
        } else {
            body(ui);
        }
        if apply {
            self.apply();
            return;
        }
        if solve {
            self.solve();
            return;
        }
        let copy = results(
            ui,
            doc,
            self.activity,
            self.solution.as_deref(),
            &mut self.tab,
        );
        if copy && let Some(report) = self.solution.clone() {
            self.run("正在生成报告", move |_| {
                serde_json::to_string_pretty(report.as_ref())
                    .map(Update::Copy)
                    .map_err(|e| e.to_string())
            });
        }
    }
}

fn repair_view(
    ui: &mut Ui,
    id: &str,
    text: &str,
    form: &mut Form,
    version: u64,
) -> Option<ImportAction> {
    let mut action = None;
    ui.heading("修复参数");
    ui.weak(format!(
        "加载器 {id} · 仅编辑候选副本。通过校验后才能求解、冻结、导出或联合试算。"
    ));
    let width = ui.available_width().min(520.);
    card(ui, width, |ui| {
        ui.push_id(("repair", version), |ui| fields(ui, form));
        ui.horizontal_wrapped(|ui| {
            if primary(ui, "应用并载入", form.changed()) {
                action = Some(ImportAction::ApplyRepair);
            }
            if ui.button("返回原文").clicked() {
                action = Some(ImportAction::ReturnToText);
            }
            if ui.button("复制原文").clicked() {
                ui.ctx().copy_text(text.to_owned());
            }
        });
    });
    action
}

fn fields(ui: &mut Ui, form: &mut Form) {
    for (field, value) in form.fields.iter().zip(&mut form.draft) {
        ui.push_id(&field.id, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [ui.available_width() * 0.41, 23.],
                    Label::new(&field.label).truncate(),
                )
                .on_hover_text(format!("{}  ·  {}", field.label, field.id));
                match &field.kind {
                    FieldKind::Number { unit } => {
                        ui.add(
                            TextEdit::singleline(value)
                                .desired_width((ui.available_width() - 64.).max(45.)),
                        );
                        ui.add(Label::new(unit).truncate()).on_hover_text(unit);
                    }
                    FieldKind::Choice { options } => {
                        let active = options.iter().find(|c| c.value == *value);
                        ComboBox::from_id_salt("choice")
                            .truncate()
                            .width(ui.available_width())
                            .selected_text(active.map_or_else(
                                || format!("已不可用，请重选 · 旧值 {value:?}"),
                                |c| c.label.clone(),
                            ))
                            .show_ui(ui, |ui| {
                                for option in options {
                                    ui.selectable_value(value, option.value.clone(), &option.label);
                                }
                            });
                    }
                }
            })
        });
    }
}

fn calculation(ui: &mut Ui, doc: &Document, method: &mut Method, accepted: &mut bool) -> bool {
    let model = doc.preview.model();
    let Outcome::Preview {
        available_solvers, ..
    } = doc.preview.outcome()
    else {
        return false;
    };
    let (color, fidelity) = match model.fidelity {
        Fidelity::Exact => (TEAL, "在所列假设下精确"),
        Fidelity::Approximate => (OCHRE, "近似模型"),
        Fidelity::Unsupported => (OCHRE, "不支持求解"),
    };
    ui.horizontal(|ui| {
        ui.strong("求解");
        ui.colored_label(color, fidelity);
    });
    if !model.assumptions.is_empty() {
        ui.collapsing(
            format!("模型假设（{}）", model.assumptions.len()),
            |ui| {
                for note in &model.assumptions {
                    ui.label(note);
                }
            },
        );
    }
    if model.fidelity == Fidelity::Unsupported {
        return false;
    }
    let approximate = model.fidelity == Fidelity::Approximate;
    if approximate {
        ui.checkbox(accepted, "我接受上述近似假设");
    }
    if available_solvers.is_empty() {
        ui.colored_label(OCHRE, "当前构建没有求解后端");
        return false;
    }
    ui.horizontal(|ui| {
        ComboBox::from_id_salt("method")
            .width(ui.available_width() - 100.)
            .truncate()
            .selected_text(method.label())
            .show_ui(ui, |ui| {
                for &solver in available_solvers {
                    ui.selectable_value(method, Method::Full(solver), solver.label());
                    if solver == LpSolver::Highs {
                        ui.selectable_value(method, Method::Generated, Method::Generated.label());
                    }
                }
            });
        primary(
            ui,
            "开始求解",
            !doc.changed() && (!approximate || *accepted),
        )
    })
    .inner
}

fn results(
    ui: &mut Ui,
    doc: &Document,
    selected: usize,
    solution: Option<&Report>,
    tab: &mut Tab,
) -> bool {
    let Outcome::Preview {
        rows, activities, ..
    } = doc.preview.outcome()
    else {
        return false;
    };
    let terms = activities
        .get(selected)
        .map_or(&[][..], |a| a.terms.as_slice());
    let cost_unit = &solution.unwrap_or(&doc.preview).model().cost_unit;
    let mut copy = false;
    let (balance, usage) = match solution.map(Report::outcome) {
        Some(Outcome::Solved {
            cost,
            max_violation,
            solver,
            method,
            rows,
            activities,
            ..
        }) => {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("成本  {} {cost_unit}", number(*cost)))
                        .size(18.)
                        .strong()
                        .color(TEAL),
                );
                ui.weak(format!(
                    "{} · {}  /  最大违反量 {}",
                    solver.label(),
                    method,
                    number(*max_violation)
                ));
                copy = ui
                    .add_enabled(!doc.changed(), Button::new("复制求解报告"))
                    .clicked();
                if let Some(NativeExport::Ready { json, .. }) = solution.and_then(Report::export)
                    && ui
                        .add_enabled(!doc.changed(), Button::new("复制原生清单"))
                        .clicked()
                {
                    ui.ctx().copy_text(json.clone());
                }
            });
            (rows.as_slice(), activities.as_slice())
        }
        _ => (&[][..], &[][..]),
    };
    let export = solution.and_then(Report::export);
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(tab, Tab::Rows, "全部约束");
        ui.selectable_value(tab, Tab::Terms, format!("当前活动系数（{}）", terms.len()));
        if solution.is_some() {
            ui.selectable_value(tab, Tab::Usage, format!("实际用量（{}）", usage.len()));
        }
        if let Some(export) = export {
            let title = match export {
                NativeExport::Ready { title, .. } => title,
                _ => "原生导出",
            };
            ui.selectable_value(tab, Tab::Export, title);
        }
    });
    if *tab == Tab::Export {
        match export {
            Some(NativeExport::Ready { details, .. }) => {
                for line in details {
                    ui.label(line);
                }
            }
            Some(NativeExport::Unavailable { reason }) => {
                ui.colored_label(OCHRE, reason);
            }
            None => {}
        }
        return copy;
    }
    let count = match tab {
        Tab::Rows if solution.is_some() => balance.len(),
        Tab::Rows => rows.len(),
        Tab::Terms => terms.len(),
        _ => usage.len(),
    };
    ScrollArea::vertical()
        .id_salt(("details", count))
        .max_height(238.)
        .show_rows(ui, 20., count, |ui, range| {
            for i in range {
                let (id, first, second) = match tab {
                    Tab::Rows => {
                        // A provider may compile rows in a different order
                        // for the solve. Keep each total with its own key.
                        let (row, value) = if let Some(v) = balance.get(i) {
                            (
                                &v.constraint,
                                format!("合计  {} {}", number(v.total), v.constraint.unit),
                            )
                        } else {
                            (&rows[i], String::new())
                        };
                        let op = match row.bound {
                            Row::Equal(_) => "=",
                            Row::AtLeast(_) => "≥",
                            Row::AtMost(_) => "≤",
                        };
                        (
                            &row.id,
                            format!("{op}  {} {}", number(row.bound.rhs()), row.unit),
                            value,
                        )
                    }
                    Tab::Terms => {
                        let term = &terms[i];
                        (
                            &term.row,
                            format!(
                                "{} {}",
                                number(term.rate),
                                rows[doc.row_index[&term.row]].unit
                            ),
                            format!("每 1 {}", activities[selected].unit),
                        )
                    }
                    _ => {
                        let a = &usage[i];
                        (
                            &a.id,
                            format!("{} {}", number(a.amount), a.unit),
                            format!("成本  {} {cost_unit}", number(a.cost)),
                        )
                    }
                };
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.;
                    ui.add_sized([w, 20.], Label::new(id).truncate())
                        .on_hover_text(id);
                    for cell in [first, second] {
                        ui.add_sized([w, 20.], Label::new(&cell).truncate())
                            .on_hover_text(cell);
                    }
                });
            }
        });
    copy
}
