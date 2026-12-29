//! A provider revision owns its entire parameter vocabulary. Switching
//! source rebuilds the fields, so display labels never establish identity.
use super::{FrozenProcess, ProcessKey, Processes, PrototypeStore, Ui};
use egui::ComboBox;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Hash)]
pub(super) struct Source {
    provider: String,
    revision: u32,
}

impl From<&ProcessKey> for Source {
    fn from(key: &ProcessKey) -> Self {
        Self {
            provider: key.provider.clone(),
            revision: key.revision,
        }
    }
}

fn in_source(source: Option<&Source>, key: &ProcessKey) -> bool {
    source.is_none_or(|s| key.provider == s.provider && key.revision == s.revision)
}

#[derive(Hash)]
enum Axis {
    Machine,
    Quality,
    Tile,
    Parameter(String),
}

impl Axis {
    /// (opaque value, human text). An absent author parameter never
    /// satisfies a filter, even if the key names a built-in field.
    fn value<'a>(&self, m: &'a FrozenProcess) -> Option<(&'a str, &'a str)> {
        let device = m.machine();
        let id: &'a str = match self {
            Self::Machine => &device.id,
            Self::Quality => &device.quality,
            Self::Tile => match m.required_tile() {
                Some(tile) => tile,
                None => return Some(("", "无地格")),
            },
            Self::Parameter(key) => {
                let f = m.facets().iter().find(|f| f.key == *key)?;
                return Some((&f.value, &f.text));
            }
        };
        Some((id, id))
    }
}

/// Even two values within the same filter can legitimately share a name.
fn caption(code: &str, label: &str) -> String {
    if code.is_empty() || code == label {
        label.to_owned()
    } else {
        format!("{label} ({code})")
    }
}

struct Field {
    axis: Axis,
    title: String,
    selection: Option<(String, String)>,
}

impl Field {
    fn new(axis: Axis, title: impl Into<String>) -> Self {
        Self {
            axis,
            title: title.into(),
            selection: None,
        }
    }

    fn matches(&self, mode: &FrozenProcess) -> bool {
        self.selection.as_ref().is_none_or(|(code, _)| {
            self.axis
                .value(mode)
                .is_some_and(|(value, _)| value == code)
        })
    }

    fn show(&mut self, ui: &mut Ui, store: &PrototypeStore, source: Option<&Source>) -> bool {
        let mut changed = false;
        let current = self.selection.as_ref().map_or("全部", |(_, s)| s.as_str());
        ComboBox::from_id_salt(("mode", source, &self.axis))
            .width(ui.available_width())
            .truncate()
            .selected_text(format!("{} · {current}", self.title))
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(self.selection.is_none(), "全部")
                    .clicked()
                {
                    self.selection = None;
                    changed = true;
                }
                // Only an open popup needs its vocabulary. Borrow the
                // distinct options from the catalog; clone just the pick.
                let mut choices = BTreeMap::new();
                for (key, mode) in Processes::modes(store) {
                    if in_source(source, key)
                        && let Some((value, text)) = self.axis.value(mode)
                    {
                        choices.insert(value, text);
                    }
                }
                for (value, text) in choices {
                    let active = self.selection.as_ref().is_some_and(|(v, _)| v == value);
                    let name = caption(value, text);
                    if ui.selectable_label(active, &name).clicked() {
                        self.selection = Some((value.to_owned(), name));
                        changed = true;
                    }
                }
            });
        changed
    }
}

pub(super) struct Filters {
    source: Option<Source>,
    fields: Vec<Field>,
    last: Option<usize>,
}

impl Filters {
    pub(super) fn new(store: &PrototypeStore, source: Option<Source>) -> Self {
        let mut fields = vec![
            Field::new(Axis::Machine, "设备"),
            Field::new(Axis::Quality, "品质"),
        ];
        let mut params = BTreeMap::new();
        let mut tiles = false;
        for (key, mode) in Processes::modes(store) {
            if !in_source(source.as_ref(), key) {
                continue;
            }
            tiles |= mode.required_tile().is_some();
            if source.is_some() {
                for f in mode.facets() {
                    params.insert(&f.key, &f.label);
                }
            }
        }
        if tiles {
            fields.push(Field::new(Axis::Tile, "地格"));
        }
        for (key, label) in params {
            fields.push(Field::new(
                Axis::Parameter(key.clone()),
                format!("参数 · {}", caption(key, label)),
            ));
        }
        Self {
            source,
            fields,
            last: None,
        }
    }

    pub(super) fn matches(&self, key: &ProcessKey, mode: &FrozenProcess) -> bool {
        in_source(self.source.as_ref(), key) && self.fields.iter().all(|f| f.matches(mode))
    }

    pub(super) fn show(&mut self, ui: &mut Ui, store: &PrototypeStore) -> bool {
        let mut change = None;
        let label = self.source.as_ref().map_or_else(
            || "全部来源".into(),
            |s| format!("来源 · {} @{}", s.provider, s.revision),
        );
        ComboBox::from_id_salt("mode-source")
            .width(ui.available_width())
            .truncate()
            .selected_text(label)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(self.source.is_none(), "全部来源")
                    .clicked()
                {
                    change = Some(None);
                }
                let mut sources = BTreeSet::new();
                for (key, _) in Processes::modes(store) {
                    sources.insert((key.provider.as_str(), key.revision));
                }
                for (provider, revision) in sources {
                    let active = self
                        .source
                        .as_ref()
                        .is_some_and(|s| s.provider == provider && s.revision == revision);
                    if ui
                        .selectable_label(active, format!("{provider} @{revision}"))
                        .clicked()
                    {
                        change = Some(Some(Source {
                            provider: provider.to_owned(),
                            revision,
                        }));
                    }
                }
            });
        let mut changed = change.is_some();
        if let Some(source) = change {
            *self = Self::new(store, source);
        }
        if self.source.is_none() {
            ui.weak("选择来源后可按该版本的参数筛选。");
        }
        for (i, field) in self.fields.iter_mut().enumerate() {
            if field.show(ui, store, self.source.as_ref()) {
                self.last = field.selection.as_ref().map(|_| i);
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
