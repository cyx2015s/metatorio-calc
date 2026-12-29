//! Filter the installed manifest, never the Cartesian product of its fields.
//! A filter is a query. Only a click on a result can stage a guarded edit.
use super::{Edit, PrototypeStore, Row, Rows, Trial, Ui, WARN};
use crate::{editor::catalog::show_results, project::matches_process};
use metatorio_core::{ProcessKey, Processes, process::FrozenProcess};
use metatorio_runtime::SelectionEdit;

mod filters;
use filters::{Filters, Source};

pub(super) struct Modes {
    filters: Filters,
    search: String,
    matches: Option<Vec<usize>>,
    staged: Option<ProcessKey>,
}

fn caption(mode: &FrozenProcess) -> String {
    let machine = mode.machine();
    let mut text = mode.caption();
    if let Some(site) = mode.intake() {
        text.push_str(" · ");
        text.push_str(&site.tile);
    }
    format!("{text} · {} · {}", machine.id, machine.quality)
}

fn details(ui: &mut Ui, key: &ProcessKey, mode: &FrozenProcess) {
    ui.weak(key.to_string());
    for f in mode.facets() {
        if f.label != f.key || f.text != f.value {
            ui.weak(format!("{} · {}", f.key, f.value));
        }
    }
}

fn operating_point(ui: &mut Ui, mode: &FrozenProcess) {
    use crate::solution::{label, unit};

    ui.collapsing("候选工艺 · 每台流量", |ui| {
        ui.weak("目录净流量，不含环境供暖。");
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
    pub(super) fn new(store: &PrototypeStore, key: &ProcessKey) -> Self {
        Self {
            filters: Filters::new(store, key.get(store).ok().map(|_| Source::from(key))),
            search: String::new(),
            matches: None,
            staged: None,
        }
    }

    fn refresh(&mut self, store: &PrototypeStore, changed: bool) -> bool {
        if !changed && self.matches.is_some() {
            return false;
        }
        self.staged = None;
        let query = self.search.trim().to_lowercase();
        let rows = self.matches.get_or_insert_with(Vec::new);
        rows.clear();
        rows.extend(
            Processes::modes(store)
                .enumerate()
                .filter_map(|(i, (key, mode))| {
                    (self.filters.matches(key, mode)
                        && (query.is_empty() || matches_process(key, Some(mode), &query)))
                    .then_some(i)
                }),
        );
        true
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        rows: Rows<'_>,
        row: Row<'_>,
        trial: &mut Trial,
    ) -> Option<Edit> {
        let m = row.local()?;
        let current = m.process?;
        if let Err(error) = current.check(store, m.machine?) {
            ui.colored_label(WARN, error);
        }

        let mut changed = self.filters.show(ui, store);
        changed |= ui
            .add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("搜索工艺、参数、设备、地格或来源"),
            )
            .changed();
        let mut reset = self.refresh(store, changed);
        if self.matches.as_ref().is_some_and(Vec::is_empty) {
            ui.weak("目录中没有符合条件的完整组合。");
            if self.filters.recover(ui) {
                self.search.clear();
                reset = self.refresh(store, true);
            }
        }
        if reset {
            trial.0 = None;
        }

        if let Some(key) = &self.staged {
            let mode = key.get(store).ok()?;
            ui.strong(caption(mode));
            details(ui, key, mode);
            operating_point(ui, mode);
            let changed = current != key || mode.machine() != m.machine?;
            if let Some(edit) = trial.apply(ui, store, rows, row, changed, || {
                Edit::Select(SelectionEdit::Process(key.clone()))
            }) {
                return Some(edit);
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
                    .selected(self.staged.as_ref().unwrap_or(current) == key)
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
                    trial.0 = None;
                }
            },
        );
        None
    }
}
