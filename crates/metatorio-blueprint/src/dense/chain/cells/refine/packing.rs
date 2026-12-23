//! Refine a shelf assignment using the actual sockets, not the centre
//! of a slot left behind by an earlier occupant. Every move repacks
//! the affected geometry before it is scored.
use super::*;
use crate::dense::chain::rng::Random;

#[derive(Clone)]
struct Field {
    rows: Vec<Vec<usize>>,
    mirror: Vec<bool>,
}

impl Field {
    fn from_poses(g: &Graph, poses: &[Pose]) -> Self {
        let mut rows = BTreeMap::new();
        for (i, p) in poses.iter().enumerate() {
            let face = p.y + if p.flip { g.cells[i].size.1 } else { 0 };
            rows.entry(face).or_insert_with(Vec::new).push(i);
        }
        let rows = rows
            .into_values()
            .map(|mut v| {
                v.sort_by_key(|&i| poses[i].x);
                v
            })
            .collect();
        Self {
            rows,
            mirror: poses.iter().map(|p| p.mirror).collect(),
        }
    }

    fn step(&mut self, prior: &Self, rng: &mut Random) -> bool {
        // Keep the row allocations. Thousands of tentative moves can
        // change row membership, but none may leave an empty row.
        for (row, old) in self.rows.iter_mut().zip(&prior.rows) {
            row.clone_from(old);
        }
        self.mirror.clone_from(&prior.mirror);
        let n = self.rows.len();
        let r = rng.index(n);
        let u = rng.index(self.rows[r].len());
        let t = if rng.index(5) == 0 { r } else { rng.index(n) };
        let v = rng.index(self.rows[t].len());
        let i = self.rows[r][u];
        let j = self.rows[t][v];
        match rng.index(10) {
            0 | 1 => self.mirror[i] = !self.mirror[i],
            2 | 3 if r == t || self.rows[r].len() > 1 => {
                self.rows[r].remove(u);
                self.rows[t].insert(v, i);
            }
            4 if r != t => self.rows.swap(r, t),
            5 if r == t => self.rows[r][u.min(v)..=u.max(v)].reverse(),
            _ if i != j => {
                self.rows[r][u] = j;
                self.rows[t][v] = i;
            }
            _ => return false,
        }
        true
    }
}

struct Model<'a> {
    g: &'a Graph,
    shape: arrange::Shape,
    slots: Vec<Slot>,
    chute: Vec<bool>,
    back: i32,
    clearance: Option<i32>,
    faces: Vec<Pressure>,
}

/// Normalized mouth density at the front and the turning space
/// required at the rear. Only the placement estimate uses these values.
struct Pressure {
    front: i32,
    rear: i32,
}
impl Pressure {
    fn new(c: &Cell, double: bool) -> Self {
        let arrivals = if double {
            c.pins.iter().filter(|pin| pin.face != South).count()
        } else {
            c.pins.len()
        } as i32;
        let front = (arrivals * 20 + c.size.0 / 2) / c.size.0;
        let rear = if c.pins.iter().any(|p| p.face == South) {
            3
        } else {
            0
        };
        Self { front, rear }
    }
    fn separation(&self, other: &Self, above: bool, below: bool, pad: i32) -> i32 {
        match (above, below) {
            (true, false) => {
                // A sparse face can give up two turning rows.
                // Restore one at 50% combined socket density and
                // the other at 65%. Nothing fixes a route here.
                let extra = ((self.front + other.front - 7) / 3).clamp(0, 2);
                pad - 2 + extra
            }
            (false, true) => pad.max(self.rear + other.rear),
            _ => pad,
        }
    }
}

impl Model<'_> {
    // Once the horizontal order is known, only predecessors whose
    // footprints (including the local clearance) intersect the new
    // cell constrain its height. Inspect every earlier row. A short
    // intermediate row can leave a deep projection two rows above.
    fn tuck(&self, field: &Field, poses: &mut [Pose], clearance: i32) -> i32 {
        let border = self.shape.border;
        let mut bottom = border;
        for (j, row) in field.rows.iter().enumerate() {
            for &i in row {
                poses[i].y = border;
            }
            for (k, earlier) in field.rows[..j].iter().enumerate().rev() {
                let pad = match (k % 2 == 0, j % 2 == 0) {
                    (true, false) => self.shape.aisle,
                    (false, true) => self.back,
                    _ => (self.shape.aisle + self.back + 1) / 2,
                };
                let mut start = 0;
                for &i in row {
                    let left = poses[i].x;
                    let right = left + self.g.cells[i].size.0;
                    while let Some(&u) = earlier.get(start) {
                        if poses[u].x + self.g.cells[u].size.0 + clearance > left {
                            break;
                        }
                        start += 1;
                    }
                    for &u in &earlier[start..] {
                        if poses[u].x >= right + clearance {
                            break;
                        }
                        let pad = if self.faces.is_empty() {
                            pad
                        } else {
                            self.faces[u].separation(&self.faces[i], k % 2 == 0, j % 2 == 0, pad)
                        };
                        poses[i].y = poses[i].y.max(poses[u].y + self.g.cells[u].size.1 + pad);
                    }
                }
            }
            for &i in row {
                bottom = bottom.max(poses[i].y + self.g.cells[i].size.1);
            }
        }
        bottom + border
    }

    // The downward pass puts all slack below a stack. Let each
    // bank give a third of its spare rows back to the aisle above
    // it, keeping every existing clearance up to its nominal value.
    // Use the old geometry to identify neighbours, and the new one
    // to bound each move. The envelope cannot grow.
    fn distribute(&self, poses: &mut [Pose], height: i32) {
        let Some(gap) = self.clearance else {
            return;
        };
        let initial = poses.to_vec();
        let mut order = (0..poses.len()).collect::<Vec<_>>();
        order.sort_unstable_by_key(|&i| (poses[i].y, poses[i].x));
        for (v, &i) in order.iter().enumerate().rev() {
            let p = initial[i];
            let (w, h) = self.g.cells[i].size;
            let bottom = p.y + h;
            let mut free = height - self.shape.border - bottom;
            for &j in &order[v + 1..] {
                let q = initial[j];
                if q.y < bottom || q.x >= p.x + w + gap || p.x >= q.x + self.g.cells[j].size.0 + gap
                {
                    continue;
                }
                let target = match (p.flip, q.flip) {
                    (true, false) => self.shape.aisle,
                    (false, true) => self.back,
                    _ => (self.shape.aisle + self.back + 1) / 2,
                };
                free = free.min(poses[j].y - bottom - target.min(q.y - bottom));
            }
            poses[i].y += free.max(0) / 3;
        }
    }

    fn locate(&self, field: &Field, poses: &mut [Pose]) -> Point {
        let g = self.g;
        let s = self.shape;
        let len = |row: &[usize]| row.iter().map(|&i| self.slots[i].width).sum::<i32>();
        let depth = |row: &[usize]| row.iter().map(|&i| g.cells[i].size.1).max().unwrap();
        let width = field.rows.iter().map(|row| len(row)).max().unwrap();
        let mut face = s.border;
        for (k, row) in field.rows.iter().enumerate() {
            let flip = k % 2 == 0;
            let w = len(row);
            let mut current = 0;
            for &i in row {
                let slot = self.slots[i];
                let slack = if w == width {
                    0
                } else {
                    (i64::from(width - w) * i64::from(current) / i64::from(w)) as i32
                };
                poses[i] = Pose {
                    x: s.border + current + slack + slot.pad,
                    y: 0,
                    flip,
                    // Moving a sorter across an aisle must rotate its
                    // off-centre chute with the rest of the bank.
                    mirror: if self.chute[i] { flip } else { field.mirror[i] },
                };
                current += slot.width;
            }
            if self.clearance.is_some() {
                continue;
            }
            if k == 0 {
                face += depth(row);
            } else if flip {
                // Back-to-back groups can interleave. Only intersecting
                // horizontal projections need their combined depth.
                let other = &field.rows[k - 1];
                let mut clearance = depth(other).max(depth(row));
                let mut start = 0;
                for &i in row {
                    let left = poses[i].x;
                    let (a, h) = g.cells[i].size;
                    while start < other.len()
                        && poses[other[start]].x + g.cells[other[start]].size.0 + 2 <= left
                    {
                        start += 1;
                    }
                    for &j in &other[start..] {
                        if poses[j].x >= left + a + 2 {
                            break;
                        }
                        clearance = clearance.max(h + g.cells[j].size.1);
                    }
                }
                face += clearance + self.back;
            } else {
                face += s.aisle;
            }
            for &i in row {
                poses[i].y = face - if flip { g.cells[i].size.1 } else { 0 };
            }
            if k + 1 == field.rows.len() && !flip {
                face += depth(row);
            }
        }
        let height = self
            .clearance
            .map_or_else(|| face + s.border, |gap| self.tuck(field, poses, gap));
        (width + 2 * s.border - s.gap, height)
    }
}

/// Threshold accepting with a shrinking allowance. The score guides the
/// search only. A real junction, pipe, belt and power solution is required
/// before the candidate can take part in the area comparison.
pub(super) fn refine(
    objective: &Objective<'_>,
    shape: arrange::Shape,
    seed: u32,
    back: i32,
    budget: usize,
) -> Option<Proposal> {
    let g = objective.g;
    let slots: Vec<_> = g
        .cells
        .iter()
        .map(|c| {
            let mut slot = shape;
            if objective.contour.is_some_and(|s| s.try_internal_pole(c)) {
                slot.power = None;
            }
            arrange::slot(c, slot)
        })
        .collect();
    let (mut poses, _) = arrange::place_sized(g, shape, 12, feedback::Scope::Common, &slots);
    let mut field = Field::from_poses(g, &poses);
    if field.rows.len() != shape.rows {
        return None;
    }
    let mut trial = field.clone();
    let mut work = poses.clone();
    let model = Model {
        g,
        shape,
        slots,
        chute: g
            .cells
            .iter()
            .map(|c| c.a.plan.branches.iter().any(|b| b.is_direct_drop))
            .collect(),
        clearance: objective.contour.map(|s| s.clearance),
        faces: if objective.contour.is_some_and(|s| s.tight) {
            // With through belts, leave a turn on the service side for
            // the return path too. When both sides actually receive
            // goods, each aisle services only its own bank.
            let double = g
                .cells
                .iter()
                .any(|c| c.pins.iter().any(|p| p.face == South && !p.out));
            g.cells.iter().map(|c| Pressure::new(c, double)).collect()
        } else {
            vec![]
        },
        back,
    };
    let mut rng = Random::new(seed);
    let mut size = model.locate(&field, &mut poses);
    let mut current = objective.score(&poses, size);
    let mut best = current;
    for k in 0..budget {
        if !trial.step(&field, &mut rng) {
            continue;
        }
        let dims = model.locate(&trial, &mut work);
        let cost = objective.score(&work, dims);
        let allowance = 1600 * (budget - k) / budget;
        if cost <= current || cost - current <= rng.index(allowance + 1) as i64 {
            std::mem::swap(&mut field, &mut trial);
            current = cost;
            if cost < best {
                best = cost;
                poses.copy_from_slice(&work);
                size = dims;
            }
        }
    }
    if objective.contour.is_some_and(|s| s.distribute) {
        model.distribute(&mut poses, size.1);
        best = objective.score(&poses, size);
    }
    Some(Proposal {
        poses,
        size,
        score: best,
    })
}
