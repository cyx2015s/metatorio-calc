//! A site constrains the actual buildings, independently of research.

use std::collections::{BTreeMap, BTreeSet};

use metatorio_core::planet::{surface_condition_satisfied, surface_properties_of};
use metatorio_data::{
    EntityComponent, RecipeComponent,
    store::{PrototypeGroup, PrototypeStore},
};
use metatorio_runtime::FactoryDocument;

use crate::{Blueprint, FactoryPlan};

pub(crate) struct Surface<'a> {
    store: &'a PrototypeStore,
    properties: BTreeMap<String, f64>,
}

impl<'a> Surface<'a> {
    pub fn of(store: &'a PrototypeStore, factory: &FactoryDocument) -> Option<Self> {
        let settings = &factory.settings;
        let properties = surface_properties_of(
            store,
            settings.planet.as_deref(),
            settings.surface.as_deref(),
        )?;
        Some(Self { store, properties })
    }

    pub fn allows(&self, name: &str) -> bool {
        self.store
            .entity(name)
            .and_then(|r| r.component::<EntityComponent>())
            .is_none_or(|e| {
                surface_condition_satisfied(self.store, &e.surface_conditions, &self.properties)
            })
    }

    /// Keep manual choices exportable. Record the actual installation after
    /// layout and before optional test equipment or labels are appended.
    pub fn check(&self, blueprint: &Blueprint, plan: &mut FactoryPlan) {
        let mut buildings = BTreeSet::new();
        let mut recipes = BTreeSet::new();
        for entity in &blueprint.entities {
            buildings.insert(entity.name.as_str());
            recipes.extend(entity.recipe.as_deref());
        }
        // Automatic furnaces can have several modes and no blueprint recipe.
        for branch in &plan.branches {
            if !branch.is_spoil_buffer {
                recipes.insert(branch.recipe.as_str());
                recipes.extend(branch.furnace_modes.iter().map(|m| m.recipe.as_str()));
            }
        }
        for name in buildings {
            if !self.allows(name) {
                plan.unverified_production
                    .push(format!("当前表面不满足设备「{name}」的建造条件。"));
            }
        }
        for name in recipes {
            if let Some(r) = self
                .store
                .get(PrototypeGroup::Recipe, name)
                .and_then(|record| record.component::<RecipeComponent>())
                && !surface_condition_satisfied(self.store, &r.surface_conditions, &self.properties)
            {
                plan.unverified_production
                    .push(format!("当前表面不满足配方「{name}」的生产条件。"));
            }
        }
    }
}
