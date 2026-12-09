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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BeltLanes<T> {
    pub left: T,
    pub right: T,
}

impl<T> BeltLanes<T> {
    pub fn get(&self, side: BeltSide) -> &T {
        match side {
            BeltSide::Left => &self.left,
            BeltSide::Right => &self.right,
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

#[derive(Debug, Clone, Copy)]
pub struct LaneFlow<'a> {
    pub item: &'a str,
    pub rate: f64,
}

/// Physical item throughput on one side, including the chosen stack size.
pub fn lane_capacity(belt_rate: f64) -> f64 {
    belt_rate * 0.5
}

/// External bus feeds can fill both sides. Machine output tracks reserve a
/// single side because all inserters in a column can unload onto that side.
pub(crate) fn bus_band_capacity(belt_rate: f64, external: bool) -> f64 {
    if external {
        belt_rate
    } else {
        lane_capacity(belt_rate)
    }
}

impl BeltLanes<LaneFlow<'_>> {
    pub fn fits(&self, belt_rate: f64) -> bool {
        let capacity = lane_capacity(belt_rate);
        capacity.is_finite()
            && capacity > 0.0
            && [self.left, self.right].iter().all(|flow| {
                flow.rate.is_finite() && flow.rate >= 0.0 && flow.rate <= capacity + 1e-9
            })
    }
}
