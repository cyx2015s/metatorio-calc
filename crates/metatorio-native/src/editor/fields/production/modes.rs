//! A provider owns the entire mode, including equipment and grade.
//! Query by human caption or opaque identity, commit only a typed key.
use super::{Edit, PrototypeStore, Row, Rows, Trial, Ui, WARN};
use crate::editor::catalog::show_results;
use metatorio_core::{ProcessKey, Processes, process::FrozenProcess};

pub(super) struct Modes {
    chosen: ProcessKey,
    search: String,
    matches: Option<Vec<usize>>,
}

fn caption(mode: &FrozenProcess) -> String {
    let machine = mode.machine();
    let site = mode.intake().map_or("", |i| i.tile.as_str());
    [mode.title(), site, &machine.id, &machine.quality]
        .into_iter()
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

impl Modes {
    pub(super) fn new(key: &ProcessKey) -> Self {
        Self {
            chosen: key.clone(),
            search: String::new(),
            matches: None,
        }
    }

    fn refresh(&mut self, store: &PrototypeStore) -> bool {
        if self.matches.is_some() {
            return false;
        }
        let query = self.search.trim().to_lowercase();
        let contains = |s: &str| s.contains(&query) || s.to_lowercase().contains(&query);
        self.matches = Some(
            Processes::modes(store)
                .enumerate()
                .filter_map(|(i, (key, mode))| {
                    let machine = mode.machine();
                    (query.is_empty()
                        || contains(mode.title())
                        || contains(&machine.id)
                        || contains(&machine.quality)
                        || mode.intake().is_some_and(|i| contains(&i.tile))
                        || contains(&key.provider)
                        || contains(&key.id))
                    .then_some(i)
                })
                .collect(),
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
        let changed = match self.chosen.get(store) {
            Ok(mode) => {
                ui.strong(caption(mode));
                ui.weak(self.chosen.to_string());
                self.chosen != *m.process? || mode.machine() != m.machine?
            }
            Err(error) => {
                ui.colored_label(WARN, error);
                false
            }
        };
        if let Some(edit) = trial.apply(ui, store, rows, row, changed, || {
            Edit::SetProcess(self.chosen.clone())
        }) {
            return Some(edit);
        }
        if ui
            .add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("搜索生产方式、设备、地格或扩展"),
            )
            .changed()
        {
            self.matches = None;
        }
        let reset = self.refresh(store);
        // This frame's store and the cached ascending offsets are bound
        // by the draft's context generation. Never persist these offsets.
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
                    .selected(&self.chosen == key)
                    .truncate();
                if ui
                    .add_sized([ui.available_width(), 25.], button)
                    .on_hover_text(format!("{label}\n{key}"))
                    .clicked()
                {
                    self.chosen.clone_from(key);
                    trial.0 = None;
                }
            },
        );
        None
    }
}
