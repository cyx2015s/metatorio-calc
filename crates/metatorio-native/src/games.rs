//! Standalone game documents, independent of the project workspace and
//! activity catalogs. The document host owns the reader, history and edit authority.
use egui::{Button, ComboBox, ScrollArea, TextEdit, Ui};
use metatorio_games::{
    CapabilityDescriptor, GameDescriptor, Games, SavedDocument,
    host::{DocumentHost, GameDocumentEdit, GameDocumentTicket, GameQuery},
};
use std::{path::PathBuf, sync::Arc};
use tokio::runtime::Handle;

mod arguments;
use arguments::Arguments;
mod report;
mod tasks;
pub use tasks::Prompt;
use tasks::{Command, Picker, Reply, Task};

#[cfg(test)]
mod tests;

pub struct GamesPanel {
    host: Arc<DocumentHost>,
    workers: Handle,
    pick: Picker,
    task: Option<Task>,
    games: Vec<GameDescriptor>,
    game: usize,
    selection: Vec<Arguments>,
    directory: bool,
    file: String,
    ticket: Option<GameDocumentTicket>,
    operation: Option<usize>,
    provider: Option<usize>,
    input: Arguments,
    input_generation: u64,
    answer: Option<GameQuery>,
    raw_answer: bool,
    copy: Option<Arc<SavedDocument>>,
    message: String,
    error: Option<String>,
    confirm_close: bool,
}

impl GamesPanel {
    pub fn new(
        games: Games,
        workers: Handle,
        pick: impl Fn(Prompt) -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let mut descriptors = games.descriptors();
        descriptors.retain(|g| g.document.is_some());
        if descriptors.is_empty() {
            return Err("没有安装带原生文档入口的游戏".into());
        }
        let selection = descriptors
            .iter()
            .map(|g| Arguments::new(&g.document.as_ref().unwrap().selection_schema))
            .collect();
        Ok(Self {
            host: Arc::new(DocumentHost::new(games)),
            workers,
            pick: Arc::new(pick),
            task: None,
            games: descriptors,
            game: 0,
            selection,
            directory: false,
            file: String::new(),
            ticket: None,
            operation: None,
            provider: None,
            input: Arguments::default(),
            input_generation: 0,
            answer: None,
            raw_answer: false,
            copy: None,
            message: String::new(),
            error: None,
            confirm_close: false,
        })
    }

    pub fn pending(&self) -> bool {
        self.task.is_some()
    }

    pub fn unsaved(&self) -> bool {
        self.ticket.as_ref().is_some_and(|t| t.modified) || self.draft()
    }

    fn service(&self) -> Option<&CapabilityDescriptor> {
        self.operation
            .map(|index| &self.games[self.game].capabilities[index])
    }

    fn draft(&self) -> bool {
        self.service().is_some_and(|s| s.editor) && self.input.dirty()
    }

    fn reset_input(&mut self) {
        self.input_generation += 1;
        let document = self.games[self.game].document.as_ref().unwrap();
        self.input = match self.service() {
            // The editor's static schema describes its read request only.
            Some(service) if service.editor => Arguments::default(),
            Some(service) => service
                .input_schema
                .as_ref()
                .map(Arguments::new)
                .unwrap_or_default(),
            None => Arguments::new(&document.solve_schema),
        };
        self.answer = None;
        self.copy = None;
        self.error = None;
        self.message.clear();
    }

    fn receive(&mut self, reply: Reply) {
        match reply {
            Reply::Cancelled => self.message = "已取消选择".into(),
            Reply::Opened(file, ticket) => {
                self.file = file;
                self.ticket = Some(ticket);
                self.reset_input();
            }
            Reply::Query(answer, form) => {
                if let Some(form) = form {
                    self.input_generation += 1;
                    self.input = form;
                }
                self.answer = Some(answer);
                self.raw_answer = false;
                self.copy = None;
            }
            Reply::Edited(ticket) => {
                let unchanged = self
                    .ticket
                    .as_ref()
                    .is_some_and(|t| t.session == ticket.session);
                if unchanged {
                    self.input.reset();
                } else {
                    self.reset_input();
                }
                self.ticket = Some(ticket);
                self.message = if unchanged {
                    "文档没有变化"
                } else {
                    "已更新文档副本"
                }
                .into();
            }
            Reply::Prepared(saved) => {
                self.copy = Some(saved);
                self.answer = None;
            }
            Reply::Written(path) => {
                self.message = format!("已另存 {}。后续修改仍仅保留在内存中。", path.display());
            }
            Reply::Closed => {
                self.ticket = None;
                self.file.clear();
                self.operation = None;
                self.provider = None;
                self.reset_input();
            }
        }
    }

    fn query(&self, input: String) -> Command {
        let service = self.service();
        Command::Query {
            capability: service.map(|s| s.id.clone()),
            provider: self
                .provider
                .map(|p| service.unwrap().providers[p].id.clone()),
            // An editor's read operation discovers its current fields. Never
            // submit the change text through a read, or auto-apply defaults.
            fields: service.is_some_and(|s| s.editor),
            input,
        }
    }

    fn submit(&mut self) -> Option<Command> {
        let input = match self.input.text() {
            Ok(value) => value,
            Err(e) => {
                self.error = Some(e);
                return None;
            }
        };
        Some(match self.service() {
            Some(service) if service.editor => Command::Edit(GameDocumentEdit::Apply {
                capability: service.id.clone(),
                provider: self.provider.map(|p| service.providers[p].id.clone()),
                input,
            }),
            _ => self.query(input),
        })
    }

    pub fn show(&mut self, ui: &mut Ui) {
        ui.heading("游戏文档");
        ui.weak("在独立副本中操作。原文件不会自动保存或改写。");
        let pending = self.pending();
        self.progress(ui);
        let received = pending && !self.pending();
        ui.separator();
        let mut command = None;
        ui.add_enabled_ui(!self.pending() && !self.confirm_close, |ui| {
            if self.ticket.is_none() {
                self.open_view(ui, &mut command);
            } else {
                self.toolbar(ui, &mut command);
                ui.separator();
                if let Some(error) = &self.error {
                    ScrollArea::vertical()
                        .id_salt("errors")
                        .max_height(100.)
                        .show(ui, |ui| {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        });
                }
                if !self.message.is_empty() {
                    ui.label(&self.message);
                }
                ui.columns(2, |columns| {
                    ScrollArea::vertical()
                        .id_salt("actions")
                        .show(&mut columns[0], |ui| {
                            self.commands_view(ui, &mut command);
                        });
                    let output = &mut columns[1];
                    if let Some(answer) = &self.answer {
                        output.heading(if self.service().is_some_and(|s| s.editor) {
                            "当前字段"
                        } else {
                            "运行结果"
                        });
                        if let (Some(view), Some(ticket)) = (&answer.view, &self.ticket)
                            && !view.edits.is_empty()
                        {
                            ScrollArea::vertical()
                                .id_salt("proposals")
                                .max_height((output.available_height() * 0.4).max(48.))
                                .show(output, |ui| {
                                    for edit in &view.edits {
                                        if edit.game != self.games[self.game].id {
                                            continue;
                                        }
                                        let source =
                                            format!("{}/{}", edit.capability, edit.provider);
                                        let label = if view.edits.len() == 1 {
                                            edit.label.clone()
                                        } else {
                                            format!("{} · {source}", edit.label)
                                        };
                                        let id = (
                                            &ticket.session,
                                            &edit.capability,
                                            &edit.provider,
                                            &edit.label,
                                        );
                                        if ui
                                            .push_id(id, |ui| {
                                                ui.button(label).on_hover_text(source).clicked()
                                            })
                                            .inner
                                            && command.is_none()
                                        {
                                            command =
                                                Some(Command::Edit(GameDocumentEdit::Apply {
                                                    capability: edit.capability.clone(),
                                                    provider: Some(edit.provider.clone()),
                                                    input: edit.input.clone(),
                                                }));
                                        }
                                    }
                                });
                        }
                        report::show(output, answer, &mut self.raw_answer, received);
                    } else {
                        ScrollArea::vertical().id_salt("copy").show(output, |ui| {
                            self.copy_view(ui, &mut command);
                        });
                    }
                });
            }
        });
        // Text input and a toolbar click can arrive in the same frame.
        // Recheck after drawing the controls, before asking to discard.
        if matches!(command, Some(Command::Close)) && self.unsaved() {
            self.confirm_close = true;
            command = None;
        }
        if self.confirm_close {
            let modal = egui::Modal::new(ui.id().with("discard")).show(ui.ctx(), |ui| {
                ui.heading("关闭文档副本");
                ui.label("关闭后草稿、文档改动和历史将从内存中移除。请先另存需要的内容。");
                if ui.button("放弃修改并关闭").clicked() {
                    command = Some(Command::Close);
                }
                ui.button("继续编辑").clicked()
            });
            if modal.should_close() || modal.inner || command.is_some() {
                self.confirm_close = false;
            }
        }
        if let Some(command) = command {
            self.start(ui.ctx(), command);
        }
    }

    fn open_view(&mut self, ui: &mut Ui, command: &mut Option<Command>) {
        ScrollArea::vertical().show(ui, |ui| {
            let previous = self.game;
            ComboBox::from_label("游戏")
                .selected_text(&self.games[self.game].label)
                .show_ui(ui, |ui| {
                    for (i, game) in self.games.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.game,
                            i,
                            format!("{} · {}", game.label, game.id),
                        );
                    }
                });
            if previous != self.game {
                self.directory = false;
                self.reset_input();
            }
            let game = &self.games[self.game];
            ui.label(&game.description);
            let document = game.document.as_ref().unwrap();
            if let Some(data) = &document.data {
                if let Some(folder) = &document.data_directory {
                    ui.label("配套数据 · 仅在本机读取");
                    ui.radio_value(&mut self.directory, false, format!("文件 · {data}"));
                    ui.radio_value(&mut self.directory, true, format!("目录 · {folder}"));
                } else {
                    ui.label(format!("打开时还需选择 {data}。"));
                }
            }
            let selection = &mut self.selection[self.game];
            if selection.show(ui, ("selection", self.game), "读取范围", "还原读取范围") {
                self.error = None;
                self.message.clear();
            }
            let mut open = |example: Option<String>| match selection.text() {
                Ok(selection) => {
                    *command = Some(Command::Open {
                        game: game.id.clone(),
                        selection,
                        example,
                        directory: self.directory,
                    })
                }
                Err(e) => self.error = Some(e),
            };
            ui.horizontal_wrapped(|ui| {
                if ui.button("打开文档副本…").clicked() {
                    open(None);
                }
                if let Some(example) = &document.example
                    && ui.button("打开示例").clicked()
                {
                    open(Some(example.clone()));
                }
            });
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.label(&self.message);
            ui.collapsing("读取范围的参数说明", |ui| {
                schema(ui, &document.selection_schema)
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, command: &mut Option<Command>) {
        let ticket = self.ticket.as_ref().unwrap();
        let ready = !self.draft();
        ui.horizontal_wrapped(|ui| {
            let game = &self.games[self.game];
            ui.strong(&game.label);
            ui.label(&self.file);
            if let Some(data) = &ticket.data_name {
                ui.label(data);
            }
            if ticket.modified {
                ui.label("已修改");
            }
            if ui
                .add_enabled(ready && ticket.can_undo, Button::new("撤销"))
                .clicked()
            {
                *command = Some(Command::Edit(GameDocumentEdit::Undo {}));
            }
            if ui
                .add_enabled(ready && ticket.can_redo, Button::new("重做"))
                .clicked()
            {
                *command = Some(Command::Edit(GameDocumentEdit::Redo {}));
            }
            if game.document.as_ref().is_some_and(|doc| doc.writable) {
                if ui.add_enabled(ready, Button::new("准备副本")).clicked() {
                    *command = Some(Command::Prepare);
                }
            } else {
                ui.weak("只读");
            }
            if ui.button("关闭文档").clicked() {
                *command = Some(Command::Close);
            }
        });
        if !ticket.warnings.is_empty() {
            ScrollArea::vertical()
                .id_salt("document-warnings")
                .max_height(90.)
                .show(ui, |ui| {
                    for warning in &ticket.warnings {
                        ui.colored_label(ui.visuals().warn_fg_color, warning);
                    }
                });
        }
    }

    fn commands_view(&mut self, ui: &mut Ui, command: &mut Option<Command>) {
        let game = &self.games[self.game];
        let draft = self.draft();
        let previous = (self.operation, self.provider);
        ui.add_enabled_ui(!draft, |ui| {
            ComboBox::from_label("操作")
                .selected_text(
                    self.operation
                        .map_or("基础求解", |i| &game.capabilities[i].label),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.operation, None, "基础求解");
                    for (i, service) in game.capabilities.iter().enumerate() {
                        if service.input_schema.is_some() {
                            ui.selectable_value(
                                &mut self.operation,
                                Some(i),
                                format!("{} · {}", service.label, service.id),
                            );
                        }
                    }
                });
            if self.operation != previous.0 {
                self.provider = None;
            }
            if let Some(op) = self.operation {
                let service = &game.capabilities[op];
                if service.unavailable.is_none() {
                    let default = service
                        .default_provider
                        .as_deref()
                        .map_or_else(|| "请选择实现".into(), |name| format!("默认 · {name}"));
                    ComboBox::from_label("实现")
                        .selected_text(
                            self.provider
                                .map_or(&default, |p| &service.providers[p].label),
                        )
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.provider, None, &default);
                            for (i, p) in service.providers.iter().enumerate() {
                                // Query, editor and draft identity use the original
                                // installation index, even when choices have gaps.
                                if service
                                    .contributors
                                    .as_ref()
                                    .is_some_and(|active| !active.contains(&p.id))
                                {
                                    continue;
                                }
                                ui.selectable_value(
                                    &mut self.provider,
                                    Some(i),
                                    format!("{} · {}", p.label, p.id),
                                )
                                .on_hover_text(&p.description);
                            }
                        });
                }
                ui.label(&service.description);
            }
        });
        let switched = previous != (self.operation, self.provider);
        if switched {
            self.reset_input();
        }
        if let Some(service) = self.service() {
            if let Some(reason) = &service.unavailable {
                ui.weak(reason);
                return;
            }
            if self.provider.is_none() && service.default_provider.is_none() {
                ui.weak("请先选择一个实现。");
                return;
            }
        }
        let editor = self.service().is_some_and(|s| s.editor);
        if editor
            && (switched
                || ui
                    .add_enabled(!draft, Button::new("读取当前字段与可选值"))
                    .clicked())
        {
            *command = Some(self.query("{}".into()));
            return;
        }
        // egui's text undo stack belongs to one published session and
        // provider. Never transfer a draft through an edit or a history move.
        let identity = (
            &self.ticket.as_ref().unwrap().session,
            self.operation,
            self.provider,
            self.input_generation,
        );
        let title = if editor {
            "修改内容"
        } else {
            "请求参数"
        };
        let reset = if editor {
            "放弃草稿"
        } else {
            "还原全部输入"
        };
        if self.input.show(ui, identity, title, reset) {
            self.error = None;
            self.message.clear();
            self.copy = None;
            if !editor {
                self.answer = None;
            }
        }
        if editor {
            if ui.button("应用修改").clicked() {
                *command = self.submit();
            }
            if self.draft() {
                ui.weak("请应用或放弃草稿后再切换操作、撤销或另存。");
            }
        } else {
            if ui.button("运行").clicked() {
                *command = self.submit();
            }
            let game = &self.games[self.game];
            let params = self
                .service()
                .and_then(|s| s.input_schema.as_ref())
                .unwrap_or_else(|| &game.document.as_ref().unwrap().solve_schema);
            ui.collapsing("请求参数说明", |ui| schema(ui, params));
        }
    }

    fn copy_view(&self, ui: &mut Ui, command: &mut Option<Command>) {
        if let Some(copy) = &self.copy {
            ui.heading("核对副本");
            ui.label("重新打开时的读取范围");
            ui.code(&copy.selection);
            ui.horizontal_wrapped(|ui| {
                if ui.button("复制读取范围").clicked() {
                    ui.ctx().copy_text(copy.selection.clone());
                }
                if ui.button("另存新文件…").clicked() {
                    *command = Some(Command::Write(copy.clone()));
                }
            });
            report::preview(ui, &copy.document);
        } else {
            ui.weak("这里显示运行结果、可编辑字段或文档副本。");
        }
    }
}

fn input(ui: &mut Ui, id: impl std::hash::Hash, text: &mut String, rows: usize) -> egui::Response {
    ui.add(
        TextEdit::multiline(text)
            .id_salt(id)
            .code_editor()
            .desired_rows(rows)
            .desired_width(f32::INFINITY),
    )
}

fn schema(ui: &mut Ui, value: &serde_json::Value) {
    ui.monospace(serde_json::to_string_pretty(value).unwrap());
}
