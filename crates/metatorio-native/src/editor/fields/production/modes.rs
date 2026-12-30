//! Filter the installed manifest, never the Cartesian product of its fields.
//! A filter is a query. Only a click on a result can stage a guarded edit.
use super::{Edit, PrototypeStore, Row, Rows, Trial, Ui, WARN};
use crate::{editor::catalog::show_results, project::matches_process};
use metatorio_core::Location;
use metatorio_core::{ProcessKey, Processes, process::FrozenProcess};
use metatorio_runtime::{SelectionEdit, editor::ProcessSite, factorio::processes::ProcessCatalog};
use metatorio_shell::app::{CatalogLabels, CatalogStamp};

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
    // Only one staged mode in a guarded editor. A location change in the
    // add dialog can change the environment without editing the World.
    site: Option<Inspection>,
}

struct Inspection {
    location: Option<Location>,
    revision: u64,
    site: Result<ProcessSite, String>,
}

#[derive(Clone, Copy)]
pub(in crate::editor) enum ModeTarget<'a> {
    Edit(Row<'a>),
    New {
        location: Option<&'a Location>,
        confirm: &'static str,
    },
}

fn caption(mode: &FrozenProcess) -> String {
    let machine = mode.machine();
    let mut text = mode.caption();
    if let Some(tile) = mode.required_tile() {
        text.push_str(" · ");
        text.push_str(tile);
    }
    format!("{text} · {} · {}", machine.id, machine.quality)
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

fn operating_point(ui: &mut Ui, mode: &FrozenProcess, site: &Result<ProcessSite, String>) {
    use crate::solution::{label, unit};

    match site {
        Ok(site) => {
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
        }
        Err(error) => {
            ui.colored_label(WARN, error);
        }
    }
    ui.collapsing("候选工艺 · 每台流量", |ui| {
        ui.weak("额定净流量");
        for (flow, rate) in mode.net() {
            ui.label(format!("{}  {rate:+} {}", label(flow), unit(flow)));
        }
        for (flow, input, output) in mode.returns() {
            ui.label(format!(
                "{}  输入 {} {} · 返还 {} {}",
                label(flow),
                -input,
                unit(flow),
                output,
                unit(flow)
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
        let query = self.search.trim().to_lowercase();
        // A late language table may add hits. Preserve an explicit choice
        // if it still matches; never silently select a new result.
        if changed
            || self
                .staged
                .as_ref()
                .is_some_and(|key| !matches_process(key, key.get(store).ok(), labels, &query))
        {
            self.staged = None;
        }
        let rows = self.matches.get_or_insert_with(Vec::new);
        rows.clear();
        let candidates = self.filters.matching(store.projection::<ProcessCatalog>());
        if query.is_empty() {
            rows.extend(candidates);
        } else {
            let modes = Processes::active(store);
            let mut search = metatorio_runtime::factorio::processes::ProcessSearch::words(
                labels.map(|l| l.names.as_ref()),
                &query,
            );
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
    ) -> Option<Edit> {
        let (location, current) = match target {
            ModeTarget::Edit(row) => {
                let m = row.local()?;
                let key = m.process?;
                if let Err(error) = key.check(store, m.machine?) {
                    ui.colored_label(WARN, error);
                }
                (row.location, Some(key))
            }
            ModeTarget::New { location, .. } => (location, None),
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
            ui.strong(caption(mode));
            details(ui, key, mode);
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
                site: rows.process_site(store, mode, location),
            });
            operating_point(ui, mode, &current_site.site);
            let select = || Edit::Select(SelectionEdit::Process(key.clone()));
            match target {
                ModeTarget::Edit(row) => {
                    let changed = current != Some(key) || mode.machine() != row.local()?.machine?;
                    if let Some(edit) = self.trial.apply(ui, store, rows, row, changed, select) {
                        return Some(edit);
                    }
                }
                ModeTarget::New { confirm, .. } => {
                    if ui.button(confirm).clicked() {
                        return Some(select());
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
                let label = caption(mode);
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
                    self.site = None;
                    self.trial.0 = None;
                }
            },
        );
        None
    }
}
