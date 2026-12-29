//! Optional whole-installation constraints, shared by every packer. Work on
//! completed layouts, so all belts, fluid mouths, poles and circuit readers
//! participate in both the search and the final check.
use super::{Candidate, MAX_AREA};
use crate::{
    Blueprint, FluidPortRegistry, InputSide, LayoutOptions, LayoutReport, ProductionPort,
    RoboportSpec,
    schema::{BlueprintEntity, Direction, Direction::*},
    topology::{Geometry, dir, step as advance},
};

mod construction;
mod intakes;
mod storage;

type Tile = (i32, i32);
type Rect = (i32, i32, i32, i32);
const DIRECTIONS: [Direction; 4] = [North, East, South, West];

fn cells((x, y, w, h): Rect) -> impl Iterator<Item = Tile> {
    (y..y + h).flat_map(move |b| (x..x + w).map(move |a| (a, b)))
}

fn inlets(l: &LayoutReport) -> impl Iterator<Item = &ProductionPort> {
    l.item_ports
        .iter()
        .chain(&l.fluid_ports)
        .filter(|p| !p.output)
}

fn outlets(l: &LayoutReport) -> impl Iterator<Item = &ProductionPort> {
    l.item_ports.iter().filter(|p| p.output)
}

#[derive(Clone, Copy, Default)]
struct Edges {
    input: Option<Direction>,
    output: Option<Direction>,
}

impl Edges {
    fn contains(self, d: Direction) -> bool {
        self.input == Some(d) || self.output == Some(d)
    }

    fn expand(self, mut base: Bounds, depth: i32) -> Bounds {
        for d in DIRECTIONS {
            if self.contains(d) {
                base = base.expand(d, depth);
            }
        }
        base
    }

    fn goal(self, port: &ProductionPort, fluid: bool) -> Option<Direction> {
        if !port.output {
            self.input
        } else if fluid {
            None
        } else {
            self.output
        }
    }

    fn requests(self, l: &LayoutReport) -> impl Iterator<Item = (&ProductionPort, Direction)> {
        inlets(l)
            .filter_map(move |p| Some((p, self.input?)))
            .chain(outlets(l).filter_map(move |p| Some((p, self.output?))))
    }

    fn perimeter(self, l: &LayoutReport) -> Bounds {
        let base = Bounds::of(l);
        self.requests(l).fold(base, |b, (p, d)| {
            if base.aligned(p, d) {
                return b;
            }
            let (x, y) = advance(p.tile(), p.side, 1);
            b.add((x, y, 1, 1))
        })
    }

    fn rotate(self, turn: Direction) -> Self {
        let rotate = |d| crate::fluid_ports::rotate_direction(d, turn);
        Self {
            input: self.input.map(rotate),
            output: self.output.map(rotate),
        }
    }

    /// Choose a whole-factory turn once. A second fixed edge must imply
    /// the same turn. The two automatic groups can choose independently.
    fn choices(l: &LayoutReport, opts: &LayoutOptions) -> Vec<(Self, Direction)> {
        let choices = |active| {
            if active {
                DIRECTIONS.map(Some).to_vec()
            } else {
                vec![None]
            }
        };
        let ins = choices(opts.input_side != InputSide::Any && inlets(l).next().is_some());
        let outs = choices(opts.output_side != InputSide::Any && outlets(l).next().is_some());
        let mut pairs = vec![];
        for input in ins {
            for &output in &outs {
                let edges = Self { input, output };
                if let Some(turn) = DIRECTIONS.into_iter().find(|&turn| {
                    let rotated = edges.rotate(turn);
                    rotated
                        .input
                        .is_none_or(|d| opts.input_side.directions().contains(&d))
                        && rotated
                            .output
                            .is_none_or(|d| opts.output_side.directions().contains(&d))
                }) {
                    pairs.push((edges, turn));
                }
            }
        }
        pairs
    }
}

/// Inclusive tile coordinates as in LayoutReport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bounds(i32, i32, i32, i32);
impl Bounds {
    fn of(l: &LayoutReport) -> Self {
        let (x, y, u, v) = l.bounding_box;
        Self(x, y, u, v)
    }
    fn rect(self) -> Rect {
        (self.0, self.1, self.2 - self.0 + 1, self.3 - self.1 + 1)
    }
    fn area(self) -> i64 {
        let (_, _, w, h) = self.rect();
        i64::from(w) * i64::from(h)
    }
    fn add(self, (x, y, w, h): Rect) -> Self {
        Self(
            self.0.min(x),
            self.1.min(y),
            self.2.max(x + w - 1),
            self.3.max(y + h - 1),
        )
    }
    fn fits(self, opts: &LayoutOptions) -> bool {
        let (_, _, w, h) = self.rect();
        w > 0
            && h > 0
            && self.area() <= MAX_AREA
            && w as u32 <= opts.search.max_width.unwrap_or(u32::MAX)
            && h as u32 <= opts.search.max_height.unwrap_or(u32::MAX)
    }
    fn contains(self, (x, y): Tile) -> bool {
        x >= self.0 && x <= self.2 && y >= self.1 && y <= self.3
    }
    fn distance(self, (x, y): Tile, d: Direction) -> i32 {
        match d {
            North => y - self.1,
            East => self.2 - x,
            South => self.3 - y,
            West => x - self.0,
        }
    }
    fn expand(self, side: Direction, delta: i32) -> Self {
        let (dx, dy) = side.delta();
        Self(
            self.0 + delta * dx.min(0),
            self.1 + delta * dy.min(0),
            self.2 + delta * dx.max(0),
            self.3 + delta * dy.max(0),
        )
    }
    fn aligned(self, p: &ProductionPort, side: Direction) -> bool {
        p.side == side && self.distance(p.tile(), side) == 0 && self.contains(p.tile())
    }
    fn set(self, c: &mut Candidate) {
        c.layout.bounding_box = (self.0, self.1, self.2, self.3);
        c.layout.total_entities = c.blueprint.entities.len();
        c.layout.total_wires = c.blueprint.wires.len();
    }
}

fn next_id(bp: &Blueprint) -> u32 {
    bp.entities
        .iter()
        .map(|e| e.entity_number)
        .max()
        .unwrap_or(0)
        + 1
}

fn network(centres: &[(f64, f64)], spec: &RoboportSpec) -> bool {
    if centres.is_empty() {
        return false;
    }
    let mut linked = vec![false; centres.len()];
    linked[0] = true;
    let mut todo = vec![0];
    while let Some(i) = todo.pop() {
        let (x, y) = centres[i];
        for (j, &(a, b)) in centres.iter().enumerate() {
            if !linked[j] && (a - x).abs().max((b - y).abs()) <= 2. * spec.connection_distance {
                linked[j] = true;
                todo.push(j);
            }
        }
    }
    linked.into_iter().all(|v| v)
}

pub(crate) fn verify(
    bp: &Blueprint,
    opts: &LayoutOptions,
    layout: Option<&LayoutReport>,
    prototypes: Option<&FluidPortRegistry>,
    rect: impl Fn(&BlueprintEntity) -> Rect,
) -> Vec<String> {
    if !enabled(opts) && layout.is_none_or(|l| l.output_chests.is_empty()) {
        return vec![];
    }
    let mut errors = Vec::new();
    let count = if opts.include_sandbox_io || opts.include_port_labels {
        layout.and_then(|l| l.production_entities)
    } else {
        None
    }
    .unwrap_or(bp.entities.len());
    let Some(prod) = bp.entities.get(..count).filter(|v| !v.is_empty()) else {
        return vec!["缺少生产实体，无法验证厂区范围".into()];
    };
    let bounds = prod
        .iter()
        .map(&rect)
        .fold(Bounds(i32::MAX, i32::MAX, i32::MIN, i32::MIN), Bounds::add);
    if !bounds.fits(opts) {
        errors.push("生产占地超出场地限制".into());
    }
    if let Some(l) = layout
        && (opts.input_side != InputSide::Any || opts.output_side != InputSide::Any)
    {
        if opts.input_side != InputSide::Any
            && !opts
                .input_side
                .directions()
                .iter()
                .any(|&d| inlets(l).all(|p| bounds.aligned(p, d)))
        {
            errors.push("物品和流体输入未全部位于指定边界".into());
        }
        if opts.output_side != InputSide::Any
            && !opts
                .output_side
                .directions()
                .iter()
                .any(|&d| outlets(l).all(|p| bounds.aligned(p, d)))
        {
            errors.push("输出传送带未全部位于指定边界".into());
        }
        let spec = opts.effective_belt_spec();
        let ports = l
            .item_ports
            .iter()
            .map(|p| (p, false))
            .chain(l.fluid_ports.iter().map(|p| (p, true)));
        for (p, fluid) in ports.filter(|(p, fluid)| {
            if p.output {
                !fluid && opts.output_side != InputSide::Any
            } else {
                opts.input_side != InputSide::Any
            }
        }) {
            if !prod.iter().any(|e| {
                let (x, y, w, h) = rect(e);
                if !(x..x + w).contains(&p.x) || !(y..y + h).contains(&p.y) {
                    return false;
                }
                if !fluid {
                    (e.name == spec.belt_name
                        || e.name == spec.splitter_name
                        || e.name == spec.underground_name)
                        && dir(e) == p.travel()
                        && e.io_type.as_deref() != Some(if p.output { "input" } else { "output" })
                } else {
                    prototypes.is_some_and(|r| {
                        r.pipes.is_pipe(&e.name)
                            || (r.pipes.is_underground(&e.name) && dir(e) == p.side)
                            || (r.pipes.is_pump(&e.name) && dir(e) == p.travel())
                    })
                }
            }) {
                errors.push(format!(
                    "{} 在 {:?} 缺少方向匹配的接驳实体",
                    p.resource,
                    p.tile()
                ));
            }
        }
    }
    if let Some(spec) = &opts.roboport {
        if let Some(meta) = prototypes
            && !meta.roboports.contains(spec)
        {
            errors.push("机器人指令平台参数与原型不一致".into());
            return errors;
        }
        let centres: Vec<_> = prod
            .iter()
            .filter(|e| e.name == spec.name)
            .map(|e| (e.position.x, e.position.y))
            .collect();
        if !network(&centres, spec) || layout.is_some_and(|l| l.total_roboports != centres.len()) {
            errors.push("机器人指令平台缺失或未连成同一网络".into());
        }
        // Test each occupied tile independently. Neither a bounding box
        // supplied by a caller nor a connected logistics network proves this.
        let targets = if opts.include_sandbox_io {
            prod
        } else {
            &bp.entities
        };
        if let Some((x, y)) = targets.iter().flat_map(|e| cells(rect(e))).find(|&(x, y)| {
            !centres.iter().any(|&(a, b)| {
                (x as f64 + 0.5 - a).abs().max((y as f64 + 0.5 - b).abs())
                    < spec.construction_radius
            })
        }) {
            errors.push(format!("({x}, {y}) 不在机器人指令平台的建筑范围内"));
        }
    }
    errors
}

/// Rotate the installation as a rigid body about the tile-grid origin.
/// No mirroring, lane swap or rewiring. A rectangular non-rotating entity
/// can prevent a quarter turn, in which case route the requested side
/// directly. The same verifier checks both cases before selection.
fn orient(mut c: Candidate, turn: Direction, opts: &LayoutOptions) -> Option<Candidate> {
    use crate::fluid_ports::{rotate_direction, rotate_offset};
    if turn == North {
        return Some(c);
    }
    let quarter = matches!(turn, East | West);
    let tile = |(x, y): Tile| {
        let (u, v) = rotate_offset((x as f64 + 0.5, y as f64 + 0.5), turn);
        (u.floor() as i32, v.floor() as i32)
    };
    let rect = |(x, y, u, v): Rect| {
        let a = tile((x, y));
        let b = tile((u, v));
        (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
    };
    let geom = Geometry::new(&c.plan, opts);
    for e in &mut c.blueprint.entities {
        let (_, _, w, h) = geom.rect(e);
        (e.position.x, e.position.y) = rotate_offset((e.position.x, e.position.y), turn);
        if let Some(d) = e.direction {
            e.direction = Some(rotate_direction(Direction::from_u8(d)?, turn).as_u8());
        }
        if quarter {
            let (_, _, new_w, new_h) = geom.rect(e);
            if (new_w, new_h) != (h, w) {
                return None;
            }
        }
    }
    let l = &mut c.layout;
    for b in &mut l.branch_layouts {
        let (t, bottom) = b.machine_rows?;
        let (left, top, right, end) = rect((b.x_start, t, b.x_end, bottom));
        (b.x_start, b.x_end, b.machine_rows) = (left, right, Some((top, end)));
    }
    for p in l.item_ports.iter_mut().chain(&mut l.fluid_ports) {
        (p.x, p.y) = tile(p.tile());
        p.side = rotate_direction(p.side, turn);
    }
    for p in l.fluid_intake_anchors.values_mut() {
        *p = tile(*p);
    }
    l.bounding_box = rect(l.bounding_box);
    Some(c)
}

/// A compact raw solution can need more space for a site than its runner
/// up. Retain several different perimeter arrangements until routing and
/// construction coverage have both been charged to the footprint.
#[derive(Default)]
pub(super) struct Alternatives(std::cell::RefCell<Vec<Candidate>>);

fn lower_bound(c: &Candidate, opts: &LayoutOptions) -> i64 {
    if opts.input_side == InputSide::Any && opts.output_side == InputSide::Any {
        return c.layout.area();
    }
    Edges::choices(&c.layout, opts)
        .into_iter()
        .map(|(edges, _)| edges.perimeter(&c.layout).area())
        .min()
        .unwrap_or(MAX_AREA)
}

impl Alternatives {
    pub(super) fn record(&self, c: &Candidate, opts: &LayoutOptions) {
        if !enabled(opts) {
            return;
        }
        let mut pool = self.0.borrow_mut();
        let key = |q: &Candidate| (lower_bound(q, opts), q.layout.compact_score());
        let k = key(c);
        let limit = if c.blueprint.entities.len() > 4000 {
            3
        } else {
            8
        };
        // Port permutations of one small box can crowd out every
        // layout with room for a station. Keep the ordinary shortlist
        // intact, plus a few representatives of different dimensions.
        let extra = if opts.roboport.is_some() {
            limit / 2
        } else {
            0
        };
        if pool.len() >= limit
            && key(&pool[limit - 1]) <= k
            && (extra == 0
                || pool
                    .iter()
                    .any(|q| q.layout.dimensions() == c.layout.dimensions() && key(q) <= k)
                || pool.len() == limit + extra && key(pool.last().unwrap()) <= k)
        {
            return;
        }
        let pins = |p: &ProductionPort| {
            (
                p.side,
                p.tile(),
                p.output && opts.boxed_outputs.contains(&p.resource),
            )
        };
        if let Some(idx) = pool.iter().position(|q| {
            q.layout.bounding_box == c.layout.bounding_box
                && inlets(&q.layout).map(pins).eq(inlets(&c.layout).map(pins))
                && (opts.output_side == InputSide::Any && opts.boxed_outputs.is_empty()
                    || outlets(&q.layout)
                        .map(pins)
                        .eq(outlets(&c.layout).map(pins)))
        }) {
            if key(&pool[idx]) <= k {
                return;
            }
            pool.remove(idx);
        }
        let idx = pool.partition_point(|q| key(q) <= k);
        pool.insert(idx, c.clone());
        let mut i = limit;
        while i < pool.len() && i < limit + extra {
            let size = pool[i].layout.dimensions();
            if pool[..i].iter().any(|q| q.layout.dimensions() == size) {
                pool.remove(i);
            } else {
                i += 1;
            }
        }
        pool.truncate(limit + extra);
    }

    pub(super) fn finish(
        self,
        opts: &LayoutOptions,
        store: &metatorio_data::store::PrototypeStore,
        ports: &FluidPortRegistry,
    ) -> Result<(Candidate, crate::VerificationReport), String> {
        let mut best: Option<(Candidate, crate::VerificationReport)> = None;
        let mut reason = None;
        let options = LayoutOptions {
            include_port_labels: false,
            include_sandbox_io: false,
            ..opts.clone()
        };
        let ceiling = std::cell::Cell::new(MAX_AREA + 1);
        let mut review = |next: &Candidate| {
            if best
                .as_ref()
                .is_some_and(|(a, _)| a.layout.compact_score() <= next.layout.compact_score())
            {
                return true;
            }
            let v = crate::verify_generated(
                &next.blueprint,
                &options,
                &next.plan,
                &next.layout,
                store,
                ports,
            );
            if !v.routing_passed() {
                reason = v
                    .site_errors
                    .first()
                    .or(v.item_transport_errors.first())
                    .or(v.fluid_transport_errors.first())
                    .or(v.invalid_wires.first())
                    .cloned();
                return false;
            }
            ceiling.set(next.layout.area());
            best = Some((next.clone(), v));
            true
        };
        let mut admit = |c: &Candidate, edges: Edges| {
            let Some(r) = &opts.roboport else {
                return review(c);
            };
            if c.layout.area() > ceiling.get() {
                return true;
            }
            let accepted = construction::install(c, opts, r, edges, &[])
                .as_ref()
                .is_some_and(&mut review);
            // Preserve the old grid unless it prevents a fit or enlarges
            // the installation. A failed rewire never loses the first fit.
            if (!accepted || c.layout.area() < ceiling.get())
                && let Some(moved) = construction::refit(c, opts, r, edges, store, ports)
                && review(&moved)
            {
                return true;
            }
            accepted
        };
        for c in self
            .0
            .into_inner()
            .into_iter()
            .flat_map(|c| storage::variants(c, opts, ports))
        {
            if c.layout.area() > ceiling.get() {
                continue;
            }
            let base = Bounds::of(&c.layout);
            let mut choices = Edges::choices(&c.layout, opts);
            choices.sort_by_key(|&(edges, turn)| {
                (
                    edges
                        .requests(&c.layout)
                        .filter(|(p, d)| !base.aligned(p, *d))
                        .count(),
                    turn != North,
                )
            });
            for (edges, turn) in choices {
                let target = edges.rotate(turn);
                let mut raw = opts.clone();
                if matches!(turn, East | West) {
                    std::mem::swap(&mut raw.search.max_width, &mut raw.search.max_height);
                }
                if !base.fits(&raw) {
                    continue;
                }
                if edges.requests(&c.layout).all(|(p, d)| base.aligned(p, d)) {
                    if let Some(rotated) = orient(c.clone(), turn, opts) {
                        admit(&rotated, target);
                    }
                    continue;
                }
                let min = edges.perimeter(&c.layout);
                if min.area() > ceiling.get() || !min.fits(&raw) {
                    continue;
                }
                let mut found = false;
                for depth in [0, 1, 2, 4] {
                    if edges.expand(base, depth).area() > ceiling.get() {
                        break;
                    }
                    for order in 0..4 {
                        if let Some(q) = intakes::route(&c, &raw, ports, edges, depth, order)
                            && let Some(q) = orient(q, turn, opts)
                            && admit(&q, target)
                        {
                            found = true;
                            break;
                        }
                    }
                    if found {
                        break;
                    }
                }
            }
        }
        best.ok_or_else(|| {
            let mut needs = vec![];
            if opts.input_side != InputSide::Any {
                needs.push("物品和流体同侧进料");
            }
            if opts.output_side != InputSide::Any {
                needs.push("成品带同侧输出");
            }
            if !opts.boxed_outputs.is_empty() {
                needs.push("目标装箱");
            }
            if opts.roboport.is_some() {
                needs.push("机器人指令平台建筑覆盖及联网供电");
            }
            let request = needs.join("、");
            let detail = reason.map(|s| format!(" 校验信息 {s}")).unwrap_or_default();
            format!(
                "未在当前场地限制内找到满足{request}的布局。请尝试放宽宽高限制或调整设备。{detail}"
            )
        })
    }
}

pub(super) fn needs_routing_or_coverage(opts: &LayoutOptions) -> bool {
    opts.input_side != InputSide::Any
        || opts.output_side != InputSide::Any
        || opts.roboport.is_some()
}

pub(super) fn enabled(opts: &LayoutOptions) -> bool {
    needs_routing_or_coverage(opts) || !opts.boxed_outputs.is_empty()
}
