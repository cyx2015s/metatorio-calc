//! Form-driven creation. Only the address, its guard and the user's
//! choices live here. The runtime initializes components and owns the ID.
use super::{
    Intent, Scope, View, WARN,
    catalog::Search,
    fields::{editor_qualities, production::Modes, routes::choose_location},
};
use egui::{Button, Context, Label, ScrollArea, Ui};
use metatorio_core::{IdWithQuality, Location, Processes};
use metatorio_data::store::{PrototypeGroup as Group, PrototypeStore};
use metatorio_runtime::{
    AppMessage, EditGuard, FactoryAction, NewMechanic, UniverseAction,
    analysis::AnalysisScope,
    editor::{ActivityKind, Form, PrototypeRole, forms},
    state::mechanism::Transport,
};

pub(super) struct Panel {
    pub scope: Scope,
    pub base: EditGuard,
    title: String,
    location: Option<Location>,
    selected: Option<&'static Form>,
    modes: Option<Modes>,
    items: Option<Search>,
    quality: String,
    pub error: Option<String>,
}

impl Panel {
    pub(super) fn browsing_processes(&self) -> bool {
        self.modes.is_some()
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
            modes: None,
            items: None,
            quality: String::new(),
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
                        let local = self.selected.is_none_or(|f| !f.cargo);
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
            action.map(|message| Intent::Adjust {
                message,
                base: self.base.clone(),
            }),
            close,
        )
    }

    fn local(&self, mechanic: NewMechanic) -> Option<AppMessage> {
        let project = self.scope.project;
        Some(match self.scope.target {
            AnalysisScope::Factory(factory) => AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::AddMechanic(mechanic),
            },
            AnalysisScope::Universe(universe) => AppMessage::Universe {
                project,
                universe,
                action: UniverseAction::AddMechanic {
                    location: self.location.clone()?,
                    mechanic,
                },
            },
        })
    }

    fn choose(
        &mut self,
        ui: &mut Ui,
        rows: crate::project::Rows<'_>,
        store: Option<&PrototypeStore>,
        labels: Option<&metatorio_shell::app::CatalogLabels>,
    ) -> Option<AppMessage> {
        let Some(form) = self.selected else {
            let form = menu(ui, store, self.location.as_ref())?;
            self.error = None;
            ui.ctx().request_repaint();
            if form
                .selectors
                .iter()
                .any(|s| s.role == PrototypeRole::Process)
            {
                self.modes = Some(Modes::new(store?, None));
            } else if let ActivityKind::Local(kind) = form.kind {
                return self.local(NewMechanic::new(kind));
            } else {
                let mut items = Search::new(form.selectors.first()?.group());
                items.bind(store?);
                self.items = Some(items);
                self.quality = editor_qualities(store).into_iter().next()?;
            }
            self.selected = Some(form);
            return None;
        };
        if ui
            .horizontal(|ui| {
                let back = ui.button("返回类型").clicked();
                ui.strong(form.label);
                back
            })
            .inner
        {
            self.selected = None;
            self.modes = None;
            self.items = None;
            self.error = None;
            return None;
        }
        let store = store?;
        match form.kind {
            ActivityKind::Local(kind) => {
                let edit = self.modes.as_mut()?.show(
                    ui,
                    store,
                    rows,
                    self.location.as_ref(),
                    None,
                    labels,
                )?;
                self.local(NewMechanic::new(kind).with(edit))
            }
            ActivityKind::Cargo(direction) => {
                let AnalysisScope::Universe(universe) = self.scope.target else {
                    return None;
                };
                let location @ Location::Planet(_) = self.location.as_ref()? else {
                    return None;
                };
                let selector = form.selectors.first()?;
                ui.horizontal_wrapped(|ui| {
                    ui.label("品质");
                    for q in editor_qualities(Some(store)) {
                        ui.selectable_value(&mut self.quality, q.clone(), q);
                    }
                });
                ui.weak("选择物品后添加货运。");
                let mut picked = None;
                let items = self.items.as_mut()?;
                items.input(ui);
                items.show(
                    ui,
                    store,
                    |record| selector.accepts(record),
                    |ui, record| {
                        if ui
                            .add_sized(
                                [ui.available_width(), 25.],
                                Button::new(&record.name).truncate(),
                            )
                            .on_hover_text(&record.name)
                            .clicked()
                        {
                            picked = Some(IdWithQuality::new(&record.name, &self.quality));
                        }
                    },
                );
                let item = picked?;
                let location = location.clone();
                let action = match direction {
                    Transport::RocketExport => UniverseAction::AddRocketExport { location, item },
                    Transport::OrbitalDrop => UniverseAction::AddOrbitalDrop { location, item },
                };
                Some(AppMessage::Universe {
                    project: self.scope.project,
                    universe,
                    action,
                })
            }
        }
    }
}

fn menu(
    ui: &mut Ui,
    store: Option<&PrototypeStore>,
    location: Option<&Location>,
) -> Option<&'static Form> {
    let has_modes = store.is_some_and(|s| Processes::modes(s).next().is_some());
    let mut picked = None;
    ui.weak("选择类型后可在右侧配置新机制。生产方式和货运需先选定工作点或物品。");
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
                    && (has_modes || !f.selectors.iter().any(|s| s.role == PrototypeRole::Process))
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
