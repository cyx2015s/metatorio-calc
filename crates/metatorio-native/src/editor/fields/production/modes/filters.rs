//! Only offsets into the catalog captured by the edit guard live in this
//! dialog. Labels may arrive after opening and never decide identity.
use super::{CatalogLabels, ProcessKey, PrototypeStore, Ui};
use egui::ComboBox;
use metatorio_runtime::editor::{ProcessMenu, ProcessMenuAxis, ProcessMenuChoice};

mod planning;
pub(in crate::editor) use planning::PlanningFilters;

// Constant author parameters still have a stable meaning in a saved planning
// policy. In a picker they cannot distinguish any two operating points.
fn distinguishes(menu: &ProcessMenu, axis: &ProcessMenuAxis) -> bool {
    axis.source.is_none_or(|i| {
        axis.choices
            .first()
            .is_some_and(|c| c.rows.len() < menu.sources[i].rows.len())
    })
}

/// Even two values within the same filter can legitimately share a name.
fn caption(code: &str, label: &str) -> String {
    if code.is_empty() || code == label {
        label.to_owned()
    } else if label.is_empty() {
        code.to_owned()
    } else {
        format!("{label} ({code})")
    }
}

fn option_label(
    axis: &ProcessMenuAxis,
    choice: &ProcessMenuChoice,
    labels: Option<&CatalogLabels>,
) -> String {
    let code = choice.value.as_deref().unwrap_or_default();
    if let Some(text) = &choice.text {
        return caption(code, text);
    }
    // Do not fall back from a tile to a same-named item or fluid.
    if let (Some(kind), Some(labels)) = (axis.catalog, labels)
        && let Some(label) = labels.names.get(&format!("{kind}/{code}"))
    {
        return caption(code, &metatorio_data::locale::plain_text(label));
    }
    code.to_owned()
}

struct Field {
    axis: usize,
    selection: Option<usize>,
}

impl Field {
    fn show(
        &mut self,
        ui: &mut Ui,
        menu: &ProcessMenu,
        source: Option<usize>,
        labels: Option<&CatalogLabels>,
    ) -> bool {
        let axis = &menu.axes[self.axis];
        let title = if axis.source.is_some() {
            format!("参数 · {}", caption(&axis.key, &axis.label))
        } else {
            axis.label.clone()
        };
        let current = self.selection.map_or_else(
            || "全部".to_owned(),
            |i| option_label(axis, &axis.choices[i], labels),
        );
        let old = self.selection;
        ComboBox::from_id_salt(("mode", source, self.axis))
            .width(ui.available_width())
            .truncate()
            .selected_text(format!("{title} · {current}"))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.selection, None, "全部");
                for (i, choice) in axis.choices.iter().enumerate() {
                    if axis.source.is_none()
                        && let Some(s) = source
                        && !choice
                            .rows
                            .iter()
                            .any(|r| menu.sources[s].rows.binary_search(r).is_ok())
                    {
                        continue;
                    }
                    ui.selectable_value(
                        &mut self.selection,
                        Some(i),
                        option_label(axis, choice, labels),
                    );
                }
            });
        old != self.selection
    }
}

pub(super) struct Filters {
    source: Option<usize>,
    fields: Vec<Field>,
    last: Option<usize>,
}

impl Filters {
    pub(super) fn new(store: &PrototypeStore, key: Option<&ProcessKey>) -> Self {
        let menu = store.projection::<ProcessMenu>();
        // Start with all alternatives from the installed source, not
        // just the current tuple. A removed key has no trusted source.
        let source = key.filter(|k| k.get(store).is_ok()).and_then(|k| {
            menu.sources
                .iter()
                .position(|s| s.provider == k.provider && s.revision == k.revision)
        });
        Self::at_source(menu, source)
    }

    fn at_source(menu: &ProcessMenu, source: Option<usize>) -> Self {
        let fields = menu
            .axes
            .iter()
            .enumerate()
            .filter(|(_, axis)| {
                (menu.sources.len() == 1 || axis.source.is_none() || axis.source == source)
                    && distinguishes(menu, axis)
            })
            .map(|(axis, _)| Field {
                axis,
                selection: None,
            })
            .collect();
        Self {
            source,
            fields,
            last: None,
        }
    }

    // All lists are sorted by the same catalog offset. Intersect in place:
    // no copies of names or modes and no new set allocation per search.
    pub(super) fn matching(&self, menu: &ProcessMenu, count: usize, rows: &mut Vec<usize>) {
        rows.clear();
        let source = self.source.map(|i| menu.sources[i].rows.as_slice());
        let picks = self.fields.iter().filter_map(|field| {
            Some(
                menu.axes[field.axis].choices[field.selection?]
                    .rows
                    .as_slice(),
            )
        });
        let mut lists = source.into_iter().chain(picks);
        let Some(first) = lists.next() else {
            rows.extend(0..count);
            return;
        };
        rows.extend_from_slice(first);
        for list in lists {
            let mut i = 0;
            rows.retain(|row| {
                while i < list.len() && list[i] < *row {
                    i += 1;
                }
                list.get(i) == Some(row)
            });
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        menu: &ProcessMenu,
        labels: Option<&CatalogLabels>,
    ) -> bool {
        let mut changed = false;
        if !menu.sources.is_empty() {
            let mut source = self.source;
            let label = source.map_or_else(
                || "全部来源".into(),
                |i| {
                    let s = &menu.sources[i];
                    format!("来源 · {} @{}", s.provider, s.revision)
                },
            );
            ComboBox::from_id_salt("mode-source")
                .width(ui.available_width())
                .truncate()
                .selected_text(label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut source, None, "全部来源");
                    for (i, s) in menu.sources.iter().enumerate() {
                        ui.selectable_value(
                            &mut source,
                            Some(i),
                            format!("{} @{}", s.provider, s.revision),
                        );
                    }
                });
            if source != self.source {
                *self = Self::at_source(menu, source);
                changed = true;
            }
            if source.is_none()
                && menu.sources.len() > 1
                && menu
                    .axes
                    .iter()
                    .any(|a| a.source.is_some() && distinguishes(menu, a))
            {
                ui.weak("选择来源后可按该版本的参数筛选。");
            }
        }
        self.show_fields(ui, menu, labels) || changed
    }

    fn show_fields(
        &mut self,
        ui: &mut Ui,
        menu: &ProcessMenu,
        labels: Option<&CatalogLabels>,
    ) -> bool {
        let mut changed = false;
        for (i, field) in self.fields.iter_mut().enumerate() {
            if field.show(ui, menu, self.source, labels) {
                self.last = field.selection.map(|_| i);
                changed = true;
            }
        }
        changed
    }

    pub(super) fn recover(&mut self, ui: &mut Ui) -> bool {
        let keep = self.last.is_some() && ui.button("仅保留最后选项").clicked();
        if keep || ui.button("清空本来源筛选").clicked() {
            for (i, field) in self.fields.iter_mut().enumerate() {
                if !keep || self.last != Some(i) {
                    field.selection = None;
                }
            }
            self.last = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests;
