//! How an implicit quality floor is shared. Both live components and
//! detached planner drafts obey this rule. Read the six relevant fields
//! only. Inherited lists (notably module templates) are evaluated once.
use super::*;
use crate::settings::SettingField;

pub(in crate::state) trait Layer {
    fn own<F: SettingField>(&self) -> Option<&F::Value>;
}

impl Layer for ProjectDocument {
    fn own<F: SettingField>(&self) -> Option<&F::Value> {
        Some(F::DEFINITION.project(self))
    }
}

impl Layer for crate::LocalSettings {
    fn own<F: SettingField>(&self) -> Option<&F::Value> {
        self.value::<F>()
    }
}

#[derive(Clone, Copy, Default)]
struct Levels {
    all: bool,
    limit: usize,
    major: usize,
    machines: usize,
    modules: usize,
    towers: usize,
}

impl Levels {
    fn overlay(self, order: &[String], layer: &impl Layer) -> Self {
        let highest = |list: &Vec<IdWithQuality>| {
            list.iter()
                .map(|id| level(order, &id.quality))
                .max()
                .unwrap_or(0)
        };
        Self {
            all: layer
                .own::<fields::AllAccessible>()
                .copied()
                .unwrap_or(self.all),
            limit: layer.own::<fields::QualityLimit>().map_or(self.limit, |q| {
                q.as_deref().map_or(0, |name| level(order, name))
            }),
            major: layer
                .own::<fields::MajorQuality>()
                .map_or(self.major, |q| level(order, q)),
            machines: layer
                .own::<fields::MachinePreferences>()
                .map_or(self.machines, highest),
            modules: layer
                .own::<fields::EnumerateModules>()
                .map_or(self.modules, highest),
            towers: layer
                .own::<fields::EnumerateBeacons>()
                .map_or(self.towers, |plans| {
                    plans
                        .iter()
                        .flat_map(|b| b.module_config.quality_ids())
                        .map(|id| level(order, &id.quality))
                        .max()
                        .unwrap_or(0)
                }),
        }
    }

    fn increase(self, last: usize, rows: impl FnOnce() -> usize) -> usize {
        if self.all || self.limit >= last {
            return 0;
        }
        let selected = self
            .major
            .max(self.machines)
            .max(self.modules)
            .max(self.towers);
        let required = if selected == last {
            last
        } else {
            selected.max(rows())
        };
        if required > self.limit { required } else { 0 }
    }
}

pub(in crate::state) struct Scan<'a> {
    order: &'a [String],
    defaults: Levels,
    pub result: Increases,
}

impl<'a> Scan<'a> {
    pub(in crate::state) fn new(order: &'a [String], source: &impl Layer) -> Self {
        let defaults = Levels::default().overlay(order, source);
        Self {
            order,
            defaults,
            result: Increases {
                shared: defaults.increase(order.len().saturating_sub(1), || 0),
                local: Vec::new(),
            },
        }
    }

    pub(in crate::state) fn scope(
        &mut self,
        scope: AnalysisScope,
        layer: &impl Layer,
        rows: impl FnOnce() -> usize,
    ) {
        // Own(None) is an explicit local limit. All other local overrides
        // still contribute to the project when the limit is inherited.
        let local = layer.own::<fields::QualityLimit>().is_some();
        let last = self.order.len().saturating_sub(1);
        if !local && (self.defaults.limit == last || self.result.shared == last) {
            return;
        }
        let above = self
            .defaults
            .overlay(self.order, layer)
            .increase(last, rows);
        if above == 0 {
            return;
        }
        if local {
            self.result.local.push((scope, above));
        } else {
            self.result.shared = self.result.shared.max(above);
        }
    }
}
