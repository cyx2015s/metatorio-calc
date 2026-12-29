//! Form-driven creation. Only the address, its guard and the user's
//! choices live here. The runtime initializes components and owns the ID.
use super::{
    Intent, Scope, View, WARN,
    fields::{
        production::{Modes, Names},
        routes::choose_location,
    },
};
use egui::{Button, Context, Label, ScrollArea, Ui};
use metatorio_core::{Location, Processes};
use metatorio_data::store::{PrototypeGroup as Group, PrototypeStore};
use metatorio_runtime::{
    AppMessage, EditGuard, NewMechanic,
    analysis::AnalysisScope,
    editor::{Form, PrototypeRole, forms},
};

enum Choices {
    DraftOnly,
    Names(Names),
    Modes(Modes),
}

pub(super) struct Panel {
    pub scope: Scope,
    pub base: EditGuard,
    title: String,
    location: Option<Location>,
    selected: Option<(&'static Form, Choices)>,
    pub error: Option<String>,
}

impl Panel {
    pub(super) fn browsing_processes(&self) -> bool {
        matches!(self.selected, Some((_, Choices::Modes(_))))
    }

    pub(super) fn open(state: &View, scope: Scope) -> Option<Self> {
        let store = state.context_store(scope.project);
        let location = matches!(scope.target, AnalysisScope::Universe(_)).then(|| {
            let planet = store.and_then(|s| {
                s.get(Group::Planet, "nauvis")
                    .or_else(|| s.group(Group::Planet).next())
            });
            planet.map_or(Location::Space, |p| Location::Planet(p.name.clone()))
        });
        Some(Self {
            scope,
            base: state.guard(scope.project)?.clone(),
            title: super::scope_title(state, scope)?,
            location,
            selected: None,
            error: None,
        })
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        state: &View,
        submitting: bool,
    ) -> (Option<Intent>, bool) {
        let id = egui::Id::new("create-production-row");
        let mut close = false;
        let mut action = None;
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).fade_in(false))
            .frame(egui::Frame::window(&ctx.style()).fill(egui::Color32::WHITE))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 84.).clamp(340., 580.));
                ui.horizontal(|ui| {
                    ui.heading("添加机制");
                    ui.add_sized(
                        [ui.available_width() - 96., 25.],
                        Label::new(&self.title).truncate(),
                    )
                    .on_hover_text(&self.title);
                    close = ui
                        .add_enabled(!submitting, Button::new("取消添加"))
                        .clicked();
                });
                ui.separator();
                if submitting {
                    ui.spinner();
                    return;
                }
                if state.guard(self.scope.project) != Some(&self.base)
                    || self.scope.rows(state).is_none()
                {
                    ui.colored_label(WARN, "工程或游戏数据已更改，请关闭后重新添加。");
                    return;
                }
                if let Some(error) = &self.error {
                    ui.colored_label(WARN, error);
                }
                let store = state.context_store(self.scope.project);
                let labels = state.labels(self.scope.project);
                if let Some(at) = &mut self.location {
                    if let Some(store) = store {
                        let local = self.selected.as_ref().is_none_or(|(f, _)| !f.cargo);
                        if let Some(chosen) = choose_location(ui, store, at, local) {
                            *at = chosen;
                        }
                    } else {
                        ui.weak("没有可用的行星目录，只能在太空添加空白机制。");
                    }
                }
                // The modal is centred. Keep its hit targets stationary when
                // a facet shrinks the list or a selection opens a preview.
                let height = (ctx.screen_rect().height() - 164.).clamp(140., 508.);
                if self.selected.is_some() {
                    ui.set_min_height(ui.min_rect().height() + height);
                }
                action = ScrollArea::vertical()
                    .id_salt(("new-production", self.selected.is_some()))
                    .max_height(height)
                    .show(ui, |ui| {
                        self.choose(
                            ui,
                            self.scope.rows(state).expect("guarded scope"),
                            store,
                            labels,
                        )
                    })
                    .inner;
            });
        let close = !submitting && action.is_none() && (close || modal.should_close());
        (
            action.map(|mechanic| Intent::Adjust {
                message: AppMessage::edit(
                    self.scope.project,
                    self.scope.target,
                    mechanic.at(self.location.clone()),
                ),
                base: self.base.clone(),
            }),
            close,
        )
    }

    fn choose(
        &mut self,
        ui: &mut Ui,
        rows: crate::project::Rows<'_>,
        store: Option<&PrototypeStore>,
        labels: Option<&metatorio_shell::app::CatalogLabels>,
    ) -> Option<NewMechanic> {
        let Some((form, choices)) = &mut self.selected else {
            let form = menu(ui, store, self.location.as_ref())?;
            self.error = None;
            ui.ctx().request_repaint();
            let choices = match (store, form.selectors.first()) {
                (Some(store), Some(field)) if field.role == PrototypeRole::Process => {
                    Choices::Modes(Modes::new(store, None))
                }
                (Some(store), Some(field)) => {
                    Choices::Names(Names::fresh(store, field, form.kind.initial()?)?)
                }
                _ => Choices::DraftOnly,
            };
            self.selected = Some((form, choices));
            return None;
        };
        let form = *form;
        if ui
            .horizontal(|ui| {
                let back = ui.button("返回类型").clicked();
                ui.strong(form.label);
                back
            })
            .inner
        {
            self.selected = None;
            self.error = None;
            return None;
        }
        if !form.cargo
            && !matches!(choices, Choices::Modes(_))
            && ui.button("添加空白草稿").clicked()
        {
            return Some(NewMechanic::new(form.kind));
        }
        let edit = match choices {
            Choices::DraftOnly => return None,
            Choices::Modes(modes) => {
                modes.show(ui, store?, rows, self.location.as_ref(), None, labels)?
            }
            Choices::Names(names) => {
                if form.cargo {
                    ui.weak("选择物品后添加货运。");
                } else {
                    ui.weak(format!("{}后添加机制。", form.selectors.first()?.title));
                }
                names.create(ui, store?, form.kind.initial()?)?
            }
        };
        Some(NewMechanic::new(form.kind).with(edit))
    }
}

fn menu(
    ui: &mut Ui,
    store: Option<&PrototypeStore>,
    location: Option<&Location>,
) -> Option<&'static Form> {
    let has_modes = store.is_some_and(|s| Processes::modes(s).next().is_some());
    let mut picked = None;
    ui.weak(if store.is_some() {
        "选择类型和首个组件后添加。其他设置可在右侧继续编辑。"
    } else {
        "未加载游戏目录。选择类型后可添加空白草稿。"
    });
    let all = forms();
    for (i, first) in all.iter().enumerate() {
        if all[..i].iter().any(|f| f.group == first.group) {
            continue;
        }
        let mut group = all
            .iter()
            .filter(|f| {
                f.group == first.group
                    && (!f.cargo || location.is_some())
                    && (has_modes
                        || f.selectors
                            .first()
                            .is_none_or(|s| s.role != PrototypeRole::Process))
            })
            .peekable();
        if group.peek().is_none() {
            continue;
        }
        if !first.group.is_empty() {
            ui.strong(first.group);
        }
        ui.horizontal_wrapped(|ui| {
            for form in group {
                let allowed = !form.cargo || matches!(location, Some(Location::Planet(_)));
                if ui
                    .add_enabled(allowed, Button::new(form.label))
                    .on_disabled_hover_text("轨道货运需要选择行星地点。")
                    .clicked()
                {
                    picked = Some(form);
                }
            }
        });
    }
    picked
}
