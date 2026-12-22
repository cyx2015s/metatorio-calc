//! Non-crossing inlet turns. Low-rate pairs first meet at a tee and
//! occupy opposite lanes all the way to their consumers.
use super::Assembly;
use crate::schema::Direction::{East, North, South};

pub(super) type Stream<'a> = (&'a str, f64);

pub(super) struct Inlet<'a> {
    pub first: Stream<'a>,
    pub second: Option<Stream<'a>>,
    pub target: i32,
}

struct Feed<'a> {
    first: Stream<'a>,
    second: Option<Stream<'a>>,
    source: i32,
    target: i32,
    bend: i32,
}

pub(super) struct Header<'a> {
    feeds: Vec<Feed<'a>>,
    pub width: i32,
    pub height: i32,
    pub meters: bool,
}

impl<'a> Header<'a> {
    pub fn route(mut inlets: Vec<Inlet<'a>>, meters: bool) -> Self {
        inlets.sort_by_key(|i| i.target);
        let lead = if meters || inlets.iter().any(|i| i.second.is_some()) {
            2
        } else {
            0
        };
        let mut feeds = vec![];
        let mut next = 0;
        let mut bend = lead;
        let mut previous = -1;
        for Inlet {
            first,
            second,
            target,
        } in inlets
        {
            let radius = i32::from(second.is_some());
            let source = target.max(next + radius);
            next = source + radius + 1;
            // Non-crossing turns. Overlapping vertical intervals have to
            // turn in index order; disjoint intervals can share a column.
            if target < source {
                if target <= previous {
                    bend += 1;
                }
                previous = source;
            }
            feeds.push(Feed {
                first,
                second,
                source,
                target,
                bend,
            });
        }
        Self {
            feeds,
            width: if previous < 0 { lead } else { bend + 1 },
            height: next,
            meters,
        }
    }

    pub fn place(
        &self,
        a: &mut Assembly,
        spec: &crate::BeltSpec,
        width: i32,
    ) -> Result<(), String> {
        let mut belts = Vec::new();
        for f in &self.feeds {
            let (y, t) = (f.source, f.target);
            let first = if let Some(b) = f.second {
                for (k, (item, rate), dir) in [(y - 1, f.first, South), (y + 1, b, North)] {
                    a.terminal(item, rate, false, width, k);
                    belts.extend([(0, k, East), (1, k, dir)]);
                }
                belts.push((1, y, East));
                2
            } else {
                a.terminal(f.first.0, f.first.1, false, width, y);
                0
            };
            if y > t {
                belts.extend((first..f.bend).map(|x| (x, y, East)));
                belts.extend((t + 1..=y).map(|row| (f.bend, row, North)));
                belts.extend((f.bend..self.width).map(|x| (x, t, East)));
            } else {
                belts.extend((first..self.width).map(|x| (x, y, East)));
            }
        }
        for (x, y, d) in belts {
            a.grid
                .place_belt_spec(spec, x, y, d)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
