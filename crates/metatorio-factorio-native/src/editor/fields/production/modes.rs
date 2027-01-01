//! Filter the installed manifest, never the Cartesian product of its fields.
//! A filter is a query. Only a click on a result can stage a guarded edit.
use super::{Edit, PrototypeStore, Row, Rows, Trial, Ui, WARN};
use crate::{editor::catalog::show_results, project::site_name};
use metatorio_core::{
    Location, ProcessKey, Processes, expand::AddressedPreview, process::FrozenProcess,
};
use metatorio_factorio_catalog::preset::SelectionEdit;
use metatorio_factorio_catalog::processes::ProcessCatalog;
use metatorio_factorio_host::app::{CatalogLabels, CatalogStamp};
use metatorio_factorio_project::editor::ProcessSite;

mod filters;
use filters::Filters;
pub(in crate::editor) use filters::PlanningFilters;

pub(in crate::editor) struct Modes {
    trial: Trial,
    filters: Filters,
    search: String,
    language: Option<CatalogStamp>,
    matches: Option<Vec<usize>>,
    staged: Option<ProcessKey>,
    tile: Option<String>,
    // Only one staged mode in a guarded editor. A location change in the
    // add dialog can change the environment without editing the World.
    site: Option<Inspection>,
}

struct Inspection {
    location: Option<Location>,
    revision: u64,
    site: Result<(ProcessSite, AddressedPreview), String>,
}

#[derive(Clone, Copy)]
pub(in crate::editor) enum ModeTarget<'a> {
    Edit(Row<'a>, Option<&'a Location>),
    New {
        location: Option<&'a Location>,
        confirm: &'static str,
    },
}

fn caption(store: &PrototypeStore, mode: &FrozenProcess) -> String {
    let mut text = mode.caption();
    if let Some(tile) = mode.required_tile() {
        text.push_str(" · ");
        text.push_str(tile);
    }
    if let Some(at) = mode.required_site() {
        text.push_str(&format!(" · 限定地点 {}", site_name(store, at)));
    }
    if let Some(machine) = mode.machine() {
        text.push_str(&format!(" · {} · {}", machine.id, machine.quality));
    }
    text
}

fn details(ui: &mut Ui, key: &ProcessKey, mode: &FrozenProcess) {
    ui.weak(key.to_string());
    if let Some(research) = mode.required_technology() {
        ui.weak(format!("自动发现需要科技 {research}"));
    }
    for f in mode.facets() {
        if f.label != f.key || f.text != f.value {
            ui.weak(format!("{} · {}", f.key, f.value));
        }
    }
}

fn operating_point(
    ui: &mut Ui,
    store: &PrototypeStore,
    site: &Result<(ProcessSite, AddressedPreview), String>,
) {
    use crate::{project::resource_name, solution::unit};

    let (site, rated) = match site {
        Ok(pair) => pair,
        Err(error) => {
            ui.colored_label(WARN, error);
            return;
        }
    };
    if let Some(tile) = &site.missing_tile {
        ui.colored_label(WARN, format!("此地点缺少地格 {tile}。"));
    }
    if !site.machine_allowed {
        ui.colored_label(WARN, "此地点不满足设备的建造条件。");
    }
    if site.missing_tile.is_some() || !site.machine_allowed {
        ui.weak(if site.ignore_surface_conditions {
            "自动规划已放宽地表条件。"
        } else {
            "手工可试算，自动规划不会在此新增这个工作点。"
        });
    }
    if site.heating_watts > 0. {
        ui.label(format!("每台还需供暖 {} W", site.heating_watts));
    }
    ui.collapsing("候选工艺 · 每台流量", |ui| {
        ui.weak("额定净流量");
        for (port, rate) in &rated.net {
            ui.label(format!(
                "{}  {rate:+} {}",
                resource_name(Some(store), port),
                unit(&port.flow)
            ));
        }
        for (port, input, output) in &rated.returns {
            let unit = unit(&port.flow);
            ui.label(format!(
                "{}  输入 {} {unit} · 返还 {output} {unit}",
                resource_name(Some(store), port),
                -input
            ));
        }
    });
}

impl Modes {
    pub(in crate::editor) fn new(store: &PrototypeStore, key: Option<&ProcessKey>) -> Self {
        Self {
            trial: Trial::default(),
            filters: Filters::new(store, key),
            search: String::new(),
            language: None,
            matches: None,
            staged: None,
            tile: None,
            site: None,
        }
    }

    fn refresh(
        &mut self,
        store: &PrototypeStore,
        changed: bool,
        labels: Option<&CatalogLabels>,
    ) -> bool {
        let stamp = labels.map(|l| l.stamp);
        let relabel = self.language != stamp && !self.search.trim().is_empty();
        self.language = stamp;
        if !changed && !relabel && self.matches.is_some() {
            return false;
        }
        let modes = Processes::active(store);
        let mut search = metatorio_factorio_project::editor::ProcessSearch::words(
            store,
            labels.map(|l| l.names.as_ref()),
            &self.search,
        );
        // A late language table may add hits. Preserve an explicit choice
        // if it still matches; never silently select a new result.
        if changed
            || self
                .staged
                .as_ref()
                .is_some_and(|key| !search.matches(key, modes.by_key(key)))
        {
            self.staged = None;
        }
        let rows = self.matches.get_or_insert_with(Vec::new);
        rows.clear();
        let candidates = self.filters.matching(store.projection::<ProcessCatalog>());
        if search.is_empty() {
            rows.extend(candidates);
        } else {
            rows.extend(candidates.filter(|&i| {
                modes
                    .at(i)
                    .is_some_and(|(key, mode)| search.matches(key, Some(mode)))
            }));
        }
        true
    }

    /// A new configuration has no prior machine to reconcile. Both paths stage the
    /// same complete, installed key and expose the same physical preview.
    pub(in crate::editor) fn show(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        rows: Rows<'_>,
        target: ModeTarget<'_>,
        labels: Option<&CatalogLabels>,
    ) -> Option<(Edit, Option<Location>)> {
        let (location, original, current) = match target {
            ModeTarget::Edit(row, location) => {
                let m = row.content;
                let key = m.process?;
                let home = rows.factory_environment().default_location();
                if let Err(error) = key.get(store).and_then(|mode| {
                    mode.bind_tile(store, m.tile.map(String::as_str))?;
                    mode.check_instance(row.location.or(home.as_ref()), m.machine, m.item, m.peer)
                }) {
                    ui.colored_label(WARN, error);
                }
                (location, row.location, Some(key))
            }
            ModeTarget::New { location, .. } => (location, location, None),
        };

        let mut changed = self
            .filters
            .show(ui, store.projection::<ProcessCatalog>(), labels);
        changed |= ui
            .add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("搜索工艺、参数、设备、地格、物料或来源"),
            )
            .changed();
        let mut reset = self.refresh(store, changed, labels);
        if self.matches.as_ref().is_some_and(Vec::is_empty) {
            ui.weak("目录中没有符合条件的完整组合。");
            if self.filters.recover(ui) {
                self.search.clear();
                reset = self.refresh(store, true, labels);
            }
        }
        if reset {
            self.trial.0 = None;
        }

        if let Some(key) = &self.staged {
            let mode = key.get(store).ok()?;
            ui.strong(caption(store, mode));
            details(ui, key, mode);
            if mode.needs_tile() {
                let selected = self.tile.clone();
                let products = store.projection::<metatorio_core::process::TileProducts>();
                egui::ComboBox::from_id_salt("process-tile")
                    .selected_text(self.tile.as_deref().unwrap_or("选择抽取地格"))
                    .show_ui(ui, |ui| {
                        for (tile, flow) in products.all() {
                            let fluid = &flow
                                .get::<metatorio_core::dual_var::role::Fluid>()
                                .expect("bound tile fluid")
                                .name;
                            if ui
                                .selectable_label(
                                    self.tile.as_deref() == Some(tile),
                                    format!("{tile} → {fluid}"),
                                )
                                .clicked()
                            {
                                self.tile = Some(tile.to_owned());
                            }
                        }
                    });
                if self.tile != selected {
                    self.site = None;
                    self.trial.0 = None;
                }
            }
            // The stored address stays relative if the current default
            // already satisfies the declaration. Otherwise move atomically.
            let home = rows.factory_environment().default_location();
            let location = mode
                .required_site()
                .filter(|at| Some(*at) != location.or(home.as_ref()))
                .or(location);
            let moved = location.filter(|at| Some(*at) != original);
            let host = location.or(home.as_ref());
            if let Some(at) = moved {
                ui.colored_label(WARN, format!("安装地点将改为 {}。", site_name(store, at)));
            }
            let previous = match target {
                ModeTarget::Edit(row, _) => row.content.peer,
                ModeTarget::New { .. } => None,
            };
            let valid = if let (Some(route), Some(peer)) = (mode.route(), mode.draft_peer(previous))
            {
                if route.fixed.is_some() {
                    ui.label(format!("对端 · {}", site_name(store, peer)));
                }
                if let ModeTarget::Edit(row, _) = target
                    && row.content.item.is_none()
                {
                    ui.weak("请通过更换整行同时选择物品。");
                    false
                } else if let Err(error) = mode
                    .check_site(host)
                    .and_then(|_| route.check_pair(host.ok_or("请先选择安装地点")?, peer))
                {
                    ui.colored_label(WARN, error);
                    false
                } else {
                    true
                }
            } else {
                let revision = rows.inputs_version().max(rows.planning_version());
                if self
                    .site
                    .as_ref()
                    .is_some_and(|i| i.location.as_ref() != location || i.revision != revision)
                {
                    self.site = None;
                }
                let current_site = self.site.get_or_insert_with(|| Inspection {
                    location: location.cloned(),
                    revision,
                    site: rows
                        .process_site(store, mode, self.tile.as_ref(), location)
                        .and_then(|site| {
                            let rated = mode.rated_on(store, host, self.tile.as_deref())?;
                            Ok((site, rated))
                        }),
                });
                operating_point(ui, store, &current_site.site);
                current_site.site.is_ok()
            };
            let select = || {
                Edit::Select(SelectionEdit::Process(
                    metatorio_core::process::ProcessPick {
                        key: key.clone(),
                        tile: self.tile.clone(),
                    },
                ))
            };
            match target {
                ModeTarget::Edit(row, _) if moved.is_none() => {
                    let changed = current != Some(key)
                        || mode.machine() != row.content.machine
                        || self.tile.as_ref() != row.content.tile;
                    if let Some(edit) =
                        self.trial
                            .apply(ui, store, rows, row, valid && changed, select)
                    {
                        return Some((edit, None));
                    }
                }
                _ => {
                    let confirm = match target {
                        ModeTarget::Edit(row, _) => {
                            if row.content.peer.is_some() && mode.route().is_none() {
                                ui.colored_label(WARN, "将清空运输物品和对端。");
                            }
                            "确认更换并移动"
                        }
                        ModeTarget::New { .. } if mode.route().is_some() => "选择运送物品",
                        ModeTarget::New { confirm, .. } => confirm,
                    };
                    if ui.add_enabled(valid, egui::Button::new(confirm)).clicked() {
                        return Some((select(), moved.cloned()));
                    }
                }
            }
        }

        // These ascending offsets are local to this draft's guarded catalog.
        // Resolve labels lazily for just the visible window.
        let mut modes = Processes::modes(store);
        let mut cursor = 0;
        show_results(
            ui,
            self.matches.as_deref().unwrap_or_default(),
            reset,
            |ui, i| {
                let Some((key, mode)) = modes.nth(i - cursor) else {
                    return;
                };
                cursor = i + 1;
                let label = caption(store, mode);
                let button = egui::Button::new(&label)
                    .selected(self.staged.as_ref().or(current) == Some(key))
                    .truncate();
                if ui
                    .add_sized([ui.available_width(), 25.], button)
                    .on_hover_ui(|ui| {
                        ui.label(label);
                        details(ui, key, mode);
                    })
                    .clicked()
                {
                    self.staged = Some(key.clone());
                    self.tile = if mode.needs_tile() {
                        let mut search = metatorio_factorio_project::editor::ProcessSearch::words(
                            store,
                            labels.map(|l| l.names.as_ref()),
                            &self.search,
                        );
                        search
                            .unique_tile(key, mode)
                            .map(str::to_owned)
                            .or_else(|| match target {
                                ModeTarget::Edit(row, _) => row
                                    .content
                                    .tile
                                    .filter(|t| mode.bind_tile(store, Some(t)).is_ok())
                                    .cloned(),
                                _ => None,
                            })
                    } else {
                        None
                    };
                    self.site = None;
                    self.trial.0 = None;
                }
            },
        );
        None
    }
}
