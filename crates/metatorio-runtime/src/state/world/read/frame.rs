//! Bind each column once. A numerical job reads only enabled configurations.
//! A plan or inspection also needs disabled configurations (including explicit
//! exclusions); both operate on the same ordered components.
use super::*;
use crate::{
    document::{FrozenRows, MechanicRows, UniverseMechanicEntry},
    solve::{FactoryFrame, ProductionFrame, Requirements, UniverseEnvironment, UniverseFrame},
};
use std::sync::Arc;

impl ReadRow<'_> {
    pub(in crate::state::world) fn factory_entry(self) -> MechanicEntry {
        MechanicEntry {
            id: self.id,
            enabled: self.enabled,
            mechanic: self
                .local()
                .and_then(MechanicComponents::to_activity)
                .expect("committed factory activity"),
        }
    }

    pub(in crate::state::world) fn universe_entry(self) -> UniverseMechanicEntry {
        let location = self.location.expect("committed location");
        let mechanic = match self.content {
            ReadContent::Local(c) => LocatedMechanic::Local(LocalLocatedMechanic {
                location: location.clone(),
                mechanic: c.to_activity().expect("committed local activity"),
            }),
            ReadContent::Cargo(transport, item, platform) => LocatedMechanic::Cargo(
                metatorio_core::OrbitalLink {
                    ground: location,
                    platform,
                }
                .ship(transport, item.clone()),
            ),
        };
        UniverseMechanicEntry {
            id: self.id,
            enabled: self.enabled,
            mechanic,
        }
    }
}

/// All consumers that need owned entries share the same extraction path.
/// A bounded IPC read must never publish a partial buffer into this cache.
pub(in crate::state::world) fn freeze_rows<'a, M: Send + Sync + 'static>(
    world: &'a World,
    owner: Entity,
    active_only: bool,
    own: impl Fn(ReadRow<'a>) -> M,
) -> MechanicRows<M> {
    part::<FrozenRows<M>>(world, owner).view(active_only, || {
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
                rows.extend(active().map(reader).map(own));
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
                own(row)
            })
            .collect();
        (values, all_enabled)
    })
}

impl<'a> ReadScope<'a> {
    fn freeze<I, S, M: Send + Sync + 'static, F>(
        self,
        id: Option<I>,
        environment: S,
        active_only: bool,
        own: impl Fn(ReadRow<'a>) -> M,
    ) -> Option<ProductionFrame<I, S, M, F>>
    where
        FlowTarget<F>: Node<Id = TargetId>,
        ExternalInput<F>: Node<Id = ExternalInputId>,
        TargetExpression<F>: Node<Id = TargetExpressionId>,
    {
        let id = id?;
        let mechanics = freeze_rows(self.w, self.id, active_only, own);
        let requirements = Requirements {
            targets: materialize(self.w, self.id),
            target_expressions: materialize(self.w, self.id),
            external_inputs: materialize(self.w, self.id),
            budgets: self.budgets().to_vec(),
        };
        Some(ProductionFrame {
            id,
            environment,
            mechanics,
            requirements: Arc::new(requirements),
            strict_source: self.strict_source(),
            strict_sink: self.strict_sink(),
        })
    }

    /// Freeze this table for planning, analysis or a physical consumer.
    pub fn factory_frame(self) -> Option<FactoryFrame> {
        self.freeze(
            self.key().factory(),
            self.factory_environment()?.clone(),
            false,
            ReadRow::factory_entry,
        )
    }

    pub fn universe_frame(self) -> Option<UniverseFrame> {
        self.freeze(
            self.key().universe(),
            UniverseEnvironment::default(),
            false,
            ReadRow::universe_entry,
        )
    }

    pub(crate) fn numerical_factory(self) -> FactoryFrame {
        self.freeze(
            self.key().factory(),
            self.factory_environment().expect("factory").clone(),
            true,
            ReadRow::factory_entry,
        )
        .expect("factory owner")
    }

    pub(crate) fn numerical_universe(self) -> UniverseFrame {
        let mut frame: UniverseFrame = self
            .freeze(
                self.key().universe(),
                UniverseEnvironment::default(),
                true,
                ReadRow::universe_entry,
            )
            .expect("universe owner");
        if self.len() != frame.mechanics.len() {
            // A disabled row establishes a site, but has no physical column.
            let enabled = self.w.reader::<Enabled>();
            let location = self.w.reader::<Location>();
            let platform = self.w.reader::<mechanism::CargoPlatform>();
            for &id in self.rows {
                if !enabled(id).expect("row state").0 {
                    let loc = location(id).expect("committed location");
                    frame.environment.retained.insert(loc.clone());
                    if let Some(p) = platform(id) {
                        frame.environment.retained.insert(p.0.clone());
                    }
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
    const F: AnalysisScope = AnalysisScope::Factory(FactoryId(2));
    const U: AnalysisScope = AnalysisScope::Universe(UniverseId(3));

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
        for export_first in [true, false] {
            let view = scopes(true);
            let export = || view.export_project(P).unwrap();
            let saved = export_first.then(export);
            let f = view.scope(P, F).unwrap();
            let u = view.scope(P, U).unwrap();
            let local = f.numerical_factory();
            let located = u.numerical_universe();
            let saved = saved.unwrap_or_else(export);
            assert!(
                local
                    .mechanics
                    .same_storage(&saved.factories().next().unwrap().mechanics)
            );
            assert!(
                located
                    .mechanics
                    .same_storage(&saved.universes().next().unwrap().mechanics)
            );
            assert!(
                local
                    .mechanics
                    .same_storage(&f.factory_frame().unwrap().mechanics)
            );
            assert!(
                located
                    .mechanics
                    .same_storage(&u.universe_frame().unwrap().mechanics)
            );
        }
    }

    #[test]
    fn enabled_only_and_complete_views_have_independent_templates() {
        let view = scopes(false);
        let f = view.scope(P, F).unwrap();
        let u = view.scope(P, U).unwrap();
        let local = f.numerical_factory();
        let located = u.numerical_universe();
        assert_eq!((local.mechanics.len(), located.mechanics.len()), (1, 1));
        assert!(
            located
                .environment
                .retained
                .contains(&Location::planet("remote"))
        );
        let doc = view.export_project(P).unwrap();
        let a = f.factory_frame().unwrap();
        let b = u.universe_frame().unwrap();
        assert_eq!((a.mechanics.len(), b.mechanics.len()), (2, 2));
        assert!(
            a.mechanics
                .same_storage(&doc.factories().next().unwrap().mechanics)
        );
        assert!(
            b.mechanics
                .same_storage(&doc.universes().next().unwrap().mechanics)
        );
        assert!(
            local
                .mechanics
                .same_storage(&f.numerical_factory().mechanics)
        );
        assert!(
            located
                .mechanics
                .same_storage(&u.numerical_universe().mechanics)
        );
        assert_eq!(local.world_values(f), Some(vec![]));
        assert_eq!(located.world_values(u), Some(vec![]));
        let trial = b.planned(Vec::new().into(), true);
        assert!(Arc::ptr_eq(&trial.requirements, &b.requirements));
        assert!(
            trial
                .environment
                .retained
                .contains(&Location::planet("remote"))
        );
        assert!(
            b.planned(Vec::new().into(), false)
                .environment
                .retained
                .is_empty()
        );
    }
}
