//! A fresh configuration for a new or existing row. Only the address, its
//! guard and the user's choices live here. The runtime owns component resets.
use super::{
    Intent, Scope, View, WARN,
    fields::{
        production::{ModeTarget, Modes, Names},
        routes::Sites,
    },
};
use crate::project::{Content, RowText, Rows};
use egui::{Button, Context, Label, ScrollArea, Ui};
use metatorio_core::{Location, Processes};
use metatorio_data::store::{PrototypeGroup as Group, PrototypeStore};
use metatorio_runtime::{
    AppMessage, EditGuard, MechanicAction, MechanicId, NewMechanic,
    analysis::AnalysisScope,
    editor::{Form, PrototypeRole, form, forms},
};

enum Choices {
    DraftOnly,
    Names(Names),
    Modes(Modes),
}

pub(super) struct Panel {
    pub scope: Scope,
    pub base: EditGuard,
    pub replacing: Option<MechanicId>,
    title: String,
    location: Option<Location>,
    platform: Option<Location>,
    sites: Sites,
    selected: Option<(&'static Form, Choices)>,
    review: Option<(NewMechanic, String)>,
    pub error: Option<String>,
}

impl Panel {
    pub(super) fn browsing_processes(&self) -> bool {
        matches!(self.selected, Some((_, Choices::Modes(_))))
    }

    fn current<'a>(&self, state: &'a View) -> Option<Rows<'a>> {
        let rows = self.scope.rows(state)?;
        // Independently edited rows need not discard a staged replacement.
        // Keep the originally displayed guard for the eventual command.
        let current = match self.replacing {
            Some(id) => state.current_row(&self.base, self.scope, id, rows.index(id)?),
            None => state.guard(self.scope.project) == Some(&self.base),
        };
        current.then_some(rows)
    }

    pub(super) fn open(state: &View, scope: Scope, replacing: Option<MechanicId>) -> Option<Self> {
        let mut title = super::scope_title(state, scope)?;
        let location = if let Some(id) = replacing {
            let rows = scope.rows(state)?;
            let row = rows.row(rows.index(id)?);
            // No lookup of the old prototype or provider is required to
            // replace a row whose catalog entry has since disappeared.
            let kind = form(row.content.activity_kind()).map_or("机制", |f| f.label);
            title = format!("#{} · {kind} · {}  /  {title}", id.0, row.title());
            row.location.cloned()
        } else if matches!(scope.target, AnalysisScope::Universe(_)) {
            let planet = state.context_store(scope.project).and_then(|s| {
                s.get(Group::Planet, "nauvis")
                    .or_else(|| s.group(Group::Planet).next())
            });
            Some(planet.map_or(Location::space(), |p| Location::planet(p.name.clone())))
        } else {
            None
        };
        Some(Self {
            scope,
            base: state.guard(scope.project)?.clone(),
            replacing,
            title,
            location,
            platform: None,
            sites: Sites::default(),
            selected: None,
            review: None,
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
        let replacing = self.replacing.is_some();
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).fade_in(false))
            .frame(egui::Frame::window(&ctx.style()).fill(egui::Color32::WHITE))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 84.).clamp(340., 580.));
                ui.horizontal(|ui| {
                    ui.heading(if replacing {
                        "更换类型"
                    } else {
                        "添加机制"
                    });
                    ui.add_sized(
                        [ui.available_width() - 96., 25.],
                        Label::new(&self.title).truncate(),
                    )
                    .on_hover_text(&self.title);
                    close = ui
                        .add_enabled(
                            !submitting,
                            Button::new(if replacing {
                                "取消更换"
                            } else {
                                "取消添加"
                            }),
                        )
                        .clicked();
                });
                ui.separator();
                if submitting {
                    ui.spinner();
                    return;
                }
                let Some(rows) = self.current(state) else {
                    ui.colored_label(
                        WARN,
                        if replacing {
                            "工程或游戏数据已更改，请关闭后重新选择。"
                        } else {
                            "工程或游戏数据已更改，请关闭后重新添加。"
                        },
                    );
                    return;
                };
                if let Some(error) = &self.error {
                    ui.colored_label(WARN, error);
                }
                let store = state.context_store(self.scope.project);
                let labels = state.labels(self.scope.project);
                let cargo = self.selected.as_ref().is_some_and(|(form, _)| form.cargo);
                // An omitted override keeps the original cargo platform.
                // Explicitly choosing shared space must override it too.
                let platform = cargo.then(|| {
                    self.platform
                        .as_ref()
                        .or_else(|| {
                            let original = rows.row(rows.index(self.replacing?)?);
                            match original.content {
                                Content::Cargo(_, _, at) => Some(at),
                                Content::Local(_) => None,
                            }
                        })
                        .unwrap_or_else(|| Location::shared_space())
                });
                if replacing {
                    ui.colored_label(
                        WARN,
                        "替换会重置整行生产配置，包括设备、燃料、插件和插件塔。",
                    );
                    ui.weak("保留行号、顺序、启用状态、地点和附加组件。");
                    if let Some(at) = &self.location {
                        ui.strong(format!("固定地点 · {at}"));
                    }
                } else if let Some(at) = &mut self.location {
                    if let Some(store) = store {
                        if let Some(chosen) = self.sites.choose(ui, store, rows, at, platform) {
                            *at = chosen;
                        }
                    } else {
                        ui.weak("没有可用的行星目录，只能在太空添加空白机制。");
                    }
                }
                if let (Some(store), Some(at), Some(platform)) = (store, &self.location, platform) {
                    if self.review.is_some() {
                        ui.strong(format!("货运平台 · {platform}"));
                    } else if let Some(chosen) =
                        self.sites.choose(ui, store, rows, platform, Some(at))
                    {
                        self.platform = Some(chosen);
                    }
                }
                // The modal is centred. Keep its hit targets stationary when
                // a facet shrinks the list or a selection opens a preview.
                let height =
                    (ctx.screen_rect().height() - ui.min_rect().height() - 100.).clamp(140., 508.);
                if self.selected.is_some() {
                    ui.set_min_height(ui.min_rect().height() + height);
                }
                action = ScrollArea::vertical()
                    .id_salt((
                        "new-production",
                        self.selected.is_some(),
                        self.review.is_some(),
                    ))
                    .max_height(height)
                    .show(ui, |ui| self.choose(ui, rows, store, labels))
                    .inner;
            });
        let close = !submitting && action.is_none() && (close || modal.should_close());
        (
            action.map(|mechanic| Intent::Adjust {
                message: AppMessage::edit(
                    self.scope.project,
                    self.scope.target,
                    match self.replacing {
                        Some(id) => mechanic.replace(id),
                        None => mechanic.at(self.location.clone()),
                    },
                ),
                base: self.base.clone(),
            }),
            close,
        )
    }

    fn choose(
        &mut self,
        ui: &mut Ui,
        rows: Rows<'_>,
        store: Option<&PrototypeStore>,
        labels: Option<&metatorio_shell::app::CatalogLabels>,
    ) -> Option<NewMechanic> {
        let Some((form, choices)) = &mut self.selected else {
            let form = menu(ui, store, self.location.as_ref(), self.replacing.is_some())?;
            self.error = None;
            ui.ctx().request_repaint();
            let choices = match (store, form.selectors.first()) {
                (Some(store), Some(field)) if field.role == PrototypeRole::Process => {
                    Choices::Modes(Modes::new(store, None))
                }
                (Some(store), Some(field)) => {
                    Choices::Names(Names::new(store, field, form.kind.initial()?)?)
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
            self.platform = None;
            self.review = None;
            self.error = None;
            return None;
        }
        if let Some((new, caption)) = &self.review {
            ui.strong(format!("替换为 {} · {caption}", form.label));
            if ui.button("确认替换").clicked() {
                return Some(new.clone());
            }
            if ui.button("重新选择").clicked() {
                self.review = None;
                self.error = None;
            }
            return None;
        }
        let replacing = self.replacing.is_some();
        let new = NewMechanic::new(form.kind);
        let blank = if replacing {
            "选择空白草稿"
        } else {
            "添加空白草稿"
        };
        let (new, caption) = if form.required_selection.is_none() && ui.button(blank).clicked() {
            (new, "空白草稿".to_owned())
        } else {
            match choices {
                Choices::DraftOnly => return None,
                Choices::Modes(modes) => {
                    // The mode picker already stages a complete key and
                    // shows the physical preview before its submit button.
                    let target = ModeTarget::New {
                        location: self.location.as_ref(),
                        confirm: if replacing {
                            "确认替换"
                        } else {
                            "添加到工厂"
                        },
                    };
                    return Some(new.with(modes.show(ui, store?, rows, target, labels)?));
                }
                Choices::Names(names) => {
                    if replacing {
                        ui.weak(format!("{}后确认替换。", form.selectors.first()?.title));
                    } else if form.cargo {
                        ui.weak("选择物品后添加货运。");
                    } else {
                        ui.weak(format!("{}后添加机制。", form.selectors.first()?.title));
                    }
                    let (edit, caption) = names.create(ui, store?, form.kind.initial()?)?;
                    (new.with(edit), caption)
                }
            }
        };
        let new = match &self.platform {
            Some(platform) if form.cargo => new.with(MechanicAction::SetPlatform(platform.clone())),
            _ => new,
        };
        if replacing {
            self.review = Some((new, caption));
            self.error = None;
            None
        } else {
            Some(new)
        }
    }
}

fn menu(
    ui: &mut Ui,
    store: Option<&PrototypeStore>,
    location: Option<&Location>,
    replacing: bool,
) -> Option<&'static Form> {
    let has_modes = store.is_some_and(|s| Processes::modes(s).next().is_some());
    let mut picked = None;
    ui.weak(if replacing && store.is_none() {
        "未加载游戏目录。只能选择空白草稿。"
    } else if replacing {
        "请选择新类型和首个组件。"
    } else if store.is_some() {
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
                    && (!f.cargo || location.is_some_and(|at| !replacing || !at.is_space()))
                    && (store.is_some() || f.required_selection.is_none())
                    && (has_modes || f.required_selection != Some(PrototypeRole::Process))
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
                let allowed = !form.cargo || location.as_ref().is_some_and(|l| !l.is_space());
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
