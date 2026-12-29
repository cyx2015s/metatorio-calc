//! Port placement is local to one machine. It does not split production
//! among belts or create additional terms in a recipe.
use super::{Choice, Fields, Footprint, FormError, Item, Recipe, field_key, json_string_enum};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

json_string_enum! {
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum Orientation {
        North, East, South, West,
        MirrorNorth, MirrorEast, MirrorSouth, MirrorWest,
    }
}

// Absence preserves the old form and export. A present but invalid value
// (including null) must not silently turn off an explicitly chosen layout.
pub(super) fn orientation<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Orientation>, D::Error> {
    Orientation::deserialize(d).map(Some)
}

impl Orientation {
    const OPTIONS: [(Self, &str, &str); 8] = [
        (Self::North, "north", "朝北"),
        (Self::East, "east", "朝东"),
        (Self::South, "south", "朝南"),
        (Self::West, "west", "朝西"),
        (Self::MirrorNorth, "mirror-north", "镜像后朝北"),
        (Self::MirrorEast, "mirror-east", "镜像后朝东"),
        (Self::MirrorSouth, "mirror-south", "镜像后朝南"),
        (Self::MirrorWest, "mirror-west", "镜像后朝西"),
    ];

    fn option(self) -> (Self, &'static str, &'static str) {
        Self::OPTIONS
            .into_iter()
            .find(|o| o.0 == self)
            .expect("orientation has a choice")
    }

    pub(super) fn label(self) -> &'static str {
        self.option().2
    }

    pub(super) fn edit(&mut self, fields: &mut Fields, machine: &str) -> Result<(), FormError> {
        let mut value = self.option().1.to_owned();
        let options = Self::OPTIONS
            .into_iter()
            .map(|(_, value, label)| Choice {
                value: value.into(),
                label: label.into(),
            })
            .collect();
        fields.choice(
            format!("orientation/{}", field_key(machine)),
            format!("{machine} 朝向"),
            options,
            &mut value,
        )?;
        *self = Self::OPTIONS
            .into_iter()
            .find(|o| o.1 == value)
            .ok_or_else(|| FormError::invalid("unknown orientation"))?
            .0;
        Ok(())
    }

    /// Apply the same affine map to the inner tile and its outside neighbour.
    /// Coordinates use the original width and height, even for a quarter turn.
    fn point(self, w: i32, h: i32, x: u16, y: i32) -> [i32; 2] {
        use Orientation::*;
        let mut x = i32::from(x);
        if matches!(self, MirrorNorth | MirrorEast | MirrorSouth | MirrorWest) {
            x = w - 1 - x;
        }
        match self {
            North | MirrorNorth => [x, y],
            East | MirrorEast => [h - 1 - y, x],
            South | MirrorSouth => [w - 1 - x, h - 1 - y],
            West | MirrorWest => [y, w - 1 - x],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    North,
    East,
    South,
    West,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PortRole {
    Input,
    Output,
}

#[derive(Debug, Serialize)]
pub struct Port<'a> {
    pub role: PortRole,
    /// Outward normal, including for an input where material flows inwards.
    pub facing: Direction,
    pub tile: [i32; 2],
    pub exterior: [i32; 2],
    /// A spare input is unassigned. All output ports share one product.
    pub item: Option<&'a Item>,
}

#[derive(Debug, Serialize)]
pub struct Layout<'a> {
    pub orientation: Orientation,
    pub width: u16,
    pub height: u16,
    pub ports: Vec<Port<'a>>,
}

impl Footprint {
    fn positions(&self) -> impl Iterator<Item = (PortRole, [i32; 2], [i32; 2])> + '_ {
        let orientation = self.orientation.unwrap_or(Orientation::North);
        let w = i32::from(self.width.get());
        let h = i32::from(self.height.get());
        self.north_inputs
            .iter()
            .map(move |&x| {
                (
                    PortRole::Input,
                    orientation.point(w, h, x, 0),
                    orientation.point(w, h, x, -1),
                )
            })
            .chain(self.south_outputs.iter().map(move |&x| {
                (
                    PortRole::Output,
                    orientation.point(w, h, x, h - 1),
                    orientation.point(w, h, x, h),
                )
            }))
    }

    /// Adjacent exterior tiles in input order followed by output order.
    pub fn exterior_tiles(&self) -> Vec<[i32; 2]> {
        self.positions().map(|(_, _, exterior)| exterior).collect()
    }

    pub(super) fn resolve<'a>(&self, recipe: &'a Recipe) -> (Vec<[i32; 2]>, Option<Layout<'a>>) {
        if self.orientation.is_none() {
            return (self.exterior_tiles(), None);
        }
        let layout = self.layout(recipe);
        let exterior_tiles = layout.ports.iter().map(|port| port.exterior).collect();
        (exterior_tiles, Some(layout))
    }

    /// Resolve native port assignments for a compatible machine. Legacy
    /// footprints have north-facing inputs even when the equipment export
    /// omits the optional layout. This does not check machine eligibility.
    pub fn layout<'a>(&self, recipe: &'a Recipe) -> Layout<'a> {
        let orientation = self.orientation.unwrap_or(Orientation::North);
        let (w, h) = (self.width.get(), self.height.get());
        let (width, height) = match orientation {
            Orientation::East
            | Orientation::West
            | Orientation::MirrorEast
            | Orientation::MirrorWest => (h, w),
            _ => (w, h),
        };
        let mut inputs = recipe.inputs.iter();
        let ports = self
            .positions()
            .map(|(role, tile, exterior)| {
                let facing = match [exterior[0] - tile[0], exterior[1] - tile[1]] {
                    [0, -1] => Direction::North,
                    [1, 0] => Direction::East,
                    [0, 1] => Direction::South,
                    [-1, 0] => Direction::West,
                    _ => unreachable!("rigid transforms preserve adjacency"),
                };
                let item = match role {
                    PortRole::Input => inputs.next().map(|stack| &stack.item),
                    PortRole::Output => Some(&recipe.output.item),
                };
                Port {
                    role,
                    facing,
                    tile,
                    exterior,
                    item,
                }
            })
            .collect();
        Layout {
            orientation,
            width,
            height,
            ports,
        }
    }
}
