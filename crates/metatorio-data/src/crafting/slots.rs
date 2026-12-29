//! Recipe storages and machine boxes, independent of pipe geometry.
//! Factorio numbers boxes separately per direction, starting at one.
use super::{FluidBoxClaim, RecipeMismatch};
use crate::{
    CraftingMachineComponent, FluidBox, RecipeComponent,
    types::{Ingredient, Product},
};
use serde::{Deserialize, Deserializer, Serialize};

impl FluidBoxClaim {
    fn fixed(&self, capacity: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::once(self.fluidbox_index)
            .chain(self.optional_fluidbox_indexes.iter().copied())
            .filter_map(move |i| (i as usize).checked_sub(1).filter(|&i| i < capacity))
    }
}

/// A present but empty table is explicit evidence that there are no recipe
/// boxes. The component keeps an absent field as None for partial dumps.
#[derive(Debug, Default, Clone, Serialize)]
#[serde(transparent)]
pub struct FluidBoxes {
    boxes: Vec<FluidBox>,
    #[serde(skip)]
    inputs: usize,
    #[serde(skip)]
    outputs: usize,
    #[serde(skip)]
    shared: bool,
}

impl<'de> Deserialize<'de> for FluidBoxes {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        crate::lenient::de_vec_lenient::<FluidBox, _>(d).map(Self::from)
    }
}

impl From<Vec<FluidBox>> for FluidBoxes {
    fn from(boxes: Vec<FluidBox>) -> Self {
        let mut result = Self {
            boxes,
            ..Self::default()
        };
        for b in &result.boxes {
            match b.production_type.as_deref() {
                Some("input") => result.inputs += 1,
                Some("output") => result.outputs += 1,
                Some("input-output") => {
                    result.inputs += 1;
                    result.outputs += 1;
                    result.shared = true;
                }
                _ => {}
            }
        }
        result
    }
}

impl FluidBoxes {
    pub fn boxes(&self) -> &[FluidBox] {
        &self.boxes
    }

    pub fn inputs(&self) -> usize {
        self.inputs
    }

    pub fn outputs(&self) -> usize {
        self.outputs
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FluidSlotError {
    OutOfRange { index: u32, available: usize },
    Occupied { index: u32 },
    Capacity { required: usize, available: usize },
}

/// Indexes occupied by fixed storages plus a count of automatic storages.
/// The common case, including explicitly numbered oil processing, needs no
/// allocation. A large modded machine can reserve arbitrary higher indexes.
#[derive(Default)]
struct Allocation {
    automatic: usize,
    low: u64,
    high: Vec<usize>,
}

impl Allocation {
    fn reserved(&self, i: usize) -> bool {
        if i < u64::BITS as usize {
            self.low & (1 << i) != 0
        } else {
            self.high.contains(&i)
        }
    }

    fn used(&self, i: usize) -> bool {
        self.automatic != 0 || self.reserved(i)
    }

    fn check<'a>(
        capacity: usize,
        claims: impl IntoIterator<Item = &'a FluidBoxClaim>,
    ) -> Result<Self, FluidSlotError> {
        let mut result = Self::default();
        let mut required = 0;
        for claim in claims {
            if claim.fluidbox_index == 0 {
                result.automatic += 1;
                required += 1;
                continue;
            }
            if claim.fluidbox_index as usize > capacity {
                return Err(FluidSlotError::OutOfRange {
                    index: claim.fluidbox_index,
                    available: capacity,
                });
            }
            for i in claim.fixed(capacity) {
                if result.reserved(i) {
                    return Err(FluidSlotError::Occupied {
                        index: i as u32 + 1,
                    });
                }
                if i < u64::BITS as usize {
                    result.low |= 1 << i;
                } else {
                    result.high.push(i);
                }
                required += 1;
            }
        }
        if required > capacity {
            return Err(FluidSlotError::Capacity {
                required,
                available: capacity,
            });
        }
        Ok(result)
    }
}

/// Return the zero-based box indexes for each fluid in declaration order,
/// for one direction. Each fixed storage takes its declared boxes. Remaining
/// boxes are split evenly between automatic storages, earlier ones first.
/// Only physical consumers need to materialize this mapping.
pub fn assign_fluid_boxes<'a>(
    capacity: usize,
    claims: impl IntoIterator<Item = &'a FluidBoxClaim> + Clone,
) -> Result<Vec<Vec<usize>>, FluidSlotError> {
    let allocation = Allocation::check(capacity, claims.clone())?;
    let mut free = (0..capacity).filter(|&i| !allocation.reserved(i));
    let mut remaining = capacity - allocation.low.count_ones() as usize - allocation.high.len();
    let mut automatic = allocation.automatic;
    Ok(claims
        .into_iter()
        .map(|claim| {
            if claim.fluidbox_index != 0 {
                return claim.fixed(capacity).collect();
            }
            let count = remaining.div_ceil(automatic);
            remaining -= count;
            automatic -= 1;
            free.by_ref().take(count).collect()
        })
        .collect())
}

impl RecipeComponent {
    pub fn fluid_inputs(&self) -> impl Iterator<Item = &FluidBoxClaim> + Clone {
        self.ingredients.iter().filter_map(|entry| match entry {
            Ingredient::Fluid(f) => Some(&f.boxes),
            _ => None,
        })
    }

    pub fn fluid_outputs(&self) -> impl Iterator<Item = &FluidBoxClaim> + Clone {
        self.results.iter().filter_map(|entry| match entry {
            Product::Fluid(f) => Some(&f.boxes),
            _ => None,
        })
    }
}

impl CraftingMachineComponent {
    /// Recipe boxes only. The energy source has its own inlet. A box filter
    /// cannot exclude a fluid here: assembling machines ignore those filters.
    pub fn supports_fluid_input(&self) -> bool {
        self.fluid_boxes
            .as_ref()
            .is_some_and(|boxes| boxes.inputs > 0)
    }

    pub fn check_recipe_fluids(
        &self,
        recipe: &RecipeComponent,
    ) -> Result<(), RecipeMismatch<'static>> {
        let Some(boxes) = &self.fluid_boxes else {
            // Preserve the existing positive-evidence requirement for inlets.
            // Some legacy extracts omit all boxes on output-only machines.
            return if recipe.requires_fluid_input() {
                Err(RecipeMismatch::FluidInput)
            } else {
                Ok(())
            };
        };
        if boxes.inputs == 0 && recipe.requires_fluid_input() {
            return Err(RecipeMismatch::FluidInput);
        }
        let input = Allocation::check(boxes.inputs, recipe.fluid_inputs())
            .map_err(RecipeMismatch::InputSlots)?;
        let output = Allocation::check(boxes.outputs, recipe.fluid_outputs())
            .map_err(RecipeMismatch::OutputSlots)?;
        // A bidirectional box is still a single storage.
        if boxes.shared {
            let (mut i, mut o) = (0, 0);
            for b in &boxes.boxes {
                match b.production_type.as_deref() {
                    Some("input") => i += 1,
                    Some("output") => o += 1,
                    Some("input-output") => {
                        if input.used(i) && output.used(o) {
                            return Err(RecipeMismatch::SharedSlot);
                        }
                        i += 1;
                        o += 1;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}
