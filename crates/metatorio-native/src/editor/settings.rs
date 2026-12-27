//! A dialog holds only the settings it displayed and the guard for that
//! snapshot. Neither the row editor nor the document is a writable draft.
use super::{ACCENT, Intent, Scope, View, WARN};
use egui::{Align, Button, Color32, Context, Label, Layout, RichText, ScrollArea, Ui, vec2};
use metatorio_runtime::{
    AppMessage, Diagnostic, EditGuard, LocalSettings, ProjectAction, ResolvedSettings, Runtime,
    SettingAction, SettingKey as Key,
    analysis::AnalysisScope,
    settings::{SettingField as _, fields},
};

mod controls;
mod inspection;
mod picker;
use controls::Form;

struct LimitNote {
    actual: String,
    reason: &'static str,
}

pub(super) struct Panel {
    scope: Scope,
    title: String,
    base: EditGuard,
    defaults: bool,
    active: ResolvedSettings,
    limit_note: Option<LimitNote>,
    // Some(None) is an explicit request to restore the default.
    requested_limit: Option<Option<String>>,
    detached: Vec<Key>,
    key: Key,
    form: Form,
    inspections: inspection::Page,
    confirm: Option<Vec<Key>>,
    error: Option<String>,
}

impl Panel {
    pub(super) fn open(state: &View, scope: Scope) -> Option<Self> {
        Self::read(state, scope, false, fields::MajorQuality::KEY)
    }

    fn read(state: &View, scope: Scope, defaults: bool, key: Key) -> Option<Self> {
        let project = state.project(scope.project)?;
        let layer = project.overrides(scope.target).ok()?;
        let store = state.context_store(scope.project);
        let mut active = match store {
            Some(store) => project
                .resolved_inputs((!defaults).then_some(scope.target), store)
                .ok()?,
            None if defaults => LocalSettings::default().resolve(project),
            None => layer.resolve(project),
        };
        // The control edits the saved value, including a local null. Keep the
        // solver's ceiling separate even if an old document implies a raise.
        let saved = match layer.value::<fields::QualityLimit>() {
            Some(value) if !defaults => value,
            _ => &project.settings.quality_limit,
        };
        let limit_note = store
            .filter(|_| !active.settings.all_accessible)
            .and_then(|store| {
                let actual = Runtime::resolved_quality_limit(&active, store)?;
                let reason = if saved
                    .as_ref()
                    .is_some_and(|q| !store.quality_order().contains(q))
                {
                    "当前游戏数据缺少所选品质"
                } else if saved != &active.settings.quality_limit {
                    "已有引用提高了品质上限"
                } else {
                    return None;
                };
                Some(LimitNote {
                    actual: actual.to_owned(),
                    reason,
                })
            });
        if saved != &active.settings.quality_limit {
            active.settings.quality_limit.clone_from(saved);
        }
        Some(Self {
            scope,
            title: super::scope_title(state, scope)?,
            base: state.guard(scope.project)?.clone(),
            defaults,
            active,
            limit_note,
            requested_limit: None,
            detached: layer.iter().map(|entry| entry.key()).collect(),
            key,
            form: Form::default(),
            inspections: inspection::Page::read(state, scope, defaults)?,
            confirm: None,
            error: None,
        })
    }

    pub(super) fn dirty(&self) -> bool {
        self.form.dirty() || self.inspections.dirty()
    }

    fn refresh(&self, state: &View, defaults: bool) -> Option<Self> {
        let mut next = Self::read(state, self.scope, defaults, self.key)?;
        next.inspections.visible = self.inspections.visible && next.inspections.available();
        Some(next)
    }

    pub(super) fn finish(&mut self, state: &View, result: Result<(u64, bool), &Diagnostic>) {
        let requested = self.requested_limit.take();
        let (revision, changed) = match result {
            Ok(status) => status,
            Err(error) => {
                self.error = Some(format!("[{}] {}", error.code, error.message));
                return;
            }
        };
        // finish_dispatch may already report a *later* writer's revision.
        // Only continue editing automatically after precisely our own edit.
        if self.base.revision.checked_add(u64::from(changed)) == Some(revision)
            && let Some(mut next) = self.refresh(state, self.defaults)
            && next.base.revision == revision
            && next.base.session == self.base.session
            && next.base.context_generation == self.base.context_generation
        {
            if let Some(requested) = requested
                && requested != next.active.settings.quality_limit
                && let Some(actual) = &next.active.settings.quality_limit
            {
                next.error = Some(format!(
                    "主品质、设备或规划偏好需要更高品质，上限为「{actual}」。"
                ));
            }
            *self = next;
        }
    }

    fn local(&self, action: SettingAction) -> AppMessage {
        AppMessage::Settings {
            project: self.scope.project,
            target: self.scope.target,
            action,
        }
    }

    fn edit(&self, action: ProjectAction) -> AppMessage {
        if self.defaults {
            AppMessage::Project {
                project: self.scope.project,
                action,
            }
        } else {
            self.local(SettingAction::Set(Box::new(action)))
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        state: &View,
        pending: bool,
    ) -> (Option<Intent>, bool) {
        let size = ctx.screen_rect().size();
        let width = (size.x - 84.).clamp(600., 864.);
        let height = (size.y - 164.).clamp(250., 538.);
        let owner = self.scope.rows(state).is_some();
        let stale = !owner
            || self.base.session.is_empty()
            || state.guard(self.scope.project) != Some(&self.base);
        let owner_id = match self.scope.target {
            AnalysisScope::Factory(id) => (false, id.0),
            AnalysisScope::Universe(id) => (true, id.0),
        };
        let mut close = false;
        let mut command = None;
        let id = egui::Id::new("factory-settings");
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).fade_in(false))
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(Color32::WHITE)
                    .inner_margin(16.),
            )
            .backdrop_color(Color32::from_black_alpha(78))
            .show(ctx, |ui| {
                ui.set_width(width);
                let switch = !pending && !stale && !self.dirty() && self.confirm.is_none();
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(switch, |ui| {
                        for (defaults, label) in [(false, "当前工厂"), (true, "项目默认")] {
                            if ui
                                .selectable_label(self.defaults == defaults, label)
                                .clicked()
                                && self.defaults != defaults
                                && let Some(next) = self.refresh(state, defaults)
                            {
                                *self = next;
                            }
                        }
                    });
                    ui.separator();
                    ui.add_sized(
                        [ui.available_width() - 96., 25.],
                        Label::new(&self.title).truncate(),
                    )
                    .on_hover_text(&self.title);
                    close = ui
                        .add_enabled(!pending && !self.dirty(), Button::new("关闭设置"))
                        .clicked();
                });
                ui.separator();
                ui.horizontal_top(|ui| {
                    ui.set_height(height);
                    ui.allocate_ui_with_layout(
                        vec2(216., height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_height(height);
                            ui.add_enabled_ui(switch, |ui| self.navigation(ui));
                        },
                    );
                    ui.separator();
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_height(height);
                            ui.add_enabled_ui(!pending && !stale && self.confirm.is_none(), |ui| {
                                // Distinct egui IDs also isolate text-edit undo, IME and popup state.
                                ui.push_id(
                                    (
                                        owner_id,
                                        self.base.revision,
                                        self.base.context_generation,
                                        self.scope.project.0,
                                        self.defaults,
                                        self.key,
                                        self.inspections.visible,
                                    ),
                                    |ui| {
                                        ScrollArea::vertical().id_salt("field").show(ui, |ui| {
                                            command = if self.inspections.visible {
                                                self.inspections.show(ui)
                                            } else {
                                                self.field(ui, state)
                                            };
                                        });
                                    },
                                );
                            });
                        },
                    );
                });
                ui.separator();
                ui.horizontal(|ui| {
                    if pending {
                        ui.spinner();
                        ui.weak("正在提交设置…");
                    } else if stale {
                        ui.colored_label(WARN, "工程或游戏数据已更改，旧设置不能提交。");
                        if self.dirty() {
                            if ui.button("放弃草稿").clicked() {
                                self.form = Form::default();
                                self.inspections.cancel();
                            }
                        } else if owner
                            && ui.button("重读设置").clicked()
                            && let Some(next) = self.refresh(state, self.defaults)
                        {
                            *self = next;
                        }
                    } else if let Some(error) = &self.error {
                        ui.add_sized(
                            [ui.available_width() - 64., 25.],
                            Label::new(RichText::new(error).color(WARN)).truncate(),
                        )
                        .on_hover_text(error);
                        if ui.button("知道了").clicked() {
                            self.error = None;
                        }
                    } else if self.dirty() {
                        ui.weak("先应用或取消当前输入，再切换设置。");
                    } else if self.inspections.visible {
                        ui.weak("分析选项只更改前沿报告的显示内容。");
                    } else if let Some(msg) = self.inheritance(ui) {
                        command = Some(msg);
                    }
                });
            });
        let intent = command
            .filter(|_| !stale && !pending)
            .map(|message| Intent::Adjust {
                message,
                base: self.base.clone(),
            });
        let close = intent.is_none()
            && !pending
            && !self.dirty()
            && (close || (self.confirm.is_none() && modal.should_close()));
        (intent, close)
    }

    fn navigation(&mut self, ui: &mut Ui) {
        ScrollArea::vertical()
            .id_salt("fields")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().button_padding.y = 2.;
                ui.spacing_mut().item_spacing.y = 2.;
                ui.spacing_mut().interact_size.y = 20.;
                if self.inspections.available()
                    && ui
                        .selectable_label(self.inspections.visible, "分析插件")
                        .clicked()
                {
                    self.inspections.visible = true;
                    self.form = Form::default();
                    self.error = None;
                }
                for group in fields::CATALOG.chunk_by(|a, b| a.group == b.group) {
                    ui.add_space(4.);
                    ui.colored_label(ACCENT, RichText::new(group[0].group).strong());
                    for entry in group {
                        let key = entry.field;
                        let selected = !self.inspections.visible && key == self.key;
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(selected, entry.short_label)
                                .on_hover_text(entry.impact)
                                .clicked()
                                && !selected
                            {
                                self.inspections.visible = false;
                                self.key = key;
                                self.form = Form::default();
                                self.error = None;
                            }
                            if !self.defaults {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.add_space(12.);
                                    if self.detached.contains(&key) {
                                        ui.colored_label(ACCENT, "本地");
                                    } else {
                                        ui.weak("跟随");
                                    }
                                });
                            }
                        });
                    }
                }
            });
    }

    fn field(&mut self, ui: &mut Ui, state: &View) -> Option<AppMessage> {
        let detached = self.detached.contains(&self.key);
        let mut command = None;
        ui.add_space(5.);
        ui.horizontal(|ui| {
            ui.heading(self.key.label());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.defaults {
                    if detached {
                        if ui
                            .add_enabled(!self.dirty(), Button::new("恢复跟随"))
                            .clicked()
                        {
                            self.confirm = Some(vec![self.key]);
                        }
                    } else if ui
                        .add_enabled(!self.dirty(), Button::new("复制为本地"))
                        .clicked()
                    {
                        command = Some(self.local(SettingAction::Localize {
                            fields: vec![self.key],
                        }));
                    }
                }
            });
        });
        ui.colored_label(
            ACCENT,
            match (self.defaults, detached) {
                (true, true) => "编辑项目默认值。本厂已独立设置此项，其他跟随项目的工厂会更新。",
                (true, false) => "编辑项目默认值。修改将影响所有跟随项目的工厂。",
                (false, true) => "本厂独立设置。后续修改项目默认值不会覆盖此项。",
                (false, false) => "正在跟随项目。直接修改会将此项转为本地。",
            },
        );
        ui.add_space(9.);
        let store = state
            .guard(self.scope.project)
            .filter(|g| {
                g.session == self.base.session
                    && g.context_generation == self.base.context_generation
            })
            .and_then(|_| state.context_store(self.scope.project));
        if store.is_none() {
            ui.colored_label(WARN, "当前离线，无法从游戏数据中选择原型。");
        }
        if !self.defaults
            && !self.detached.contains(&fields::QualityLimit::KEY)
            && matches!(
                self.key,
                fields::QualityLimit::KEY
                    | fields::MajorQuality::KEY
                    | fields::MachinePreferences::KEY
                    | fields::EnumerateModules::KEY
            )
        {
            ui.weak("本厂跟随项目品质上限。使用更高品质可能提升共享上限，如需独立限制，请先复制品质上限。");
        }
        if let Some(action) = self.form.show(ui, self.key, &self.active, store) {
            if let ProjectAction::SetValue(value) = &action
                && let Some(quality) = value.get::<fields::QualityLimit>()
            {
                self.requested_limit = Some(quality.clone());
            }
            command = Some(self.edit(action));
        }
        if self.key == fields::QualityLimit::KEY
            && let Some(note) = &self.limit_note
        {
            ui.colored_label(
                WARN,
                format!(
                    "{}，计算上限为「{}」。存档设置未改动。",
                    note.reason, note.actual
                ),
            );
        }
        if matches!(
            self.key,
            fields::MajorQuality::KEY | fields::QualityLimit::KEY | fields::AllAccessible::KEY
        ) {
            self.related(ui);
        }
        command
    }

    fn related(&mut self, ui: &mut Ui) {
        let current = self.key;
        let settings = &self.active.settings;
        let planning = &self.active.planning;
        let limit = settings.quality_limit.as_deref().unwrap_or("最低品质");
        let locked = settings.milestones.iter().filter(|m| !m.unlocked).count();
        ui.add_space(18.);
        ui.strong("关联设置");
        ui.add_space(3.);
        egui::Frame::group(ui.style())
            .fill(ui.visuals().panel_fill)
            .inner_margin(12.)
            .show(ui, |ui| {
                for (key, value) in [
                    (fields::MajorQuality::KEY, settings.major_quality.clone()),
                    (
                        fields::QualityLimit::KEY,
                        if settings.all_accessible {
                            format!("{limit} · 当前不限制")
                        } else if let Some(note) = &self.limit_note {
                            format!("{limit} · 计算 {}", note.actual)
                        } else {
                            limit.to_owned()
                        },
                    ),
                    (
                        fields::AllAccessible::KEY,
                        if settings.all_accessible {
                            "已开启"
                        } else {
                            "已关闭"
                        }
                        .to_owned(),
                    ),
                    (
                        fields::Milestones::KEY,
                        format!("{} 项 · {locked} 项锁定", settings.milestones.len()),
                    ),
                    (
                        fields::MachinePreferences::KEY,
                        format!(
                            "{} 项偏好 · 补至 {} 种机型",
                            planning.machine_preferences.len(),
                            planning.alternative_count
                        ),
                    ),
                    (
                        fields::EnumerateModules::KEY,
                        format!("{} 种插件", planning.enumerate_modules.len()),
                    ),
                ] {
                    if current == key {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.add_sized([104., 25.], Label::new(key.label()));
                        ui.add_sized(
                            [ui.available_width() - 140., 25.],
                            Label::new(&value).truncate(),
                        )
                        .on_hover_text(&value);
                        ui.weak(if self.defaults {
                            "默认"
                        } else if self.detached.contains(&key) {
                            "本地"
                        } else {
                            "跟随"
                        });
                        if ui.button("查看").clicked() {
                            self.key = key;
                            self.error = None;
                        }
                    });
                }
            });
    }

    fn inheritance(&mut self, ui: &mut Ui) -> Option<AppMessage> {
        if self.defaults {
            ui.weak("项目默认值可被单个工厂覆盖。每次修改都可在关闭设置后撤销。");
        } else if let Some(fields) = self.confirm.take() {
            let count = fields.len();
            ui.colored_label(WARN, format!("将移除 {count} 项本地值，并恢复跟随项目。"));
            if ui.button("确认恢复").clicked() {
                return Some(self.local(SettingAction::Inherit { fields }));
            }
            if !ui.button("取消").clicked() {
                self.confirm = Some(fields);
            }
        } else {
            let count = self.detached.len();
            ui.weak(format!("本地覆盖  {count} / {}", Key::ALL.len()));
            if ui
                .add_enabled(count < Key::ALL.len(), Button::new("全部复制为本地"))
                .on_hover_text("保留现有本地值，只复制仍在跟随的项目值。")
                .clicked()
            {
                return Some(self.local(SettingAction::Localize {
                    fields: Key::ALL.to_vec(),
                }));
            }
            if ui
                .add_enabled(count > 0, Button::new("全部恢复跟随"))
                .clicked()
            {
                self.confirm = Some(self.detached.clone());
            }
            ui.weak("列表按整项继承。关闭设置后可撤销。");
        }
        None
    }
}
