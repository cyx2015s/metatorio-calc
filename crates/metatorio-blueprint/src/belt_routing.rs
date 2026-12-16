use crate::BeltSpec;
use crate::schema::{BlueprintEntity, Direction};
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BeltPort {
    Surface,
    UndergroundInput,
    UndergroundOutput,
    Splitter,
}

impl BeltPort {
    pub(crate) fn from_entity(entity: &BlueprintEntity, spec: &BeltSpec) -> Option<Self> {
        let name = entity.name.as_str();
        if name == spec.splitter_name || name.ends_with("splitter") {
            Some(Self::Splitter)
        } else if name == spec.underground_name || name.ends_with("underground-belt") {
            match entity.io_type.as_deref() {
                Some("input") => Some(Self::UndergroundInput),
                Some("output") => Some(Self::UndergroundOutput),
                _ => None,
            }
        } else if name == spec.belt_name || name.ends_with("transport-belt") {
            Some(Self::Surface)
        } else {
            None
        }
    }

    /// Whether the emitter feeds the adjacent tile one step ahead of it.
    pub(crate) fn connects_to(self, travel: Direction, receiver: Self, facing: Direction) -> bool {
        self != Self::UndergroundInput
            && travel != facing.opposite()
            && match receiver {
                Self::Splitter => travel == facing,
                Self::UndergroundOutput => travel != facing,
                _ => true,
            }
    }
}
