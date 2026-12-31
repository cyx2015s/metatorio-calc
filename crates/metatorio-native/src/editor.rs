//! Immediate-mode document view. The editor only keeps selection, drafts
//! and a presentation of the last solve. It cannot write to the runtime.
use crate::{
    project::{RowText, Scope, View},
    solution::{ResultView, number},
};
use egui::{Align, Button, Color32, Context, Key, Layout, RichText, ScrollArea, TextEdit};
use metatorio_runtime::{analysis::AnalysisScope, solve::WorkspaceId, *};
use std::ops::Range;

mod catalog;
mod create;
mod fields;
mod list;
pub(crate) mod preview;
mod review;
mod settings;
use fields::Draft;
use preview::{Preview, Request};

pub(crate) use crate::ACCENT;
const WARN: Color32 = Color32::from_rgb(162, 61, 32);

pub enum Intent {
    Send(AppMessage),
    Apply {
        message: AppMessage,
        base: EditGuard,
    },
    Adjust {
        message: AppMessage,
        base: EditGuard,
    },
    Review(Scope),
    OpenCopy,
    SaveAs(ProjectId),
    ShowProcesses,
}

enum Panel {
    Create(Box<create::Panel>),
    Settings(Box<settings::Panel>),
    Review(Box<review::Panel>),
}

fn scope_title(state: &View, scope: Scope) -> Option<String> {
    let kind = match scope.target {
        AnalysisScope::Factory(id) => format!("工厂 #{}", id.0),
        AnalysisScope::Universe(id) => format!("宇宙工厂 #{}", id.0),
    };
    Some(format!(
        "{}   /   {}  ·  {kind}",
        state.document.project_name(scope.project)?,
        scope.rows(state)?.name()
    ))
}

#[derive(Default)]
pub struct Editor {
    scope: Option<Scope>,
    draft: Option<Draft>,
    panel: Option<Panel>,
    pub(crate) submitting: bool,
    errors: Vec<String>,
    pub(crate) running: usize,
    search: String,
    matches: Vec<usize>,
    matched_revision: Option<(
        WorkspaceId,
        u64,
        u64,
        Option<metatorio_shell::app::CatalogStamp>,
    )>,
    results: Vec<ResultView>,
    pub(crate) preview: Option<Preview>,
    show_flows: bool,
    pub(crate) visible: Range<usize>,
    pub(crate) displayed: usize,
    scroll_to: Option<usize>,
    // A scoped ID survives moves and undo. Read its current position from
    // the same snapshot that supplies the editor or preview.
    selection: Option<MechanicId>,
}

impl Editor {
    pub fn select(&mut self, scope: Scope) {
        if self.panel.is_some() && (self.has_draft() || self.submitting) {
            return;
        }
        self.panel = None;
        self.scope = Some(scope);
        self.draft = None;
        self.matched_revision = None;
        self.selection = None;
        self.search.clear();
        self.scroll_to = Some(0);
        self.show_flows = false;
    }

    pub fn current(&self) -> Option<Scope> {
        self.scope
    }

    pub fn has_draft(&self) -> bool {
        self.draft.as_ref().is_some_and(Draft::dirty)
            || matches!(&self.panel, Some(Panel::Settings(p)) if p.dirty())
    }

    pub(crate) fn preview_request(&self, state: &View) -> Option<Request> {
        let d = self.draft.as_ref()?;
        let index = d.scope.rows(state)?.index(self.selection?)?;
        if self.show_flows || !d.current(state, index) {
            return None;
        }
        state.context_store(d.scope.project)?;
        Some(Request {
            version: state.version,
            scope: d.scope,
            index,
            id: d.id,
        })
    }

    pub(crate) fn report(&mut self, error: Diagnostic) {
        let text = format!("[{}] {}", error.code, error.message);
        if !self.errors.contains(&text) {
            self.errors.push(text);
        }
    }

    pub(crate) fn present(&mut self, result: ResultView, state: &View) {
        if state.current_result(&result) {
            self.results
                .retain(|r| r.scope != result.scope && state.current_result(r));
            self.results.push(result);
        }
    }

    pub(crate) fn retain_results(&mut self, state: &View) {
        self.results.retain(|r| state.current_result(r));
    }

    pub fn cost(&self) -> Option<f64> {
        self.results
            .iter()
            .find(|r| Some(r.scope) == self.scope)?
            .readings
            .as_ref()
            .ok()
            .map(|r| r.cost)
    }

    pub(crate) fn follow(&mut self, focus: HistoryFocus, state: &View) {
        let HistoryFocus { project, target } = focus;
        let scope = match target {
            Some(id) => Some(Scope::new(project, id)),
            None if self
                .scope
                .is_some_and(|s| s.project == project && s.rows(state).is_some()) =>
            {
                return;
            }
            None => state.first_in(project),
        };
        if let Some(s) = scope
            && Some(s) != self.scope
            && s.rows(state).is_some()
            && !self.has_draft()
        {
            self.select(s);
        }
    }

    pub(crate) fn accepted(&mut self) {
        self.draft = None;
    }

    pub(crate) fn adjusted(
        &mut self,
        state: &View,
        result: Result<(u64, bool), &Diagnostic>,
        created: Option<MechanicId>,
    ) {
        match &mut self.panel {
            Some(Panel::Create(panel)) => {
                let (revision, changed) = match result {
                    Ok(done) => done,
                    Err(e) => {
                        panel.error = Some(format!("[{}] {}", e.code, e.message));
                        return;
                    }
                };
                // Insertions get their ID from the receipt. Replacements
                // retain the original ID, even across a subsequent reorder.
                // Never focus a newer version of the row or catalog.
                if changed
                    && self.scope == Some(panel.scope)
                    && let Some(id) = panel.replacing.or(created)
                    && let Some(index) = panel.scope.rows(state).and_then(|r| r.index(id))
                    && state.current_row(
                        &EditGuard {
                            revision,
                            ..panel.base.clone()
                        },
                        panel.scope,
                        id,
                        index,
                    )
                {
                    self.draft = None;
                    self.search(String::new());
                    self.selection = Some(id);
                    self.scroll_to = Some(index);
                    self.show_flows = false;
                }
                self.panel = None;
            }
            Some(Panel::Settings(panel)) => panel.finish(state, result),
            Some(Panel::Review(panel)) => match result {
                Ok(_) => self.panel = None,
                Err(e) => panel.receive(Err(format!("[{}] {}", e.code, e.message))),
            },
            None => {}
        }
    }

    pub(crate) fn reviewed(&mut self, review: Result<MachineReview, String>) {
        if let Some(Panel::Review(panel)) = &mut self.panel {
            panel.receive(review);
        }
    }

    pub(crate) fn search_project(&self) -> Option<ProjectId> {
        if !self.search.trim().is_empty()
            || matches!(&self.panel, Some(Panel::Create(p)) if p.browsing_processes())
            || self.draft.as_ref().is_some_and(Draft::browsing_processes)
        {
            return Some(self.scope?.project);
        }
        None
    }

    pub fn search(&mut self, text: String) {
        self.search = text;
        self.matched_revision = None;
        self.scroll_to = Some(0);
    }

    pub fn scroll_to(&mut self, index: usize) {
        self.scroll_to = Some(index)
    }

    pub fn visible_range(&self) -> Range<usize> {
        self.visible.clone()
    }
    pub fn match_count(&self) -> usize {
        self.displayed
    }

    /// One frame, with no IPC, disk access, solver calls or mutable state lock.
    pub fn show(&mut self, ctx: &Context, state: &View) -> Option<Intent> {
        let intent = self.document(ctx, state);
        let (action, close) = match &mut self.panel {
            Some(Panel::Create(panel)) => panel.show(ctx, state, self.submitting),
            Some(Panel::Settings(panel)) => panel.show(ctx, state, self.submitting),
            Some(Panel::Review(panel)) => panel.show(ctx, state, self.submitting),
            None => return intent,
        };
        if close {
            self.panel = None;
        }
        action.or(intent)
    }

    fn document(&mut self, ctx: &Context, state: &View) -> Option<Intent> {
        self.retain_results(state);
        let mut intent = None;
        let blocked = self.has_draft() || self.submitting || self.panel.is_some();
        if self.scope.and_then(|s| s.rows(state)).is_none() && !blocked {
            self.scope = None;
            if let Some(s) = state.first_scope() {
                self.select(s)
            }
        }
        egui::SidePanel::left("projects")
            .resizable(false)
            .exact_width(191.)
            .show(ctx, |ui| {
                ui.add_space(10.);
                ui.horizontal(|ui| {
                    ui.colored_label(ACCENT, RichText::new("Metatorio").size(23.).strong());
                    ui.weak("原生预览");
                });
                ui.add_space(17.);
                ui.add_enabled_ui(!blocked, |ui| {
                    if ui
                        .add_sized([ui.available_width(), 31.], Button::new("导入工程副本…"))
                        .clicked()
                    {
                        intent = Some(Intent::OpenCopy)
                    }
                    if ui
                        .add_sized([ui.available_width(), 31.], Button::new("扩展试算台"))
                        .clicked()
                    {
                        intent = Some(Intent::ShowProcesses)
                    }
                });
                ui.add_space(12.);
                ui.separator();
                ScrollArea::vertical()
                    .id_salt("tree")
                    .max_height((ui.available_height() - 82.).max(120.))
                    .show(ui, |ui| {
                        for (project, name) in state.document.projects() {
                            ui.add_space(9.);
                            ui.strong(format!("{name}  ·  #{}", project.0));
                            let mut scopes = state.document.scopes(project).peekable();
                            if scopes.peek().is_none() {
                                ui.weak("无工厂，本预览暂不支持编辑");
                            }
                            ui.add_enabled_ui(!blocked, |ui| {
                                for (target, name) in scopes {
                                    let scope = Scope { project, target };
                                    let label = match target {
                                        AnalysisScope::Factory(_) => egui::WidgetText::from(name),
                                        AnalysisScope::Universe(_) => {
                                            format!("星际 · {name}").into()
                                        }
                                    };
                                    if ui
                                        .selectable_label(self.scope == Some(scope), label)
                                        .clicked()
                                    {
                                        self.select(scope);
                                    }
                                }
                            });
                            if state.dirty_projects.contains(&project) {
                                ui.colored_label(WARN, "更改尚未保存");
                            }
                        }
                    });
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.weak("导入不绑定原文件。另存后自动保存到新路径。");
                    ui.weak(format!("文档版本  {}", state.version.revision));
                });
            });

        egui::TopBottomPanel::top("commands")
            .exact_height(46.)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let project = self.scope.map(|s| s.project);
                    let history = match project {
                        Some(id) => state
                            .history
                            .projects
                            .iter()
                            .find(|(p, _)| *p == id)
                            .map(|(_, a)| a),
                        None => Some(&state.history.workspace),
                    };
                    let keys = !blocked
                        && !ctx.wants_keyboard_input()
                        && ui.memory(|m| m.top_modal_layer().is_none());
                    for (action, label, help) in [
                        (
                            HistoryAction::Undo,
                            "撤销",
                            history.and_then(|h| h.undo.as_deref()),
                        ),
                        (
                            HistoryAction::Redo,
                            "重做",
                            history.and_then(|h| h.redo.as_deref()),
                        ),
                    ] {
                        let enabled = help.is_some();
                        let shortcut = keys
                            && ui.input(|i| {
                                i.modifiers.command
                                    && ((i.key_pressed(Key::Z)
                                        && (i.modifiers.shift
                                            == matches!(action, HistoryAction::Redo)))
                                        || (i.key_pressed(Key::Y)
                                            && matches!(action, HistoryAction::Redo)))
                            });
                        if (ui
                            .add_enabled(enabled && !blocked, Button::new(label))
                            .on_hover_text(help.unwrap_or_default())
                            .clicked()
                            || shortcut)
                            && enabled
                        {
                            intent = Some(Intent::Send(AppMessage::History { project, action }));
                        }
                    }
                    if let Some(scope) = self.scope {
                        if ui
                            .add_enabled(
                                !blocked,
                                Button::new(format!("另存项目 #{}…", scope.project.0)),
                            )
                            .on_hover_text(
                                state
                                    .document
                                    .project_name(scope.project)
                                    .unwrap_or_default(),
                            )
                            .clicked()
                        {
                            intent = Some(Intent::SaveAs(scope.project));
                        }
                        if ui
                            .add_enabled(!blocked, Button::new("工厂设置…"))
                            .on_hover_text("查看本厂的品质、科技和规划偏好，或修改项目默认值")
                            .clicked()
                        {
                            self.panel = settings::Panel::open(state, scope)
                                .map(|p| Panel::Settings(Box::new(p)));
                        }
                        ui.separator();
                        if state.context_store(scope.project).is_some() {
                            if ui
                                .add_enabled(!blocked, Button::new("检查设备…"))
                                .on_hover_text("检查本厂已启用机制是否存在明确的设备冲突")
                                .clicked()
                                && let Some(panel) = review::Panel::open(state, scope)
                            {
                                self.panel = Some(Panel::Review(Box::new(panel)));
                                intent = Some(Intent::Review(scope));
                            }
                            if ui
                                .add_enabled(
                                    !blocked,
                                    Button::new(RichText::new("重新求解").color(Color32::WHITE))
                                        .fill(ACCENT),
                                )
                                .clicked()
                            {
                                intent = Some(Intent::Send(scope.solve()));
                            }
                        } else {
                            ui.colored_label(WARN, "未载入匹配的游戏数据，无法求解");
                        }
                    }
                    if self.running != 0 {
                        ui.spinner();
                        ui.weak(format!("后台任务 {}", self.running));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(cost) = self.cost() {
                            ui.colored_label(
                                ACCENT,
                                RichText::new(format!("总成本  {}", number(cost)))
                                    .strong()
                                    .size(16.),
                            )
                            .on_hover_text(cost.to_string());
                        }
                    });
                });
            });

        if !self.errors.is_empty() {
            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("关闭").clicked() {
                        self.errors.clear();
                    }
                    ScrollArea::vertical()
                        .id_salt("notice")
                        .max_height(72.)
                        .show(ui, |ui| {
                            for text in &self.errors {
                                ui.colored_label(WARN, text);
                            }
                        });
                });
            });
        }

        let Some((scope, rows)) = self.scope.and_then(|s| Some((s, s.rows(state)?))) else {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("请选择一个工厂，或打开包含工厂的工程副本。");
                if blocked && ui.button("放弃过期草稿").clicked() {
                    self.draft = None;
                }
            });
            return intent;
        };
        let store = state.context_store(scope.project);
        let guard = state.guard(scope.project).expect("published scope");
        // Display labels can arrive independently of document edits.
        let labels = state.labels(scope.project);
        let revision = (
            state.version.workspace_id(),
            state.version.revision,
            guard.context_generation,
            labels.map(|l| l.stamp),
        );
        if self.selection.is_none() {
            self.selection = rows.row_id(0);
        }
        let selected = self.selection.and_then(|id| rows.index(id));
        if !blocked {
            if let Some(index) = selected {
                if self.draft.as_ref().is_none_or(|d| !d.current(state, index)) {
                    self.draft = Some(Draft::read(scope, rows.row(index), guard.clone(), store));
                }
            } else {
                self.draft = None;
            }
        }
        let preview = self.preview_request(state);
        let current = self.results.iter().find(|r| r.scope == scope);
        egui::SidePanel::right("details")
            .default_width(294.)
            .min_width(270.)
            .max_width(430.)
            .show(ctx, |ui| {
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.show_flows, false, "机制设置");
                    ui.selectable_value(&mut self.show_flows, true, "流量平衡");
                });
                ui.separator();
                if let Some(view) = current {
                    for text in &view.notices {
                        ui.colored_label(WARN, text);
                    }
                    if let Err(err) = &view.readings {
                        ScrollArea::vertical()
                            .id_salt("solution-diagnostics")
                            .max_height(125.)
                            .show(ui, |ui| {
                                ui.colored_label(WARN, err);
                            });
                    }
                }
                if self.show_flows {
                    let Some(readings) = current.and_then(|v| v.readings.as_ref().ok()) else {
                        ui.label("求解成功后显示实际外供、处置和机制净流量。");
                        return;
                    };
                    readings.show_transactions(ui);
                    ScrollArea::vertical().id_salt("flows").show_rows(
                        ui,
                        25.,
                        readings.flows.len(),
                        |ui, range| {
                            for i in range {
                                let (caption, n) = &readings.flows[i];
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [ui.available_width() - 90., 23.],
                                        egui::Label::new(caption).truncate(),
                                    )
                                    .on_hover_text(caption);
                                    ui.monospace(number(*n)).on_hover_text(n.to_string());
                                });
                            }
                        },
                    );
                    return;
                }
                let Some(draft) = &mut self.draft else {
                    if let Some(id) = self.selection {
                        if selected.is_none() {
                            ui.weak(format!("机制 #{} 已移除，请重新选择。", id.0));
                        }
                    } else {
                        ui.weak("此工厂还没有机制。");
                    }
                    return;
                };
                let stale = selected.is_none_or(|index| !draft.current(state, index));
                let key = egui::Id::new((
                    &draft.base.session,
                    draft.scope.project.0,
                    draft.scope.target,
                    draft.id.0,
                    draft.base.revision,
                    draft.base.context_generation,
                ));
                let discard = ScrollArea::vertical()
                    .id_salt("properties")
                    .show(ui, |ui| {
                        ui.add_space(7.);
                        ui.horizontal(|ui| {
                            ui.weak(format!("机制  #{}", draft.id.0));
                            if ui
                                .add_enabled(!blocked && !stale, Button::new("更换类型…").small())
                                .on_disabled_hover_text("请先处理当前草稿或等待操作完成。")
                                .clicked()
                                && let Some(panel) =
                                    create::Panel::open(state, scope, Some(draft.id))
                            {
                                self.panel = Some(Panel::Create(Box::new(panel)));
                            }
                        });
                        if stale && !self.submitting {
                            ui.colored_label(WARN, "工程已变更，旧草稿不能直接提交。");
                        }
                        ui.push_id(key, |ui| {
                            let editable = !stale && !self.submitting && self.panel.is_none();
                            let source = selected
                                .filter(|_| !stale)
                                .and_then(|i| Some((store?, rows, rows.row(i))));
                            let response =
                                ui.add_enabled_ui(editable, |ui| draft.show(ui, source, labels));
                            if editable && let Some(message) = response.inner {
                                intent = Some(Intent::Apply {
                                    message,
                                    base: draft.base.clone(),
                                });
                            }
                        });
                        let discard = draft.dirty()
                            && ui
                                .add_enabled(!self.submitting, Button::new("放弃草稿"))
                                .clicked();
                        if let Some(key) = preview {
                            ui.add_space(10.);
                            ui.separator();
                            ui.strong("单位负荷流量");
                            if draft.dirty() {
                                ui.weak("按已提交的配置计算。");
                            }
                            if let Some(values) = self.preview.as_ref().filter(|p| p.key == key) {
                                values.show(ui);
                            } else {
                                ui.weak("正在展开…");
                            }
                        }
                        discard
                    })
                    .inner;
                if discard {
                    self.draft = None;
                }
            });

        let editable = !self.has_draft() && !self.submitting && self.panel.is_none();
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(5.);
            let kind = if matches!(scope.target, AnalysisScope::Universe(_)) {
                "宇宙工厂"
            } else {
                "工厂"
            };
            ui.horizontal(|ui| {
                ui.heading(rows.name());
                ui.weak(format!("{kind} · {} 条机制", rows.len()));
            });
            list::summary(ui, rows);
            ui.add_space(5.);
            ui.horizontal(|ui| {
                if ui.add_enabled(editable, Button::new("添加机制…")).clicked()
                    && let Some(panel) = create::Panel::open(state, scope, None)
                {
                    self.panel = Some(Panel::Create(Box::new(panel)));
                }
                let input = ui.add_sized(
                    [(ui.available_width() - 54.).max(100.), 27.],
                    TextEdit::singleline(&mut self.search)
                        .hint_text("搜索配方、机器、物料、品质、地点或插件"),
                );
                if input.changed() {
                    self.matched_revision = None;
                    self.scroll_to = Some(0);
                }
                if ui.button("清除").clicked() {
                    self.search.clear();
                    self.matched_revision = None;
                    self.scroll_to = Some(0);
                }
            });
            let filtered = !self.search.trim().is_empty();
            if filtered && self.matched_revision != Some(revision) {
                let needle = self.search.trim().to_lowercase();
                self.matches = (0..rows.len())
                    .filter(|&i| rows.row(i).matches(store, labels, &needle))
                    .collect();
                self.matched_revision = Some(revision);
            }
            let count = if filtered {
                self.matches.len()
            } else {
                rows.len()
            };
            self.displayed = count;
            ui.add_space(6.);
            ui.horizontal(|ui| {
                ui.weak(format!("启用    机制 / 机器        {count} 条"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.weak("求解负荷");
                });
            });
            ui.separator();
            let height = 44.;
            let mut scroll = ScrollArea::vertical()
                .id_salt("rows")
                .auto_shrink([false, false]);
            if let Some(index) = self.scroll_to.take() {
                scroll = scroll
                    .vertical_scroll_offset(index as f32 * (height + ui.spacing().item_spacing.y));
            }
            let loads = current
                .and_then(|r| r.readings.as_ref().ok())
                .map(|v| &v.loads);
            let owner = (revision.0, scope.project, scope.target);
            scroll.show_rows(ui, height, count, |ui, range| {
                self.visible = range.clone();
                for n in range {
                    let index = if filtered { self.matches[n] } else { n };
                    let row = rows.row(index);
                    ui.push_id((owner, row.id), |ui| {
                        let selected = selected == Some(index);
                        let width = ui.available_width();
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, height),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                let mut enabled = row.enabled;
                                if ui
                                    .add_enabled(
                                        editable,
                                        egui::Checkbox::without_text(&mut enabled),
                                    )
                                    .on_hover_text("按当前配置启用或停用")
                                    .changed()
                                {
                                    intent = Some(Intent::Send(scope.toggle(row.id, enabled)));
                                }
                                let response = list::entry(
                                    ui,
                                    row,
                                    store,
                                    selected,
                                    egui::vec2((width - 124.).max(70.), height),
                                );
                                if response.clicked() && editable {
                                    self.selection = Some(row.id);
                                    self.draft = None;
                                    ui.ctx().request_repaint();
                                    self.show_flows = false;
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if !row.enabled {
                                        ui.weak("已停用");
                                    } else if let Some(loads) = loads {
                                        let amount =
                                            loads.get(&row.id).copied().unwrap_or_default();
                                        ui.monospace(number(amount))
                                            .on_hover_text(amount.to_string());
                                    } else {
                                        ui.weak("—");
                                    }
                                });
                            },
                        );
                    });
                }
            });
        });
        intent
    }
}
