//! Planning stores a conjunction of author keys per provider. The sparse
//! catalog offsets used by the picker never leave the guarded settings form.
use super::{Field, Filters, ProcessMenu, PrototypeStore, Ui};
use crate::editor::WARN;
use egui::Button;
use metatorio_runtime::ProcessFilter;
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::editor) struct PlanningFilters(Option<Draft>);

struct Draft {
    groups: BTreeMap<usize, Group>,
    unavailable: Vec<usize>,
    changed: bool,
}

struct Group {
    filters: Filters,
    count: usize,
}

impl Group {
    fn refresh(&mut self, menu: &ProcessMenu) {
        // The same intersection as the manual picker. Only rescan on change
        // and don't retain all matching operating points in a settings form.
        let mut rows = Vec::new();
        self.filters.matching(menu, 0, &mut rows);
        self.count = rows.len();
    }

    fn restore(&mut self, menu: &ProcessMenu, saved: &ProcessFilter) -> bool {
        let mut found = 0;
        for field in &mut self.filters.fields {
            let axis = &menu.axes[field.axis];
            if let Some(value) = saved.facets.get(&axis.key) {
                field.selection = axis
                    .choices
                    .iter()
                    .position(|c| c.value.as_ref() == Some(value));
                found += usize::from(field.selection.is_some());
            }
        }
        if found != saved.facets.len() {
            // Never turn a missing key into a less restrictive policy.
            for field in &mut self.filters.fields {
                field.selection = None;
            }
            return false;
        }
        self.refresh(menu);
        true
    }
}

impl Draft {
    fn new(menu: &ProcessMenu, saved: &[ProcessFilter]) -> Self {
        // A planner restriction addresses a provider, not an independent
        // version of it. Ambiguous installations cannot accept a restriction.
        let mut providers = BTreeMap::new();
        for (i, source) in menu.sources.iter().enumerate() {
            providers
                .entry(source.provider.as_str())
                .and_modify(|s| *s = None)
                .or_insert(Some(i));
        }
        let mut groups = BTreeMap::new();
        for (axis, a) in menu.axes.iter().enumerate() {
            let Some(i) = a.source else { continue };
            let s = &menu.sources[i];
            if providers[s.provider.as_str()].is_none() {
                continue;
            }
            let group = groups.entry(i).or_insert_with(|| Group {
                filters: Filters {
                    source: Some(i),
                    fields: vec![],
                    last: None,
                },
                count: s.rows.len(),
            });
            group.filters.fields.push(Field {
                axis,
                selection: None,
            });
        }
        let mut unavailable = vec![];
        for (index, filter) in saved.iter().enumerate() {
            let restored = providers
                .get(filter.provider.as_str())
                .copied()
                .flatten()
                .filter(|&i| menu.sources[i].revision == filter.revision)
                .and_then(|i| groups.get_mut(&i))
                .is_some_and(|group| group.restore(menu, filter));
            if !restored {
                unavailable.push(index);
            }
        }
        Self {
            groups,
            unavailable,
            changed: false,
        }
    }

    fn selection(&self, menu: &ProcessMenu) -> Vec<ProcessFilter> {
        self.groups
            .iter()
            .filter_map(|(&i, group)| {
                let source = &menu.sources[i];
                let facets: BTreeMap<_, _> = group
                    .filters
                    .fields
                    .iter()
                    .filter_map(|field| {
                        let axis = &menu.axes[field.axis];
                        let value = axis.choices[field.selection?]
                            .value
                            .as_ref()
                            .expect("author parameter");
                        Some((axis.key.clone(), value.clone()))
                    })
                    .collect();
                (!facets.is_empty()).then(|| ProcessFilter {
                    provider: source.provider.clone(),
                    revision: source.revision,
                    facets,
                })
            })
            .collect()
    }
}

fn saved_rule(ui: &mut Ui, rule: &ProcessFilter) {
    ui.strong(format!("{} @{}", rule.provider, rule.revision));
    for (key, value) in &rule.facets {
        ui.label(format!("{key} = {value}"));
    }
}

impl PlanningFilters {
    pub(in crate::editor) fn dirty(&self) -> bool {
        self.0.as_ref().is_some_and(|d| d.changed)
    }

    pub(in crate::editor) fn show(
        &mut self,
        ui: &mut Ui,
        store: Option<&PrototypeStore>,
        saved: &[ProcessFilter],
    ) -> Option<Vec<ProcessFilter>> {
        ui.label("只限制自动规划新增的工作点，不影响手动选择或明确保留的行。");
        ui.weak("同一来源须同时满足所选条件。选「全部」表示不限。匹配数未筛选科技和地点。");
        let mut apply = false;
        let clear = ui
            .horizontal_wrapped(|ui| {
                if store.is_some() {
                    let ready = self.0.as_ref().is_some_and(|d| {
                        d.changed
                            && d.unavailable.is_empty()
                            && d.groups.values().all(|g| g.count > 0)
                    });
                    apply = ui.add_enabled(ready, Button::new("应用限制")).clicked();
                    if ui
                        .add_enabled(self.dirty(), Button::new("取消限制修改"))
                        .clicked()
                    {
                        self.0 = None;
                    }
                }
                !saved.is_empty()
                    && ui
                        .add_enabled(!self.dirty(), Button::new("清空全部限制"))
                        .clicked()
            })
            .inner;
        if clear {
            return Some(vec![]);
        }
        let Some(store) = store else {
            for rule in saved {
                saved_rule(ui, rule);
            }
            return None;
        };
        let menu = store.projection::<ProcessMenu>();
        let draft = self.0.get_or_insert_with(|| Draft::new(menu, saved));
        if apply {
            return Some(draft.selection(menu));
        }
        if !draft.unavailable.is_empty() {
            ui.colored_label(
                WARN,
                "以下来源、版本或参数已失效。请恢复对应扩展，或明确移除后重新选择。",
            );
            for &i in &draft.unavailable {
                saved_rule(ui, &saved[i]);
            }
            if ui.button("移除失效限制").clicked() {
                draft.unavailable.clear();
                draft.changed = true;
            }
        }
        if draft.groups.is_empty() {
            ui.weak("当前没有可限制的工作点参数。");
        }
        for (&i, group) in &mut draft.groups {
            let source = &menu.sources[i];
            ui.separator();
            ui.strong(format!("{} @{}", source.provider, source.revision));
            if group.filters.show_fields(ui, menu, None) {
                group.refresh(menu);
                draft.changed = true;
            }
            if group.count == 0 {
                ui.colored_label(WARN, "没有同时满足这些条件的工作点。");
            } else {
                ui.weak(format!("匹配 {} 个工作点", group.count));
            }
        }
        None
    }
}
