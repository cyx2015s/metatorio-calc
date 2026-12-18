//! Belt sides are relative to the direction of travel, including after rotation.
//! A splitter has two belt tiles, each with its own left and right item lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BeltSide {
    Left,
    Right,
}

impl BeltSide {
    pub const BOTH: [Self; 2] = [Self::Left, Self::Right];

    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    /// The far lane at a bend is relative to its diagonal tangent.
    pub(crate) fn inserter_drop(relative: u16, bend: Option<u16>) -> Self {
        Self::receiving_side(relative)
            .or_else(|| bend.and_then(|entry| Self::receiving_side((relative + 4 - entry) % 4)))
            .map_or(Self::Right, Self::opposite)
    }

    // Quarter turns clockwise from the receiving belt's heading to the
    // incoming direction of travel. A stream arriving from the left turns +1.
    pub(crate) fn receiving_side(relative: u16) -> Option<Self> {
        match relative {
            1 => Some(Self::Left),
            3 => Some(Self::Right),
            _ => None,
        }
    }
}

/// Transfer between the physical item lanes of successive belt tiles. A bend,
/// tunnel or splitter output preserves handedness. A side-loaded underground
/// mouth exposes only the half not covered by its hood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneConnection {
    Continuous,
    SideLoad(BeltSide),
    Hood {
        open: BeltSide,
        destination: BeltSide,
    },
}

impl LaneConnection {
    pub fn destination(self, source: BeltSide) -> Option<BeltSide> {
        match self {
            Self::Continuous => Some(source),
            Self::SideLoad(side) => Some(side),
            Self::Hood { open, destination } => (source == open).then_some(destination),
        }
    }
}

/// Physical item throughput on one side, including the chosen stack size.
pub fn lane_capacity(belt_rate: f64) -> f64 {
    belt_rate * 0.5
}

/// External feeds can fill both sides. Machine output tracks reserve a
/// single side because all inserters in a column can unload onto that side.
pub(crate) fn transport_capacity(belt_rate: f64, external: bool) -> f64 {
    if external {
        belt_rate
    } else {
        lane_capacity(belt_rate)
    }
}
