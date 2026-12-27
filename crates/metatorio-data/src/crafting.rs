//! 供编辑、枚举与展开共用的配方输入能力判定。
use crate::{
    AssemblingMachineComponent, CraftingMachineComponent, MiningDrillComponent, RecipeComponent,
    ResourceEntityComponent, store::PrototypeRecord, types::Ingredient,
};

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

    pub fn requires_fluid_input(&self) -> bool {
        self.ingredients
            .iter()
            .any(|ingredient| matches!(ingredient, Ingredient::Fluid(_)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipeMismatch<'a> {
    NotCrafter,
    Category,
    Fixed(&'a str),
    FluidInput,
}

impl<'w> PrototypeRecord<'w> {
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
        if let Some(assembler) = self.component::<AssemblingMachineComponent>()
            && !assembler.fixed_recipe.is_empty()
            && assembler.fixed_recipe != name
        {
            return Err(RecipeMismatch::Fixed(&assembler.fixed_recipe));
        }
        if !machine.supports_recipe_fluid_input(recipe) {
            return Err(RecipeMismatch::FluidInput);
        }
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

impl MiningDrillComponent {
    /// None means the required category list is missing from the extract.
    /// Only explicit matches are candidates. Only explicit mismatches
    /// invalidate a manually configured machine.
    pub fn supports_resource(&self, resource: &ResourceEntityComponent) -> Option<bool> {
        (!self.resource_categories.is_empty()).then(|| {
            let category = resource.effective_category();
            self.resource_categories.iter().any(|c| c == category)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
            (json!([{"production_type":"input-output"}]), true),
        ] {
            let machine: CraftingMachineComponent=serde_json::from_value(json!({"fluid_boxes":boxes,"energy_source":{"type":"fluid","fluid_box":{"production_type":"input"}}})).unwrap();
            assert_eq!(machine.supports_recipe_fluid_input(&fluid), expected);
            assert!(machine.supports_recipe_fluid_input(&solid));
        }
    }
}

impl CraftingMachineComponent {
    /// 只统计配方自身的流体槽；流体能源属于独立的燃料系统。
    /// 原型默认 `production_type` 为 `"none"`，而非 `"input"`。
    pub fn supports_fluid_input(&self) -> bool {
        self.fluid_boxes.iter().any(|fluid_box| {
            matches!(
                fluid_box.production_type.as_deref(),
                Some("input" | "input-output")
            )
        })
    }

    pub fn supports_recipe_fluid_input(&self, recipe: &RecipeComponent) -> bool {
        !recipe.requires_fluid_input() || self.supports_fluid_input()
    }
}
