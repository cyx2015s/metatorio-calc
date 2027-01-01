//! Lazy, virtualized prototype lookup for a single native editor.
//! Keep only World handles between frames, never a cloned catalog.
use egui::Ui;
use metatorio_data::store::{
    PrototypeGroup as Group, PrototypeId, PrototypeRecord, PrototypeStore,
};

pub(super) struct Search {
    pub group: Group,
    search: String,
    first: Option<PrototypeId>,
    matches: Option<Vec<PrototypeId>>,
}

impl Search {
    pub fn new(group: Group) -> Self {
        Self {
            group,
            search: String::new(),
            first: None,
            matches: None,
        }
    }
    // IDs include their owning World. Check the entire group, including
    // when a previous search returned no rows. A replacement context may
    // have the same names in the same order with different capabilities.
    pub fn bind(&mut self, store: &PrototypeStore) -> bool {
        let first = store.group(self.group).next().map(|record| record.id());
        if self.first != first {
            self.first = first;
            self.matches = None;
            return true;
        }
        false
    }

    fn refresh(
        &mut self,
        store: &PrototypeStore,
        include: impl Fn(PrototypeRecord<'_>) -> bool,
    ) -> bool {
        if self.matches.is_some() {
            return false;
        }
        let query = self.search.trim().to_lowercase();
        self.matches = Some(
            store
                .group(self.group)
                .filter(|&r| {
                    include(r) && (query.is_empty() || r.name.to_lowercase().contains(&query))
                })
                .map(|r| r.id())
                .collect(),
        );
        true
    }

    pub fn invalidate(&mut self) {
        self.matches = None;
    }
    pub fn input(&mut self, ui: &mut Ui) {
        if ui
            .add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("搜索原型名")
                    .desired_width(ui.available_width().min(260.)),
            )
            .changed()
        {
            self.matches = None;
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        include: impl Fn(PrototypeRecord<'_>) -> bool,
        mut draw: impl FnMut(&mut Ui, PrototypeRecord<'_>),
    ) {
        if self.first.is_none() {
            ui.weak("当前游戏数据不含这类原型。");
            return;
        }
        let reset = self.refresh(store, include);
        let rows = self.matches.as_deref().unwrap_or_default();
        show_results(ui, rows, reset, |ui, id| {
            if let Some(record) = store.record(id) {
                draw(ui, record);
            }
        });
    }
}

/// Catalog selections cache only addresses in a guarded snapshot. Both
/// prototype and provider choices can have thousands of off-screen rows.
pub(super) fn show_results<T: Copy>(
    ui: &mut Ui,
    rows: &[T],
    reset: bool,
    mut draw: impl FnMut(&mut Ui, T),
) {
    ui.weak(format!("匹配 {} 项", rows.len()));
    let mut scroll = egui::ScrollArea::vertical()
        .max_height(260.)
        .id_salt("choices");
    if reset {
        scroll = scroll.vertical_scroll_offset(0.);
    }
    scroll.show_rows(ui, 25., rows.len(), |ui, range| {
        for &address in &rows[range] {
            draw(ui, address);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn switching_data_invalidates_even_an_empty_search_and_identical_names() {
        let first = PrototypeStore::load(&json!({"recipe":{"same":{}}})).unwrap();
        let second = PrototypeStore::load(&json!({"recipe":{"same":{},"added":{}}})).unwrap();
        let mut picker = Search::new(Group::Recipe);
        picker.search = "added".into();
        picker.bind(&first);
        assert!(picker.refresh(&first, |_| true));
        assert!(picker.matches.as_ref().unwrap().is_empty());
        assert!(!picker.refresh(&first, |_| true));

        picker.bind(&second);
        assert!(picker.refresh(&second, |_| true));
        let rows = picker.matches.as_ref().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(second.record(rows[0]).unwrap().name, "added");
        assert!(first.record(rows[0]).is_none());

        picker.bind(&first);
        assert!(picker.refresh(&first, |_| true));
        assert!(picker.matches.as_ref().unwrap().is_empty());
    }
}
