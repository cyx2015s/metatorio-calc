//! Contact caches for one negotiated-congestion search.
use super::{Direction, PipeStep, RoutedPipeNet, UnifiedBeltNet, dir_to_idx};
use crate::belt_routing::{BeltPort, RouteStep, RoutedNet};

/// Neighbour checks only need to know whether a different fluid is present.
/// Distinct global track IDs must stay distinct even on a very large bus.
#[derive(Clone, Copy, Default)]
enum FluidContact {
    #[default]
    Empty,
    One(usize),
    Mixed,
}

impl FluidContact {
    fn add(&mut self, id: usize) {
        *self = match *self {
            Self::Empty => Self::One(id),
            Self::One(old) if old == id => *self,
            _ => Self::Mixed,
        };
    }

    fn conflicts(self, id: usize) -> bool {
        match self {
            Self::Empty => false,
            Self::One(other) => other != id,
            Self::Mixed => true,
        }
    }
}

/// Record which fluids a prospective tile would *touch*. Each placed
/// plain pipe contributes to four neighbours and a tunnel mouth only
/// to the neighbour it faces. A* then needs one lookup per candidate.
pub(super) struct FluidNeighbors<'a> {
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    boundary: &'a [(i32, i32, usize)],
    plain: Vec<FluidContact>,
    openings: Vec<[FluidContact; 4]>,
}

impl<'a> FluidNeighbors<'a> {
    pub fn new(
        left: i32,
        top: i32,
        width: usize,
        height: usize,
        boundary: &'a [(i32, i32, usize)],
        active: bool,
    ) -> Self {
        let cells = if active { width * height } else { 0 };
        let mut result = Self {
            left,
            top,
            width,
            height,
            boundary,
            plain: vec![FluidContact::Empty; cells],
            openings: vec![[FluidContact::Empty; 4]; cells],
        };
        if active {
            result.seed();
        }
        result
    }
    fn expose(&mut self, x: i32, y: i32, facing: Direction, fid: usize) {
        let (dx, dy) = facing.delta();
        let x = (x + dx - self.left) as usize;
        let y = (y + dy - self.top) as usize;
        if x >= self.width || y >= self.height {
            return;
        }
        let i = y * self.width + x;
        self.plain[i].add(fid);
        self.openings[i][dir_to_idx(facing.opposite()) as usize].add(fid);
    }
    fn pipe(&mut self, x: i32, y: i32, fid: usize) {
        for dir in [
            Direction::North,
            Direction::East,
            Direction::South,
            Direction::West,
        ] {
            self.expose(x, y, dir, fid);
        }
    }
    fn seed(&mut self) {
        for &(x, y, fid) in self.boundary {
            self.pipe(x, y, fid);
        }
    }
    pub fn add(&mut self, route: &RoutedPipeNet) {
        for &step in &route.steps {
            match step {
                PipeStep::Pipe { x, y } => self.pipe(x, y, route.fluid_id),
                PipeStep::Underground {
                    x0,
                    y0,
                    x1,
                    y1,
                    travel,
                } => {
                    self.expose(x0, y0, travel.opposite(), route.fluid_id);
                    self.expose(x1, y1, travel, route.fluid_id);
                }
            }
        }
    }
    // A mixed cell cannot be decremented losslessly. Rebuild on rip-up,
    // then register each newly routed net exactly once.
    pub fn rebuild(&mut self, routes: &[Option<RoutedPipeNet>]) {
        self.plain.fill(FluidContact::Empty);
        self.openings.fill([FluidContact::Empty; 4]);
        self.seed();
        for route in routes.iter().flatten() {
            self.add(route);
        }
    }
    pub fn plain(&self, i: usize, fid: usize) -> bool {
        self.plain[i].conflicts(fid)
    }
    pub fn mouth(&self, i: usize, d: Direction, fid: usize) -> bool {
        self.openings[i][dir_to_idx(d) as usize].conflicts(fid)
    }
}

type Point = (i32, i32);
type Contact = (usize, Option<usize>, Point);

#[derive(Clone, Copy)]
struct Tile {
    net: Option<usize>,
    dir: Direction,
    port: BeltPort,
}

/// Fixed belts may feed a route from one cell outside the channel.
/// The padded border permits all four neighbour reads at the edge.
/// Dynamic cells are disjoint from fixed obstacles. During negotiation
/// multiple nets can overlap, so keep the last visit to a cell.
pub(super) struct BeltContacts {
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    tiles: Vec<Option<Tile>>,
    touched: Vec<(Point, usize)>,
    contacts: Vec<Contact>,
}

impl BeltContacts {
    pub fn new(left: i32, top: i32, width: usize, height: usize) -> Self {
        let (width, height) = (width + 2, height + 2);
        Self {
            left: left - 1,
            top: top - 1,
            width,
            height,
            tiles: vec![None; width * height],
            touched: Vec::new(),
            contacts: Vec::new(),
        }
    }
    pub fn fixed(&mut self, x: i32, y: i32, dir: Direction, port: BeltPort) {
        let x = (x - self.left) as usize;
        let y = (y - self.top) as usize;
        if x < self.width && y < self.height {
            self.tiles[y * self.width + x] = Some(Tile {
                net: None,
                dir,
                port,
            });
        }
    }
    fn place(&mut self, x: i32, y: i32, dir: Direction, port: BeltPort, net: usize) {
        let i = (y - self.top) as usize * self.width + (x - self.left) as usize;
        let old = self.tiles[i].replace(Tile {
            net: Some(net),
            dir,
            port,
        });
        if old.is_none() {
            self.touched.push(((x, y), i));
        }
        debug_assert!(old.is_none_or(|tile| tile.net.is_some()));
    }
    pub fn scan(
        &mut self,
        routes: &[Option<RoutedNet>],
        nets: &[UnifiedBeltNet],
    ) -> impl Iterator<Item = Contact> + '_ {
        self.contacts.clear();
        for (net, route) in routes.iter().enumerate() {
            let Some(route) = route else {
                continue;
            };
            for &step in &route.steps {
                match step {
                    RouteStep::Surface { x, y, dir } => {
                        self.place(x, y, dir, BeltPort::Surface, net)
                    }
                    RouteStep::Underground {
                        x0,
                        y0,
                        x1,
                        y1,
                        dir,
                    } => {
                        self.place(x0, y0, dir, BeltPort::UndergroundInput, net);
                        self.place(x1, y1, dir, BeltPort::UndergroundOutput, net);
                    }
                }
            }
        }
        for &(p, i) in &self.touched {
            let tile = self.tiles[i].unwrap();
            let src = tile.net.unwrap();
            let net = &nets[src].net;
            let (dx, dy) = tile.dir.delta();
            let t = (p.0 + dx, p.1 + dy);
            let j = (t.1 - self.top) as usize * self.width + (t.0 - self.left) as usize;
            if let Some(dest) = self.tiles[j]
                && dest.net != Some(src)
                && tile.port.connects_to(tile.dir, dest.port, dest.dir)
            {
                if dest.net.is_some() {
                    self.contacts.push((src, dest.net, t));
                } else if p != net.end || tile.dir != net.end_dir {
                    self.contacts.push((src, None, p));
                }
            }
            // Incoming connections from other routed cells are covered
            // by their outgoing checks. Inspect only fixed neighbours here.
            for (k, d) in [
                (i + self.width, Direction::North),
                (i - 1, Direction::East),
                (i - self.width, Direction::South),
                (i + 1, Direction::West),
            ] {
                if let Some(fixed) = self.tiles[k]
                    && fixed.net.is_none()
                    && fixed.dir == d
                    && (p != net.start || d != net.start_dir)
                    && fixed.port.connects_to(d, tile.port, tile.dir)
                {
                    self.contacts.push((src, None, p));
                }
            }
        }
        for (_, i) in self.touched.drain(..) {
            self.tiles[i] = None;
        }
        self.contacts.iter().copied()
    }
}

#[test]
fn fluid_track_ids_do_not_wrap_after_sixty_four() {
    let mut c = FluidContact::Empty;
    c.add(3);
    c.add(3);
    assert!(!c.conflicts(3));
    assert!(c.conflicts(67));
    c.add(67);
    assert!(c.conflicts(3));
    assert!(c.conflicts(67));
}

#[test]
fn only_exposed_pipe_sides_mix_and_ripup_restores_boundary_contacts() {
    // A boundary anchor west of the box exposes (0,0). The first
    // mouth of a horizontal tunnel also faces that tile from the east.
    let mut field = FluidNeighbors::new(0, 0, 6, 2, &[(-1, 0, 2)], true);
    let row = RoutedPipeNet {
        fluid_id: 66,
        steps: vec![PipeStep::Underground {
            x0: 1,
            y0: 0,
            x1: 4,
            y1: 0,
            travel: Direction::East,
        }],
    };
    field.add(&row);
    assert!(field.plain(0, 2) && field.plain(0, 66));
    assert!(field.mouth(0, Direction::East, 2));
    assert!(!field.mouth(0, Direction::East, 66));
    assert!(field.mouth(0, Direction::West, 66));
    assert!(!field.mouth(0, Direction::West, 2));
    assert!(!field.plain(2, 2) && !field.plain(7, 2));
    assert!(field.plain(5, 2) && !field.plain(5, 66));
    field.rebuild(&[]);
    assert!(!field.plain(0, 2) && field.plain(0, 66));
    assert!(!field.plain(5, 2));
}

#[test]
fn dense_crossings_agree_with_sparse_scan_after_repeated_ripup() {
    use crate::layout::{GridBuilder, LayoutOptions};
    use crate::pathfinder::{ChannelNet, crossing_contacts};
    let mut grid = GridBuilder::new();
    let spec = LayoutOptions::default().effective_belt_spec();
    let mut contacts = BeltContacts::new(-2, -2, 5, 5);
    for (x, y, dir) in [
        (-3, 0, Direction::East),
        (3, 0, Direction::East),
        (0, -3, Direction::South),
        (0, 3, Direction::North),
    ] {
        grid.place_belt_spec(&spec, x, y, dir).unwrap();
        contacts.fixed(x, y, dir, BeltPort::Surface);
    }
    // The border entry and exit of the first route are intentional.
    // Include overlaps during congestion and arbitrary transient turns.
    let nets: Vec<_> = (0..4)
        .map(|i| ChannelNet {
            start: (-2, i),
            end: (2, i),
            start_dir: Direction::East,
            end_dir: Direction::East,
        })
        .collect();
    let specs: Vec<_> = nets
        .iter()
        .map(|net| UnifiedBeltNet {
            net: net.clone(),
            prefer_y: None,
            splitter_refs: vec![],
        })
        .collect();
    let mut seed = 41u32;
    let mut pick = |n: u32| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) % n
    };
    let mut count = 0;
    for iteration in 0..100 {
        let mut routes = vec![None; nets.len()];
        for entry in &mut routes[..iteration % 5] {
            let mut steps = vec![];
            for _ in 0..8 {
                let x = pick(5) as i32 - 2;
                let y = pick(5) as i32 - 2;
                let dir = super::idx_to_dir(pick(4) as u8);
                let (dx, dy) = dir.delta();
                let (x1, y1) = (x + 2 * dx, y + 2 * dy);
                steps.push(if pick(2) == 0 && x1.abs() <= 2 && y1.abs() <= 2 {
                    RouteStep::Underground {
                        x0: x,
                        y0: y,
                        x1,
                        y1,
                        dir,
                    }
                } else {
                    RouteStep::Surface { x, y, dir }
                });
            }
            *entry = Some(RoutedNet { steps });
        }
        let mut sparse = crossing_contacts(&routes, &nets, &grid, &spec);
        let mut dense: Vec<_> = contacts.scan(&routes, &specs).collect();
        count += sparse.len();
        dense.sort_unstable();
        sparse.sort_unstable();
        assert_eq!(dense, sparse, "round {iteration}");
    }
    assert!(count > 100);
}
