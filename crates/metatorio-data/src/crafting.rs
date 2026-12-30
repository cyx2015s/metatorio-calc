//! 供编辑、枚举与展开共用的制造与采矿设备能力判定。
mod slots;
pub use crate::types::FluidBoxClaim;
use crate::{
    AssemblingMachineComponent, CraftingMachineComponent, EntityComponent, FluidComponent,
    FurnaceComponent, MinableProperties, MiningDrillComponent, PrototypeBaseComponent,
    RecipeComponent, ResourceEntityComponent, Temperature,
    store::{PrototypeCatalog, PrototypeGroup, PrototypeRecord},
    types::{Ingredient, Product},
};
pub use slots::{FluidBoxes, FluidSlotError, assign_fluid_boxes};

impl RecipeComponent {
    /// Factorio 2.1.22 RecipePrototype.categories, after 2.0 normalization.
    /// Borrow the identifiers even when checking thousands of machine pairs.
    pub fn effective_categories(&self) -> impl Iterator<Item = &str> {
        let names = self.categories.as_deref().unwrap_or_default();
        names
            .iter()
            .map(String::as_str)
            .chain(names.is_empty().then_some("crafting"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipeMismatch<'a> {
    NotCrafter,
    Category,
    Fixed(&'a str),
    FurnaceNeedsFeed,
    ItemInputs { required: usize, available: u16 },
    ItemOutputs { required: usize, available: u16 },
    InputSlots(FluidSlotError),
    OutputSlots(FluidSlotError),
}

impl<'w> PrototypeRecord<'w> {
    /// Whether this recipe can be set to a non-normal quality, independently
    /// of module effects and force unlocks. Pass this record's recipe component.
    /// Even a one-sided bound counts, but an explicit zero shift does not.
    pub fn can_set_recipe_quality(&self, recipe: &RecipeComponent) -> bool {
        recipe.can_set_quality.unwrap_or_else(|| {
            recipe.ingredients.iter().any(|ingredient| {
                matches!(ingredient, Ingredient::Item(item)
                    if item.quality_min.is_none()
                        && item.quality_max.is_none()
                        && item.quality_change == 0)
            }) || self
                .component::<PrototypeBaseComponent>()
                .is_some_and(|base| base.parameter)
        })
    }

    /// Checks physical recipe support, independently of technology, enabled
    /// flags and surface policies. Some legacy extracts lack the machine's
    /// mandatory category list. Preserve manual rows in that case, without
    /// inferring any new planning candidates from missing information.
    pub fn recipe_machine(
        &self,
        name: &str,
        recipe: &RecipeComponent,
    ) -> Result<&'w CraftingMachineComponent, RecipeMismatch<'w>> {
        let machine = self
            .component::<CraftingMachineComponent>()
            .ok_or(RecipeMismatch::NotCrafter)?;
        if !machine.crafting_categories.is_empty()
            && !recipe
                .effective_categories()
                .any(|required| machine.crafting_categories.iter().any(|c| c == required))
        {
            return Err(RecipeMismatch::Category);
        }
        if let Some(a) = self.component::<AssemblingMachineComponent>() {
            if !a.fixed_recipe.is_empty() && a.fixed_recipe != name {
                return Err(RecipeMismatch::Fixed(&a.fixed_recipe));
            }
            recipe.check_item_slots(a.ingredient_count, a.max_item_product_count)?;
        } else if let Some(furnace) = self.component::<FurnaceComponent>() {
            // An automatic furnace only starts in response to an input.
            // A fluid alone can trigger it, even with no item storage.
            if recipe.ingredients.is_empty() {
                return Err(RecipeMismatch::FurnaceNeedsFeed);
            }
            recipe.check_item_slots(
                Some(furnace.source_inventory_size),
                Some(furnace.result_inventory_size),
            )?;
        }
        machine.check_recipe_fluids(recipe)?;
        Ok(machine)
    }

    pub fn candidate_for_recipe(
        &self,
        name: &str,
        recipe: &RecipeComponent,
    ) -> Option<&'w CraftingMachineComponent> {
        self.recipe_machine(name, recipe)
            .ok()
            .filter(|m| !m.crafting_categories.is_empty())
    }
}

impl ResourceEntityComponent {
    pub fn effective_category(&self) -> &str {
        if self.category.is_empty() {
            "basic-solid"
        } else {
            &self.category
        }
    }
}

/// Only a deposit can be mined. Many other entities also have dismantling
/// yields. Keep the actual minable properties and the fluid grades together
/// while comparing drills for this deposit.
#[derive(Clone, Copy)]
pub struct MiningResource<'a> {
    category: &'a str,
    pub minable: Option<&'a MinableProperties>,
    fluid: Option<&'a FluidComponent>,
}

impl<'a> PrototypeRecord<'a> {
    pub fn mining_resource(self, catalog: &'a PrototypeCatalog) -> Option<MiningResource<'a>> {
        let resource = self.component::<ResourceEntityComponent>()?;
        let minable = self.component::<EntityComponent>()?.minable();
        let fluid = minable
            .and_then(|mine| mine.required_fluid.as_deref())
            .and_then(|name| catalog.get(PrototypeGroup::Fluid, name))
            .and_then(PrototypeRecord::component);
        Some(MiningResource {
            category: resource.effective_category(),
            minable,
            fluid,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiningMismatch<'a> {
    Category(&'a str),
    FluidOutput(&'a str),
    MissingFluid,
    FluidInput(&'a str),
    InputTemperature(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MiningInlet<'a> {
    pub name: &'a str,
    pub temperature: [Temperature; 2],
}

impl<'a> MiningResource<'a> {
    /// A missing category list may preserve a manual selection, but it
    /// cannot justify a new automatic selection. Known ports always apply.
    pub fn candidate(self, drill: &MiningDrillComponent) -> bool {
        !drill.resource_categories.is_empty() && self.check_drill(drill).is_ok()
    }

    /// The dedicated drill boxes are independent of the energy source.
    /// Return the checked inlet itself so expansion uses exactly these bounds.
    pub fn check_drill(
        self,
        drill: &MiningDrillComponent,
    ) -> Result<Option<MiningInlet<'a>>, MiningMismatch<'a>> {
        if !drill.resource_categories.is_empty()
            && !drill.resource_categories.iter().any(|c| c == self.category)
        {
            return Err(MiningMismatch::Category(self.category));
        }
        // A partial catalog can name the resource without specifying yields.
        // Keep it editable. Expansion still requires a positive mining time.
        let Some(mine) = self.minable else {
            return Ok(None);
        };
        for product in &mine.results {
            if let Product::Fluid(f) = product
                && f.normalized_output().base > 0.
                && drill
                    .output_fluid_box
                    .as_ref()
                    .is_none_or(|b| b.filter().is_some_and(|id| id != f.name))
            {
                return Err(MiningMismatch::FluidOutput(&f.name));
            }
        }
        if mine.fluid_amount <= 0. {
            return Ok(None);
        }
        let name = mine
            .required_fluid
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or(MiningMismatch::MissingFluid)?;
        if drill
            .input_fluid_box
            .as_ref()
            .is_none_or(|b| b.filter().is_some_and(|id| id != name))
        {
            return Err(MiningMismatch::FluidInput(name));
        }
        let lo = drill.minimum_input_temperature;
        let hi = drill.maximum_input_temperature;
        // Preserve the previous explicit-bounds fallback for a partial dump.
        let bounds = self.fluid.map_or_else(
            || [lo.unwrap_or_default().max(0.), hi.unwrap_or_default()],
            |fluid| fluid.input_bounds(lo, hi),
        );
        let temperature =
            Temperature::range(bounds).ok_or(MiningMismatch::InputTemperature(name))?;
        Ok(Some(MiningInlet { name, temperature }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mixed_deposits_require_every_active_port_and_a_common_temperature() {
        let store = crate::store::PrototypeStore::load(&json!({
            "fluid":{"acid":{"default_temperature":15,"max_temperature":75.5}},
            "resource":{
                "mixed":{"minable":{"mining_time":1,"required_fluid":"acid","fluid_amount":10,
                    "results":[{"type":"fluid","name":"brine","amount":1},
                        {"type":"item","name":"salt","amount":1}]}},
                "wet":{"minable":{"mining_time":1,"required_fluid":"acid","fluid_amount":0,
                    "results":[{"type":"fluid","name":"brine","amount":1},
                        {"type":"item","name":"salt","amount":1,"independent_probability":0}]}},
                "dry":{"minable":{"mining_time":1,"result":"salt"}},
                "unknown":{"minable":{"mining_time":1,"fluid_amount":10}}
            }
        }))
        .unwrap();
        let ore = |id| store.entity(id).unwrap().mining_resource(&store).unwrap();
        let mut drill: MiningDrillComponent = serde_json::from_value(json!({
            "resource_categories":["basic-solid"],"output_fluid_box":{"filter":"brine"},
            "energy_source":{"type":"fluid","fluid_box":{"filter":"acid"}},
            "minimum_input_temperature":75.5
        }))
        .unwrap();
        assert!(ore("wet").candidate(&drill));
        assert!(ore("dry").candidate(&drill));
        assert_eq!(
            ore("unknown").check_drill(&drill),
            Err(MiningMismatch::MissingFluid)
        );
        let mixed = ore("mixed");
        for input in [None, Some("water")] {
            drill.input_fluid_box =
                input.map(|name| serde_json::from_value(json!({"filter":name})).unwrap());
            assert_eq!(
                mixed.check_drill(&drill),
                Err(MiningMismatch::FluidInput("acid"))
            );
        }
        drill.input_fluid_box = Some(Default::default());
        assert_eq!(
            mixed.check_drill(&drill),
            Ok(Some(MiningInlet {
                name: "acid",
                temperature: Temperature::new(75.5).unwrap().point()
            }))
        );
        drill.minimum_input_temperature = Some(75.6);
        assert_eq!(
            mixed.check_drill(&drill),
            Err(MiningMismatch::InputTemperature("acid"))
        );
        drill.minimum_input_temperature = None;
        for output in [None, Some("water")] {
            drill.output_fluid_box =
                output.map(|name| serde_json::from_value(json!({"filter":name})).unwrap());
            assert_eq!(
                mixed.check_drill(&drill),
                Err(MiningMismatch::FluidOutput("brine"))
            );
        }
    }

    #[test]
    fn fluid_recipe_requires_a_recipe_input_box_not_a_fuel_box() {
        let fluid: RecipeComponent = serde_json::from_value(
            json!({"ingredients":[{"type":"fluid","name":"water","amount":1}]}),
        )
        .unwrap();
        let solid: RecipeComponent = serde_json::from_value(
            json!({"ingredients":[{"type":"item","name":"ore","amount":1}]}),
        )
        .unwrap();
        for (boxes, expected) in [
            (json!([]), false),
            (json!([{}]), false),
            (json!([{"production_type":"none"}]), false),
            (json!([{"production_type":"output"}]), false),
            (json!([{"production_type":"input"}]), true),
            (json!([{"production_type":"input-output"}]), false),
        ] {
            let machine: CraftingMachineComponent = serde_json::from_value(json!({
                "fluid_boxes":boxes,
                "energy_source":{"type":"fluid","fluid_box":{"production_type":"input"}}
            }))
            .unwrap();
            assert_eq!(machine.check_recipe_fluids(&fluid).is_ok(), expected);
            assert!(machine.check_recipe_fluids(&solid).is_ok());
        }
    }
}
