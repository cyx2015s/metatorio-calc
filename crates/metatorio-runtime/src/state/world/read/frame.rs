//! Bind each column once. A numerical job reads only enabled configurations.
//! A plan or inspection also needs disabled configurations (including explicit
//! exclusions); both operate on the same ordered components.
use super::*;
use crate::{
    analysis::PlanColumn,
    document::{FrozenRows, MechanicRows, ProductionEntry},
    solve::{FactoryFrame, ProductionFrame, Requirements},
};
use std::sync::Arc;

impl ReadRow<'_> {
    pub(in crate::state::world) fn factory_entry(self) -> ProductionEntry {
        let mechanic = match self.content {
            ReadContent::Local(c) => PlanColumn::Local {
                location: self.location.cloned(),
                activity: c.to_activity().expect("committed local activity"),
            },
            ReadContent::Cargo(transport, item, platform) => PlanColumn::Cargo(
                metatorio_core::OrbitalLink {
                    ground: self.location.expect("committed cargo location"),
                    platform,
                }
                .ship(transport, item.clone()),
            ),
        };
        ProductionEntry {
            id: self.id,
            enabled: self.enabled,
            mechanic,
        }
    }
}

/// A bounded IPC read must never publish a partial buffer into this cache.
pub(in crate::state::world) fn freeze_rows(
    world: &World,
    owner: Entity,
    active_only: bool,
) -> MechanicRows<ProductionEntry> {
    part::<FrozenRows<ProductionEntry>>(world, owner).view(active_only, || {
        let order = order::<MechanicId>(world, owner);
        let reader = row_reader(world);
        if active_only {
            // Count first to avoid allocating space for disabled configurations.
            // The cheap mask check comes before binding their physical roles.
            let enabled = world.reader::<Enabled>();
            let active = || {
                order
                    .iter()
                    .copied()
                    .filter(|&e| enabled(e).expect("row state").0)
            };
            let count = active().count();
            if count < order.len() {
                let mut rows = Vec::with_capacity(count);
                rows.extend(active().map(reader).map(ReadRow::factory_entry));
                return (rows, false);
            }
        }
        let mut all_enabled = true;
        let values = order
            .iter()
            .copied()
            .map(reader)
            .map(|row| {
                all_enabled &= row.enabled;
                row.factory_entry()
            })
            .collect();
        (values, all_enabled)
    })
}

impl ReadScope<'_> {
    fn freeze(self, active_only: bool) -> FactoryFrame {
        let requirements = Requirements {
            targets: materialize(self.w, self.id),
            target_expressions: materialize(self.w, self.id),
            external_inputs: materialize(self.w, self.id),
            budgets: self.budgets().to_vec(),
        };
        ProductionFrame {
            id: self.key(),
            environment: self.factory_environment().clone(),
            discover_sites: self.discover_sites(),
            retained: Default::default(),
            mechanics: freeze_rows(self.w, self.id, active_only),
            requirements: Arc::new(requirements),
            strict_source: self.strict_source(),
            strict_sink: self.strict_sink(),
        }
    }

    /// Freeze this table for planning, analysis or a physical consumer.
    pub fn factory_frame(self) -> FactoryFrame {
        self.freeze(false)
    }

    pub(crate) fn numerical_factory(self, store: &PrototypeStore) -> FactoryFrame {
        let mut frame = self.freeze(true);
        if self.len() != frame.mechanics.len() {
            // A disabled row establishes a site, but has no physical column.
            let enabled = self.w.reader::<Enabled>();
            for site in self.row_sites(store, |id| !enabled(id).expect("row state").0) {
                if !frame.retained.contains(site) {
                    frame.retained.insert(site.clone());
                }
            }
        }
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const P: ProjectId = ProjectId(1);
    const F: FactoryId = FactoryId(2);
    const U: FactoryId = FactoryId(3);

    fn scopes(enabled: bool) -> ReadSnapshot {
        RuntimeState::new(serde_json::from_value(json!({"projects":[{
            "id": P,
            "factories":[{"id":2,"mechanics":[
                {"id":4,"enabled":true,"mechanic":{"type":"boiler","output_temperature":100}},
                {"id":5,"enabled":enabled,"mechanic":{"type":"boiler","output_temperature":500}}
            ]}],
            "universes":[{"id":3,"mechanics":[
                {"id":6,"enabled":true,"mechanic":{"type":"local","location":{"kind":"space"},"mechanic":{"type":"boiler"}}},
                {"id":7,"enabled":enabled,"mechanic":{"type":"orbital-drop","location":{"kind":"planet","name":"remote"}}}
            ]}]
        }]})).unwrap()).unwrap().read_snapshot()
    }

    #[test]
    fn export_and_calculation_share_all_enabled_rows_in_either_order() {
        let store = PrototypeStore::load(&json!({})).unwrap();
        for export_first in [true, false] {
            let view = scopes(true);
            let export = || view.export_project(P).unwrap();
            let saved = export_first.then(export);
            let frames = [F, U].map(|id| view.scope(P, id).unwrap().numerical_factory(&store));
            let saved = saved.unwrap_or_else(export);
            for (frame, table) in frames.iter().zip(saved.factories()) {
                assert_eq!(frame.id, table.id);
                assert!(frame.mechanics.same_storage(&table.mechanics));
                assert_eq!(
                    frame.mechanics,
                    view.scope(P, frame.id).unwrap().factory_frame().mechanics
                );
            }
        }
    }

    #[test]
    fn enabled_only_and_complete_views_retain_disabled_sites() {
        let store = PrototypeStore::load(&json!({})).unwrap();
        let view = scopes(false);
        let doc = view.export_project(P).unwrap();
        for table in doc.factories() {
            let scope = view.scope(P, table.id).unwrap();
            let active = scope.numerical_factory(&store);
            let full = scope.factory_frame();
            assert_eq!(active.mechanics.len(), 1);
            assert_eq!(full.mechanics, table.mechanics);
            assert_eq!(full.mechanics.len(), 2);
            assert!(
                active
                    .mechanics
                    .same_storage(&scope.numerical_factory(&store).mechanics)
            );
            assert_eq!(active.world_values(scope), Some(vec![]));
            if table.id == U {
                assert!(active.retained.contains(&Location::planet("remote")));
                assert!(active.retained.contains(&Location::space()));
                assert!(
                    full.planned(Vec::new().into(), true)
                        .retained
                        .contains(&Location::planet("remote"))
                );
                assert!(full.planned(Vec::new().into(), false).retained.is_empty());
            } else {
                assert!(active.retained.is_empty());
            }
        }
    }
}
