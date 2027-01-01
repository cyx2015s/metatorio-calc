//! A form is local to an open tab. The workspace owns its document, file,
//! history and cancellation, even when another game is in the foreground.
use crate::assets::Icons;
use egui::{Button, ComboBox, ScrollArea, TextEdit, Ui};
use metatorio_games::{CapabilityDescriptor, GameDescriptor, Games, SavedDocument, WriteMode};
use metatorio_workspace::{DocumentHost, GameDocumentEdit, GameDocumentTicket};
use std::{path::PathBuf, sync::Arc};
use tokio::runtime::Handle;

mod arguments;
use arguments::Arguments;
mod report;
mod tasks;
mod window;
mod worksheet;
pub use tasks::Prompt;
use tasks::{Command, Menu, OpenInput, Picker, Reply, Task};
pub use window::Window;

#[cfg(test)]
mod tests;

struct GamesPanel {
    host: Arc<DocumentHost>,
    workers: Handle,
    pick: Picker,
    task: Option<Task>,
    games: Arc<[GameDescriptor]>,
    icons: Option<Icons>,
    game: usize,
    selection: Vec<Option<Arguments>>,
    menu: Option<Menu>,
    scope_label: Option<String>,
    directory: bool,
    ticket: Option<GameDocumentTicket>,
    operation: Option<usize>,
    provider: Option<usize>,
    input: Arguments,
    input_generation: u64,
    sheet: worksheet::Sheet,
    answer: Option<report::Answer>,
    answer_generation: u64,
    copy: Option<SavedDocument>,
    message: String,
    error: Option<String>,
    confirm_close: bool,
}

impl GamesPanel {
    fn new(
        games: Games,
        workers: Handle,
        pick: impl Fn(Prompt) -> Option<PathBuf> + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::on_host(Arc::new(DocumentHost::new(games)), workers, Arc::new(pick))
    }
    fn on_host(host: Arc<DocumentHost>, workers: Handle, pick: Picker) -> Result<Self, String> {
        let mut descriptors = host.games()?.descriptors();
        descriptors.retain(|g| g.document.is_some() && !host.mounted(&g.id));
        if descriptors.is_empty() && host.tabs()?.editors.is_empty() {
            return Err("没有安装带原生文档入口的游戏".into());
        }
        let selection = descriptors
            .iter()
            .map(|g| {
                let doc = g.document.as_ref().unwrap();
                (!doc.has_selection_menu).then(|| Arguments::new(&doc.selection_schema))
            })
            .collect();
        let mut launcher = Self::empty(host, workers, pick, descriptors.into());
        launcher.selection = selection;
        Ok(launcher)
    }

    fn empty(
        host: Arc<DocumentHost>,
        workers: Handle,
        pick: Picker,
        games: Arc<[GameDescriptor]>,
    ) -> Self {
        Self {
            host,
            workers,
            pick,
            task: None,
            games,
            icons: None,
            game: 0,
            selection: vec![],
            menu: None,
            scope_label: None,
            directory: false,
            ticket: None,
            operation: None,
            provider: None,
            input: Arguments::default(),
            input_generation: 0,
            sheet: worksheet::Sheet::default(),
            answer: None,
            answer_generation: 0,
            copy: None,
            message: String::new(),
            error: None,
            confirm_close: false,
        }
    }

    fn pending(&self) -> bool {
        self.task.is_some()
    }

    fn unsaved(&self) -> bool {
        self.ticket.as_ref().is_some_and(|t| t.modified) || self.draft()
    }

    fn service(&self) -> Option<&CapabilityDescriptor> {
        self.operation
            .map(|index| &self.games[self.game].capabilities[index])
    }

    fn draft(&self) -> bool {
        self.sheet.editing() || self.service().is_some_and(|s| s.is_editor()) && self.input.dirty()
    }

    fn worksheet(&self) -> bool {
        self.service()
            .is_some_and(|s| s.write == Some(WriteMode::Worksheet))
    }

    fn source(&self) -> Result<(usize, usize), &str> {
        let service = self.service().expect("selected capability");
        let provider = provider_index(self.ticket.as_ref().unwrap(), service, self.provider)?;
        Ok((self.operation.unwrap(), provider))
    }

    fn sheet_solve(&self) -> Option<Command> {
        Some(self.query(self.sheet.solve(self.source().ok()?)?))
    }

    fn reset_input(&mut self) {
        self.input_generation += 1;
        self.sheet.invalidate();
        let document = self.games[self.game].document.as_ref().unwrap();
        self.input = match self.service() {
            // The editor's static schema describes its read request only.
            Some(service) if service.is_editor() => Arguments::default(),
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

    fn bind(&mut self, ticket: GameDocumentTicket) {
        if self
            .ticket
            .as_ref()
            .is_none_or(|old| old.session != ticket.session)
        {
            self.icons = Some(Icons::new(
                &self.host,
                &self.workers,
                &ticket.game,
                &ticket.session,
            ));
        }
        self.ticket = Some(ticket);
    }

    fn receive(&mut self, reply: Reply) -> Option<Command> {
        match reply {
            Reply::Cancelled => self.message = "已取消选择".into(),
            Reply::Menu(menu) => {
                if menu.choices.len() == 1 {
                    return Some(Command::Open {
                        game: self.games[self.game].id.clone(),
                        input: menu.choose(0),
                        directory: self.directory,
                    });
                }
                self.menu = Some(menu);
            }
            Reply::Opened(ticket, label) => {
                self.operation = self.games[self.game].capabilities.iter().position(|s| {
                    s.write == Some(WriteMode::Worksheet)
                        && provider_index(&ticket, s, None).is_ok()
                });
                self.bind(ticket);
                self.scope_label = label;
                self.provider = None;
                self.reset_input();
                if self.worksheet() {
                    return Some(self.query("{}".into()));
                }
            }
            Reply::Query(mut answer, form) => {
                if let Some(sheet) = answer.worksheet.take() {
                    self.sheet.load(sheet);
                    return self.sheet_solve();
                }
                if let Some(form) = form {
                    self.input_generation += 1;
                    self.input = form;
                }
                // The same ticket and button label can describe a different
                // proposal on each run. Never carry a pointer press across runs.
                self.answer_generation += 1;
                self.answer = Some(report::Answer::new(answer));
            }
            Reply::Edited(ticket) => {
                let unchanged = self
                    .ticket
                    .as_ref()
                    .is_some_and(|t| t.session == ticket.session);
                let refresh = self.worksheet()
                    || (!unchanged
                        && self.input.is_form()
                        && self.service().is_some_and(|s| s.is_editor()));
                if unchanged && self.service().is_some_and(|s| s.is_editor()) {
                    // The current schema still applies. A report's proposals,
                    // however, expire even if the edit made no change.
                    self.input.reset();
                } else {
                    self.reset_input();
                }
                self.message = if unchanged {
                    "文档没有变化"
                } else if ticket.modified {
                    "已应用修改，尚未保存"
                } else if ticket.file.as_ref().is_some_and(|file| !file.protected) {
                    "已自动保存"
                } else {
                    "已恢复到打开时的版本"
                }
                .into();
                self.bind(ticket);
                if refresh && self.source().is_ok() {
                    return Some(self.query("{}".into()));
                }
            }
            Reply::Preview(saved) => self.copy = Some(saved),
            Reply::Saved(ticket) => {
                // Saving neither consumes a reviewed action nor changes its
                // document. Keep the visible result and any worksheet state.
                if let Some(file) = &ticket.file
                    && file.error.is_none()
                {
                    self.message = format!("已保存到「{}」", file.name);
                }
                self.bind(ticket);
            }
            Reply::Closed => {
                self.ticket = None;
                self.icons = None;
                self.scope_label = None;
                self.operation = None;
                self.provider = None;
                self.sheet = worksheet::Sheet::default();
                self.reset_input();
            }
        }
        None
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
            fields: service.is_some_and(|s| s.is_editor()),
            input,
        }
    }

    fn apply_input(&self, input: String) -> Command {
        let service = self.service().expect("selected editor");
        Command::Edit(GameDocumentEdit::Apply {
            capability: service.id.clone(),
            provider: self.provider.map(|p| service.providers[p].id.clone()),
            input,
        })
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
            Some(service) if service.is_editor() => self.apply_input(input),
            _ => self.query(input),
        })
    }

    fn draw(&mut self, ui: &mut Ui) {
        ui.heading("游戏文档");
        self.progress(ui);
        ui.separator();
        let mut command = None;
        ui.add_enabled_ui(!self.pending() && !self.confirm_close, |ui| {
            if self.ticket.is_none() {
                self.open_view(ui, &mut command);
            } else {
                self.toolbar(ui, &mut command);
                ui.separator();
                let save_error = self
                    .ticket
                    .as_ref()
                    .and_then(|t| t.file.as_ref())
                    .and_then(|file| file.error.as_deref());
                if save_error.is_some() || self.error.is_some() {
                    ScrollArea::vertical()
                        .id_salt("errors")
                        .max_height(100.)
                        .show(ui, |ui| {
                            for error in save_error.into_iter().chain(self.error.as_deref()) {
                                ui.colored_label(ui.visuals().error_fg_color, error);
                            }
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
                    let editor = self.service().is_some_and(|s| s.is_editor());
                    let draft = self.draft();
                    if let Some(copy) = &self.copy {
                        let mut preview = ScrollArea::vertical().id_salt("copy");
                        if self.answer.is_some() {
                            preview = preview.max_height(output.available_height() * 0.4);
                        }
                        preview.show(output, |ui| {
                            ui.heading("文档副本");
                            ui.label("重新打开时的读取范围");
                            Self::selection_view(ui, &copy.selection);
                            report::preview(ui, &copy.document);
                        });
                    }
                    if let Some(answer) = &mut self.answer {
                        output.heading(if self.sheet.editing() {
                            "当前文档结果（不含草稿）"
                        } else if editor {
                            "当前字段"
                        } else {
                            "运行结果"
                        });
                        if let Some(problem) = &answer.query.problem {
                            ScrollArea::vertical()
                                .id_salt(("worksheet-problem", self.answer_generation))
                                .show(output, |ui| {
                                    ui.colored_label(ui.visuals().warn_fg_color, &problem.message);
                                    ui.add_enabled_ui(!draft && command.is_none(), |ui| {
                                        for hint in &problem.hints {
                                            if ui.button(&hint.label).clicked() {
                                                self.sheet.follow(hint);
                                            }
                                        }
                                    });
                                });
                        } else {
                            if !draft
                                && let Some(edit) =
                                    report::proposals(output, &answer.query, self.answer_generation)
                                && command.is_none()
                            {
                                command = Some(Command::Edit(edit));
                            }
                            report::show(output, answer, self.icons.as_mut().unwrap());
                        }
                    } else if self.copy.is_none() {
                        output.weak("这里显示运行结果、可编辑字段或文档副本。");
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
                ui.heading("关闭文档");
                ui.label("未应用的草稿和未保存的修改将丢失。已保存到文件的内容会保留。");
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
                self.menu = None;
                self.directory = false;
                self.reset_input();
            }
            let game = &self.games[self.game];
            ui.label(&game.description);
            let document = game.document.as_ref().unwrap();
            if document.writable {
                ui.weak("打开可写文件后，应用修改、撤销和重做都会自动保存。示例和受保护的原件需先另存。");
            }
            if let Some(data) = &document.data {
                if let Some(folder) = &document.data_directory {
                    ui.label("配套数据 · 仅在本机读取");
                    ui.radio_value(&mut self.directory, false, format!("文件 · {data}"));
                    ui.radio_value(&mut self.directory, true, format!("目录 · {folder}"));
                } else {
                    ui.label(format!("打开时还需选择 {data}。"));
                }
            }
            if let Some(menu) = &mut self.menu {
                if let metatorio_workspace::DocumentSource::File { file, .. } = &menu.document {
                    ui.label(file.file_name().unwrap_or_default().to_string_lossy());
                } else {
                    ui.label("示例文档");
                }
                let title = menu.selected.map_or("请选择读取范围", |i| menu.choices[i].label.as_str());
                ComboBox::from_label("读取范围")
                    .selected_text(title)
                    .show_ui(ui, |ui| {
                        for (i, choice) in menu.choices.iter().enumerate() {
                            ui.selectable_value(&mut menu.selected, Some(i), &choice.label);
                        }
                    });
                let selected = menu.selected;
                ui.horizontal(|ui| {
                    if ui.add_enabled(selected.is_some(), Button::new("继续打开"))
                        .clicked()
                        && let Some(index) = selected
                    {
                        *command = Some(Command::Open {
                            game: game.id.clone(),
                            input: self.menu.take().unwrap().choose(index),
                            directory: self.directory,
                        });
                    }
                    if ui.button("取消选择").clicked() {
                        self.menu = None;
                    }
                });
                return;
            }
            let selection = &mut self.selection[self.game];
            if let Some(form) = selection
                && form.show(ui, ("selection", self.game), "读取范围", "还原读取范围")
            {
                self.error = None;
                self.message.clear();
            }
            let mut open = |example: bool| match selection.as_ref().map(Arguments::text).transpose() {
                Ok(selection) => {
                    *command = Some(Command::Open {
                        game: game.id.clone(),
                        input: OpenInput::Pick { example, selection },
                        directory: self.directory,
                    })
                }
                Err(e) => self.error = Some(e),
            };
            ui.horizontal_wrapped(|ui| {
                if ui.button("打开文档…").clicked() {
                    open(false);
                }
                let starter = if game
                    .capabilities
                    .iter()
                    .any(|s| s.write == Some(WriteMode::Worksheet) && s.unavailable.is_none())
                {
                    "新建项目"
                } else {
                    "打开示例"
                };
                if document.has_example && ui.button(starter).clicked() {
                    open(true);
                }
            });
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.label(&self.message);
            if !document.has_selection_menu {
                ui.collapsing("读取范围的参数说明", |ui| {
                    schema(ui, &document.selection_schema)
                });
            }
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, command: &mut Option<Command>) {
        let ticket = self.ticket.as_ref().unwrap();
        let ready = !self.draft();
        ui.horizontal_wrapped(|ui| {
            let game = &self.games[self.game];
            ui.strong(&game.label);
            ui.label(ticket.file.as_ref().map_or("示例文档", |file| &file.name));
            if let Some(scope) = &self.scope_label {
                ui.label(scope);
            }
            if let Some(data) = &ticket.data_name {
                ui.label(data);
            }
            if ticket.modified {
                ui.colored_label(ui.visuals().warn_fg_color, "未保存");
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
                if let Some(file) = &ticket.file {
                    if file.protected {
                        ui.weak("原件受保护，请另存为新文件");
                    } else {
                        let label = if file.error.is_some() {
                            "重试保存"
                        } else {
                            ui.weak("自动保存已开启");
                            "保存"
                        };
                        if ui.add_enabled(ready, Button::new(label)).clicked() {
                            *command = Some(Command::Save);
                        }
                    }
                    if let Some(selection) = &file.selection {
                        ui.menu_button("文件读取范围", |ui| {
                            Self::selection_view(ui, selection)
                        });
                    }
                }
                if ui.add_enabled(ready, Button::new("另存为…")).clicked() {
                    *command = Some(Command::SaveAs);
                }
                if ui.add_enabled(ready, Button::new("预览副本")).clicked() {
                    *command = Some(Command::Preview);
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
        let ticket = self.ticket.as_ref().unwrap();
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
                            let blocked = service
                                .default_provider
                                .as_deref()
                                .and_then(|p| restriction(ticket, service, p));
                            ui.add_enabled_ui(blocked.is_none(), |ui| {
                                ui.selectable_value(&mut self.provider, None, &default);
                            })
                            .response
                            .on_disabled_hover_text(blocked.unwrap_or_default());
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
                                let blocked = restriction(ticket, service, &p.id);
                                ui.add_enabled_ui(blocked.is_none(), |ui| {
                                    ui.selectable_value(
                                        &mut self.provider,
                                        Some(i),
                                        format!("{} · {}", p.label, p.id),
                                    )
                                    .on_hover_text(&p.description);
                                })
                                .response
                                .on_disabled_hover_text(blocked.unwrap_or_default());
                            }
                        });
                }
                ui.label(&service.description);
            }
        });
        let switched = previous != (self.operation, self.provider);
        if switched {
            self.sheet.switch();
            self.reset_input();
        }
        if self.operation.is_some() {
            let source = match self.source() {
                Ok(source) => source,
                Err(reason) => {
                    ui.weak(reason);
                    return;
                }
            };
            if self.worksheet() {
                use worksheet::Action;
                let action = if switched {
                    Some(Action::Read)
                } else {
                    ui.push_id(self.input_generation, |ui| {
                        self.sheet.show(ui, source, self.icons.as_mut().unwrap())
                    })
                    .inner
                };
                if let Some(action) = action {
                    *command = match action {
                        Action::Read => Some(self.query("{}".into())),
                        Action::Solve => {
                            self.answer = None;
                            self.error = None;
                            self.message.clear();
                            self.sheet_solve()
                        }
                        Action::Edit(edits) => Some(self.apply_input(
                            serde_json::to_string(&edits).expect("text worksheet edits"),
                        )),
                    };
                }
                return;
            }
        }
        let editor = self.service().is_some_and(|s| s.is_editor());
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

    fn selection_view(ui: &mut Ui, selection: &str) {
        ui.code(selection);
        if ui.button("复制读取范围").clicked() {
            ui.ctx().copy_text(selection.to_owned());
        }
    }
}

// The initial worksheet and each later command must use the same
// per-document restrictions and the same installed default.
fn provider_index<'a>(
    ticket: &'a GameDocumentTicket,
    service: &'a CapabilityDescriptor,
    provider: Option<usize>,
) -> Result<usize, &'a str> {
    if let Some(reason) = &service.unavailable {
        return Err(reason);
    }
    let index = provider
        .or_else(|| {
            let default = service.default_provider.as_ref()?;
            service.providers.iter().position(|p| &p.id == default)
        })
        .ok_or("请先选择一个实现。")?;
    if let Some(reason) = restriction(ticket, service, &service.providers[index].id) {
        return Err(reason);
    }
    Ok(index)
}

fn restriction<'a>(
    ticket: &'a GameDocumentTicket,
    service: &CapabilityDescriptor,
    provider: &str,
) -> Option<&'a str> {
    ticket
        .unavailable
        .iter()
        .find(|u| u.capability == service.id && u.provider == provider)
        .map(|u| u.reason.as_str())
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
