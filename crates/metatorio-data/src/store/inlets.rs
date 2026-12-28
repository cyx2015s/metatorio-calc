//! Compile once per visible native recipe after force selection. A bad
//! intersection excludes only that recipe, leaving its raw record inspectable.
use super::{FluidComponent, PrototypeCatalog, PrototypeGroup, PrototypeRecord, RecipeComponent};
use crate::{
    Temperature,
    types::{FluidIngredient, Ingredient},
};

/// Fluid entries only, in ingredient order. Recipes without such entries need
/// no allocation or component. The World is immutable after publication.
#[derive(Clone)]
struct RecipeInlets(Result<Box<[[Temperature; 2]]>, String>);

impl<'a> PrototypeRecord<'a> {
    /// The usable temperatures of each fluid ingredient in declaration order.
    /// Returns an empty slice for a recipe with no fluid ingredients and an
    /// error for a different prototype kind or a disjoint inlet. A partial
    /// dump without the fluid prototype can still specify its own interval.
    pub fn recipe_inlets(self) -> Result<&'a [[Temperature; 2]], &'a str> {
        if self.group != PrototypeGroup::Recipe {
            return Err("该原型不是配方");
        }
        match self.world.get::<RecipeInlets>(self.id) {
            Some(inlets) => inlets.0.as_deref().map_err(String::as_str),
            None => Ok(&[]),
        }
    }
}

impl PrototypeCatalog {
    /// Point declarations take precedence over minimum and maximum. Retain
    /// the partial-dump fallback for unspecified bounds when no fluid is known.
    pub fn recipe_fluid_inlet(&self, fluid: &FluidIngredient) -> Option<[Temperature; 2]> {
        let lo = fluid.temperature.or(fluid.minimum_temperature);
        let hi = fluid.temperature.or(fluid.maximum_temperature);
        let bounds = self
            .get(PrototypeGroup::Fluid, &fluid.name)
            .and_then(|record| record.component::<FluidComponent>())
            .map_or_else(
                || [lo.unwrap_or_default(), hi.unwrap_or_default()],
                |p| p.input_bounds(lo, hi),
            );
        Temperature::range(bounds)
    }

    pub(super) fn derive_recipe_inlets(&mut self) {
        let components = self
            .group(PrototypeGroup::Recipe)
            .filter_map(|record| {
                let recipe = record.component::<RecipeComponent>()?;
                let inputs = recipe
                    .ingredients
                    .iter()
                    .filter_map(|ingredient| match ingredient {
                        Ingredient::Item(_) => None,
                        Ingredient::Fluid(fluid) => {
                            Some(self.recipe_fluid_inlet(fluid).ok_or_else(|| {
                                format!(
                                    "配方 {} 的流体 {} 没有可用输入温区",
                                    record.name, fluid.name
                                )
                            }))
                        }
                    })
                    .collect::<Result<Vec<_>, _>>();
                if inputs.as_ref().is_ok_and(Vec::is_empty) {
                    return None;
                }
                Some((record.id(), RecipeInlets(inputs.map(Vec::into_boxed_slice))))
            })
            .collect::<Vec<_>>();
        for (id, component) in components {
            self.world.insert(id, component);
        }
    }
}
