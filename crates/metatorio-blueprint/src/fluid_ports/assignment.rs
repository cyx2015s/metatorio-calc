//! Recipe fluid storages may span several prototype boxes in Factorio 2.1.
//! Explicit indexes are one-based per direction and suppress automatic
//! assignment. Automatic ingredients share the remaining boxes in order.
use super::{FluidPortKind, FluidPortRegistry};

#[derive(Debug, Clone)]
pub(super) struct RecipeFluid {
    pub(super) name: String,
    fixed: Option<usize>,
    optional: Vec<usize>,
}

impl RecipeFluid {
    pub(super) fn parse(name: &str, value: &serde_json::Value) -> Self {
        let index = |v: &serde_json::Value| usize::try_from(v.as_u64()?).ok()?.checked_sub(1);
        let fixed = index(&value["fluidbox_index"]);
        let optional = value["optional_fluidbox_indexes"]
            .as_array()
            .filter(|_| fixed.is_some())
            .into_iter()
            .flatten()
            .filter_map(index)
            .collect();
        Self {
            name: name.into(),
            fixed,
            optional,
        }
    }
}

fn select_boxes(recipe: &[RecipeFluid], name: &str, fallback: usize, boxes: usize) -> Vec<usize> {
    let Some(entry) = recipe.iter().find(|s| s.name == name) else {
        return vec![fallback];
    };
    if let Some(i) = entry.fixed {
        if i >= boxes {
            return Vec::new();
        }
        return std::iter::once(i)
            .chain(entry.optional.iter().copied().filter(|&j| j < boxes))
            .collect();
    }
    let mut available: Vec<_> = (0..boxes)
        .filter(|i| {
            !recipe
                .iter()
                .any(|other| other.fixed == Some(*i) || other.optional.contains(i))
        })
        .collect();
    let mut n = 0;
    let mut row = 0;
    for auto in recipe.iter().filter(|s| s.fixed.is_none()) {
        if auto.name == name {
            row = n;
        }
        n += 1;
    }
    // Example: a three-inlet cryogenic plant making sulfur assigns the
    // left and middle inlets to water and the right inlet to petroleum gas.
    let (size, extra) = (available.len() / n, available.len() % n);
    let start = size * row + row.min(extra);
    let count = size + usize::from(row < extra);
    available.drain(start..start + count).collect()
}

impl FluidPortRegistry {
    /// All connections that feed the same recipe storage. Placement uses
    /// the first one, validation checks any attached connection.
    pub(crate) fn recipe_ports(
        &self,
        entity: &str,
        recipe: &str,
        fluid: &str,
        kind: FluidPortKind,
        fallback: usize,
    ) -> Vec<usize> {
        let slots = match kind {
            FluidPortKind::Input => &self.physical.recipe_fluid_in_indices,
            FluidPortKind::Output => &self.physical.recipe_fluid_out_indices,
            FluidPortKind::InputOutput => return Vec::new(),
        }
        .get(recipe)
        .map(Vec::as_slice)
        .unwrap_or_default();
        let mut physical = self.ports_for(entity);
        if let Some(energy) = self.physical.energy.get(entity)
            && let Some(count) = energy.recipe_port_count()
        {
            if !slots.iter().any(|slot| slot.name == fluid) {
                return energy.ports(kind, fluid);
            }
            physical = &physical[..count];
        }
        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut previous = None;
        for (i, port) in physical.iter().enumerate() {
            if port.kind != kind && port.kind != FluidPortKind::InputOutput {
                continue;
            }
            let id = self.box_for_port(entity, i);
            if previous.replace(id) != Some(id) {
                groups.push(vec![i]);
            } else {
                groups.last_mut().unwrap().push(i);
            }
        }
        select_boxes(slots, fluid, fallback, groups.len())
            .into_iter()
            .filter_map(|i| groups.get(i))
            .flatten()
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn explicit_indexes_take_precedence_and_excess_optional_ports_are_skipped() {
        let recipe = [
            RecipeFluid::parse(
                "fixed",
                &json!({"fluidbox_index":2,"optional_fluidbox_indexes":[3,6]}),
            ),
            RecipeFluid::parse("auto", &json!({})),
        ];
        assert_eq!(select_boxes(&recipe, "fixed", 0, 3), [1, 2]);
        assert_eq!(select_boxes(&recipe, "auto", 1, 3), [0]);
        assert!(select_boxes(&recipe, "fixed", 0, 1).is_empty());
    }
}
