//! A fresh configuration for a new or existing row. Only the address, its
//! guard and the user's choices live here. The runtime owns component resets.
use super::{
    Intent, Scope, View, WARN,
    fields::{
        production::{ModeTarget, Modes, Names},
        routes::Sites,
    },
};
use crate::project::{RowText, Rows, site_name};
use egui::{Button, Context, Label, ScrollArea, Ui};
use metatorio_core::{
    IdWithQuality, Location, ProcessKey, Processes, mechanic::MechanicComponents,
};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::{MechanicAction, NewMechanic, PrototypeRole};
use metatorio_factorio_model::MechanicId;
use metatorio_factorio_project::{
    AppMessage, MechanicReplacement, ScopeAction,
    editor::{Form, form, forms},
};
use metatorio_runtime::EditGuard;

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
    peer: Option<Location>,
    selected_key: Option<ProcessKey>,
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
            let kind = form(row.content.kind).map_or("机制", |f| f.label);
            title = format!("#{} · {kind} · {}  /  {title}", id.0, row.title());
            row.location.cloned()
        } else {
            None
        };
        Some(Self {
            scope,
            base: state.guard(scope.project)?.clone(),
            replacing,
            title,
            location,
            peer: None,
            selected_key: None,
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
                let pair = self
                    .selected_key
                    .as_ref()
                    .and_then(|key| key.get(store?).ok())
                    .and_then(|m| m.route())
                    .and_then(|r| r.fixed.as_ref());
                if replacing {
                    ui.colored_label(
                        WARN,
                        "替换会重置整行生产配置，包括设备、燃料、插件和插件塔。",
                    );
                    ui.weak("保留行号、顺序、启用状态和附加组件。");
                }
                let original = self
                    .replacing
                    .and_then(|id| rows.row(rows.index(id)?).location);
                if let (Some(store), Some(pair)) = (store, pair) {
                    ui.label(format!("固定地点 · {}", site_name(store, &pair.host)));
                } else if replacing && !self.browsing_processes() {
                    if let Some(at) = &self.location {
                        let name =
                            store.map_or_else(|| at.to_string(), |store| site_name(store, at));
                        ui.strong(format!("地点 · {name}"));
                    }
                } else if let Some(store) = store
                    && let Some(chosen) = self.sites.choose(
                        ui,
                        store,
                        rows,
                        self.location.as_ref(),
                        self.peer.as_ref(),
                        original.is_none(),
                    )
                {
                    self.location = chosen;
                    self.error = None;
                }
                let home = rows.factory_environment().default_location();
                if let Some(key) = &self.selected_key {
                    ui.strong(key.to_string());
                }
                if let (Some(store), Some(at), Some(peer)) =
                    (store, self.location.as_ref().or(home.as_ref()), &self.peer)
                {
                    if self.review.is_some() || pair.is_some() {
                        ui.strong(format!("对端 · {}", site_name(store, peer)));
                    } else if let Some(chosen) = self
                        .sites
                        .choose(ui, store, rows, Some(peer), Some(at), false)
                        .flatten()
                    {
                        self.peer = Some(chosen);
                    }
                }
                // The modal is centred. Keep its hit targets stationary when
                // a facet shrinks the list or a selection opens a preview.
                let height =
                    (ctx.screen_rect().height() - ui.min_rect().height() - 100.).clamp(140., 508.);
                if self.selected.is_some() {
                    ui.set_min_height(ui.min_rect().height() + height);
                }
                let chosen = ScrollArea::vertical()
                    .id_salt((
                        "new-production",
                        self.selected.is_some(),
                        self.review.is_some(),
                    ))
                    .max_height(height)
                    .show(ui, |ui| self.choose(ui, rows, store, labels))
                    .inner;
                action = chosen.map(|new| match self.replacing {
                    Some(mechanic) => ScopeAction::ReplaceMechanic(MechanicReplacement {
                        mechanic,
                        with: new,
                        location: self
                            .location
                            .as_ref()
                            .filter(|at| Some(*at) != original)
                            .cloned(),
                    }),
                    None => {
                        metatorio_factorio_project::ScopeAction::place(new, self.location.clone())
                    }
                });
            });
        let close = !submitting && action.is_none() && (close || modal.should_close());
        (
            action.map(|action| Intent::Adjust {
                message: AppMessage::edit(self.scope.project, self.scope.target, action),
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
        labels: Option<&metatorio_factorio_host::app::CatalogLabels>,
    ) -> Option<NewMechanic> {
        let Some((form, choices)) = &mut self.selected else {
            let form = menu(ui, store, self.replacing.is_some())?;
            self.error = None;
            ui.ctx().request_repaint();
            let choices = match (store, form.selectors.first()) {
                (Some(store), Some(field)) if field.role == PrototypeRole::Process => {
                    Choices::Modes(Modes::new(store, None))
                }
                (Some(store), Some(field)) => {
                    Choices::Names(Names::new(store, field, form.kind.defaults()?)?)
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
            if let Some(id) = self.replacing {
                self.location = rows.row(rows.index(id)?).location.cloned();
            }
            self.selected = None;
            self.peer = None;
            self.selected_key = None;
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
        let mut new = NewMechanic::new(form.kind);
        if let Some(key) = &self.selected_key {
            new = new.with(MechanicAction::Select(
                metatorio_factorio_catalog::preset::SelectionEdit::Process(key.clone().into()),
            ));
        }
        if let Some(peer) = &self.peer {
            new = new.with(MechanicAction::SetPeer(peer.clone()));
        }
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
                    let store = store?;
                    let (template, moved) = modes.show(ui, store, rows, target, labels)?;
                    if moved.is_some() {
                        self.location = moved;
                    }
                    let Some(MechanicAction::Select(
                        metatorio_factorio_catalog::preset::SelectionEdit::Process(key),
                    )) = template.fields.first()
                    else {
                        return None;
                    };
                    let mode = key.get(store).ok()?;
                    if mode.route().is_none() {
                        return Some(template);
                    }
                    let home = rows.factory_environment().default_location();
                    let previous = self.replacing.and_then(|id| {
                        let peer = rows.row(rows.index(id)?).content.peer?;
                        let host = self.location.as_ref().or(home.as_ref())?;
                        mode.route()?.check_pair(host, peer).ok()?;
                        Some(peer)
                    });
                    let peer = mode.draft_peer(previous)?;
                    let field = form
                        .selectors
                        .iter()
                        .find(|s| s.role == PrototypeRole::Item)?;
                    *choices = Choices::Names(Names::new(
                        store,
                        field,
                        MechanicComponents {
                            kind: form.kind,
                            process: Some(&key.key),
                            item: Some(&IdWithQuality::default()),
                            peer: Some(peer),
                            ..Default::default()
                        },
                    )?);
                    self.selected_key = Some(key.key.clone());
                    self.peer = Some(peer.clone());
                    return None;
                }
                Choices::Names(names) => {
                    let mut content = form.kind.defaults()?;
                    let blank = IdWithQuality::default();
                    if let Some(key) = &self.selected_key {
                        content.process = Some(key);
                        content.peer = self.peer.as_ref();
                        content.item = Some(&blank);
                    }
                    let after = if replacing {
                        "确认替换"
                    } else {
                        "添加机制"
                    };
                    ui.weak(format!("{}后{after}。", names.title()));
                    let (edit, caption) = names.create(ui, store?, content)?;
                    (new.with(edit), caption)
                }
            }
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

fn menu(ui: &mut Ui, store: Option<&PrototypeStore>, replacing: bool) -> Option<&'static Form> {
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
                if ui.button(form.label).clicked() {
                    picked = Some(form);
                }
            }
        });
    }
    picked
}
