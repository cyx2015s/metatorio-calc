//! A recipe can be granted by research or by placing a machine with
//! a fixed recipe. Collect the incoming edges after all retirements, before
//! import passes. A reference names a prototype, never its replacement.
use super::{AIndexMap, Entity, PrototypeCatalog, PrototypeGroup as Group, PrototypeRecord};
use crate::{AssemblingMachineComponent, TechnologyComponent, types::Modifier};

#[derive(Clone, Debug)]
pub struct RecipeUnlocks(Box<[Entity]>);

impl<'a> PrototypeRecord<'a> {
    /// Live technologies followed by fixed-recipe machines, in catalog order.
    /// These are possible grants, not the player's current research progress.
    pub fn recipe_unlocks(self) -> impl ExactSizeIterator<Item = PrototypeRecord<'a>> + Clone {
        let sources = self
            .world
            .get::<RecipeUnlocks>(self.id)
            .map_or(&[][..], |links| &links.0);
        sources.iter().map(move |&id| PrototypeRecord {
            world: self.world,
            id,
        })
    }
}

impl PrototypeCatalog {
    pub(super) fn derive_recipe_unlocks(&mut self) {
        let mut grants: AIndexMap<Entity, Vec<Entity>> = AIndexMap::default();
        let mut grant = |name: &str, source: Entity| {
            if let Some(recipe) = self.get(Group::Recipe, name) {
                grants.entry(recipe.id()).or_default().push(source);
            }
        };
        for row in self.group(Group::Technology) {
            if let Some(tech) = row.component::<TechnologyComponent>() {
                for effect in &tech.effects {
                    if let Modifier::UnlockRecipe(unlock) = effect {
                        grant(&unlock.recipe, row.id());
                    }
                }
            }
        }
        for row in self.group(Group::Entity) {
            if let Some(machine) = row.component::<AssemblingMachineComponent>()
                && !machine.fixed_recipe.is_empty()
            {
                grant(&machine.fixed_recipe, row.id());
            }
        }
        for (id, sources) in grants {
            self.world
                .insert(id, RecipeUnlocks(sources.into_boxed_slice()));
        }
    }
}
