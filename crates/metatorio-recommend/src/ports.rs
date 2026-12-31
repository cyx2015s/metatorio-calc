//! A catalog lookup is not a feasibility proof. Test the actual port keys
//! (including one-way conversion edges) and report any extra conditions.
use super::*;
use metatorio_core::{
    BoilerMechanic, FusionGeneratorMechanic, GeneratorMechanic, Location, ProcessKey,
    ReactorMechanic, Temperature,
    expand::{Movement, Terminal, expand_one, preview_at, recipe_fluid_outlet},
    mechanic::MechanicComponents,
    process::{FrozenProcess, ItemRoute},
};
use metatorio_data::{
    BoilerComponent, BurnerGeneratorComponent, FluidComponent, FusionGeneratorComponent,
    FusionReactorComponent, GeneratorComponent,
    fusion::{DEFAULT_REACTOR_NEIGHBOURS, fusion_temperature},
    store::PrototypeRecord,
    types::BoilerMode,
};
use metatorio_runtime::SelectionEdit;
use metatorio_runtime::TemperatureEdit;
use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Route {
    Direct,
    Cool,
    Missing,
}

impl Route {
    fn note(self) -> &'static str {
        match self {
            Self::Direct => "",
            Self::Cool => "需要降温转换，请核对余热去向。",
            Self::Missing => "流体原型不完整，仅按名称匹配，无法确认温度和出力。",
        }
    }
}

// A fixed source may cool into an interval. An uncertain supply
// must fit in full and cannot promise an endpoint.
fn route(from: [Temperature; 2], to: [Temperature; 2]) -> Option<Route> {
    if from[0] > from[1] || to[0] > to[1] {
        None
    } else if from[0] >= to[0] && from[1] <= to[1] {
        Some(Route::Direct)
    } else if from[0] == from[1] && from[0] > to[1] {
        Some(Route::Cool)
    } else {
        None
    }
}

// Probe rows are reused across working points. Keep only the borrowed
// catalog name and the scalar overrides from the successful expansion.
// Materialize the command and explanation together, once per winning side.
#[derive(Clone, Copy, Default)]
struct Point<'a> {
    fluid: Option<&'a str>,
    input: Option<Temperature>,
    output: Option<Temperature>,
    neighbours: Option<u8>,
}

impl Point<'_> {
    fn device(self, kind: Kind, entity: PrototypeRecord<'_>) -> (NewMechanic, String) {
        let mut preset = NewMechanic::new(kind).with(Field::Select(SelectionEdit::Machine(
            entity.name.as_str().into(),
        )));
        let mut note = String::new();
        if let Some(name) = self.fluid {
            preset
                .fields
                .push(Field::Select(SelectionEdit::Fluid(name.into())));
            if entity
                .component::<BoilerComponent>()
                .is_some_and(|b| b.fluid_box.filter.is_none())
                || entity
                    .component::<GeneratorComponent>()
                    .is_some_and(|g| g.fluid_box.filter.is_none())
            {
                write!(note, "入口流体为 {name}。").unwrap();
            }
        }
        if let Some(t) = self.input {
            preset
                .fields
                .push(Field::SetTemperature(TemperatureEdit::Input(Some(t))));
            write!(note, "入口温度为 {t} ℃。").unwrap();
        }
        if let Some(t) = self.output {
            preset
                .fields
                .push(Field::SetTemperature(TemperatureEdit::Output(Some(t))));
            write!(note, "出口温度为 {t} ℃。").unwrap();
        }
        if let Some(n) = self.neighbours {
            preset.fields.push(Field::SetNeighbours(Some(n)));
            if entity
                .component::<FusionReactorComponent>()
                .is_some_and(|r| usize::from(n) > neighbour_limit(r))
            {
                write!(
                    note,
                    "手工估算相邻数 {n}，超出目录连接数和默认估计，请核对实际布局。"
                )
                .unwrap();
            } else {
                write!(note, "按相邻数 {n} 计算，请核对实际布局。").unwrap();
            }
        }
        (preset, note)
    }
}

#[derive(Default)]
struct Ports<'a> {
    producer: Option<(Route, Point<'a>)>,
    consumer: Option<(Route, Point<'a>)>,
}

impl<'a> Ports<'a> {
    fn record(&mut self, produces: bool, path: Option<Route>, point: Point<'a>) {
        let Some(path) = path else { return };
        let best = if produces {
            &mut self.producer
        } else {
            &mut self.consumer
        };
        if best.as_ref().is_none_or(|(old, _)| path < *old) {
            *best = Some((path, point));
        }
    }

    // Check actual positive/negative coefficients. A turbine's rated
    // temperature is not its inlet limit. A cold inlet may discard fluid
    // without generating power or producing a spent fluid.
    fn probe(&mut self, ctx: &Context<'a>, wanted: &DualVar, row: MechanicComponents<'_>) {
        if let Some(column) = expand_one((), row, ctx) {
            let point = Point {
                fluid: row
                    .fluid
                    .filter(|name| !name.is_empty())
                    .and_then(|name| ctx.prototype.get(PrototypeGroup::Fluid, name))
                    .map(|fluid| fluid.identity().name.as_str()),
                input: row.input.copied().flatten(),
                output: row.output.copied().flatten(),
                neighbours: row.neighbours.copied().flatten(),
            };
            for (key, amount) in column.flow {
                self.flow(&key, amount, wanted, point);
            }
        }
    }

    fn flow(&mut self, key: &DualVar, amount: f64, wanted: &DualVar, point: Point<'a>) {
        if amount == 0.0 || !amount.is_finite() {
            return;
        }
        let produces = amount > 0.;
        if key == wanted {
            if produces || !key.is::<port::Electricity>() {
                self.record(produces, Some(Route::Direct), point);
            }
            return;
        }
        let (from, to) = if produces {
            (key, wanted)
        } else {
            (wanted, key)
        };
        let (Some(from), Some(to)) = (from.get::<port::Fluid>(), to.get::<port::Fluid>()) else {
            return;
        };
        if from.name == to.name {
            self.record(produces, route(from.temperature, to.temperature), point);
        }
    }

    fn emit(
        self,
        emit: &mut dyn FnMut(Suggestion),
        name: &str,
        build: impl Fn(Point<'a>) -> (NewMechanic, String),
    ) {
        for (role, found) in [("producer", self.producer), ("consumer", self.consumer)] {
            let Some((path, point)) = found else {
                continue;
            };
            let (preset, mut note) = build(point);
            note.push_str(path.note());
            emit(Suggestion {
                preset,
                name: name.to_string(),
                role: role.into(),
                note: (!note.is_empty()).then_some(note),
            });
        }
    }
}

// Only the requested item is a candidate payload. A request about a
// coolant or a lift gives no basis for choosing arbitrary cargo.
fn item_route(
    ctx: &Context<'_>,
    request: &Resource,
    key: &ProcessKey,
    mode: &FrozenProcess,
    route: &ItemRoute,
) -> Option<Suggestion> {
    let item = request.flow.item_id()?;
    let site = request.location.as_ref()?;
    let ground;
    let (host, peer) = if let Some(pair) = &route.fixed {
        (&pair.host, &pair.peer)
    } else if site.is_space() {
        // A witness for the open end is used for validation only. The
        // editor chooses the actual ground; preserve the exact platform.
        ground = match site.orbit_name() {
            Some(body) => Location::planet(body),
            None => Location::planet(
                ctx.prototype
                    .group(PrototypeGroup::Planet)
                    .next()?
                    .name
                    .clone(),
            ),
        };
        (&ground, site)
    } else {
        (site, Location::shared_space())
    };
    let movement = Movement::new(route, host, peer);
    let terminal = Terminal {
        location: site,
        dimensions: &request.dimensions,
    };
    if terminal != movement.input && terminal != movement.output {
        return None;
    }
    let fields = MechanicComponents {
        kind: Kind::Process,
        process: Some(key),
        item: Some(item),
        machine: mode.machine(),
        peer: Some(peer),
        ..Default::default()
    };
    // A fixed port may consume the delivered item, leaving only a
    // turnover or even reversing the expected direction of the offer.
    let physical = preview_at(fields, ctx, Some(host)).ok()??;
    let (role, hint) = match physical.net.get(request) {
        Some(&value) if value > 0. => ("producer", ""),
        Some(&value) if value < 0. => ("consumer", ""),
        _ if physical.returns.iter().any(|(r, ..)| r == request) => {
            ("return", "仅内部回流，不能提供净供给或消耗。")
        }
        _ => return None,
    };
    let mut note = if route.fixed.is_some() {
        format!("地点 {host}，对端 {peer}。")
    } else if site.is_space() {
        "请选择该平台可连接的地面地点。".into()
    } else {
        "请选择对应的太空平台。".into()
    };
    note.push_str(hint);
    let mut row = Suggestion::process(key, role, Some(process_note(mode, note)));
    row.preset
        .fields
        .push(Field::Select(SelectionEdit::Item(item.clone())));
    if route.fixed.is_some() || site.is_space() {
        row.preset.fields.push(Field::SetPeer(peer.clone()));
    }
    Some(row)
}

fn process_note(mode: &FrozenProcess, mut note: String) -> String {
    if let Some(tech) = mode.required_technology() {
        write!(note, "自动发现需要科技 {tech}。").unwrap();
    }
    note
}

pub(super) fn processes(
    store: &PrototypeStore,
    resource: &metatorio_core::Resource,
    emit: &mut dyn Suggestions,
) {
    let wanted = &resource.flow;
    let fluid = wanted.is::<port::Fluid>();
    let game = std::cell::OnceCell::new();
    let logistics = resource
        .location
        .as_ref()
        .is_some_and(|p| p.custom_id().is_some());
    for (key, mode) in metatorio_core::Processes::modes(store) {
        if let Some(route) = mode.route() {
            let ctx = Context::new(store, game.get_or_init(|| catalog_game(store)));
            if let Some(row) = item_route(&ctx, resource, key, mode, route) {
                emit.push(row);
            }
            continue;
        }
        // A balanced catalyst is neither a source nor a disposal route.
        let mut ports = Ports::default();
        let returning = if mode.addressed_ports().is_empty() {
            if !resource.dimensions.is_empty()
                || mode.check_site(resource.location.as_ref()).is_err()
            {
                continue;
            }
            if fluid {
                for (flow, &rate) in mode.net() {
                    ports.flow(flow, rate, wanted, Point::default());
                }
            } else if let Some(&rate) = mode.net().get(wanted) {
                ports.flow(wanted, rate, wanted, Point::default());
            }
            mode.returns()
                .iter()
                .find(|(flow, ..)| flow == wanted)
                .map(|(_, i, o)| (*i, *o))
        } else {
            // A remote delivery can be discoverable at its endpoint even
            // when its machine is installed at a different station.
            let at = mode
                .required_site()
                .or(resource.location.as_ref().filter(|_| !logistics));
            let Ok(rated) = mode.rated_at(at) else {
                continue;
            };
            for (port, rate) in rated.net {
                if port.location == resource.location && port.dimensions == resource.dimensions {
                    ports.flow(&port.flow, rate, wanted, Point::default());
                }
            }
            rated
                .returns
                .into_iter()
                .find(|(p, ..)| p == resource)
                .map(|(_, i, o)| (i, o))
        };
        if ports.producer.is_none() && ports.consumer.is_none() && returning.is_none() {
            continue;
        }
        let note = |reason: &str| {
            let mut note = match mode.machine() {
                Some(machine) => format!("每台 {}（{}）。", machine.id, machine.quality),
                None => format!("无设备工艺，基础费用 {}。", mode.base_cost()),
            };
            if let Some(site) = mode.required_site() {
                write!(note, "地点 {site}。").unwrap();
            }
            if let Some((input, output)) = returning {
                write!(note, "每秒输入 {}、返还 {}。", -input, output).unwrap();
            }
            note.push_str(reason);
            Some(process_note(mode, note))
        };
        if ports.producer.is_none() && ports.consumer.is_none() {
            emit.process(key, "return", &|| {
                note("仅内部回流，不能提供净供给或消耗。")
            });
        } else {
            for (role, found) in [("producer", ports.producer), ("consumer", ports.consumer)] {
                if let Some((path, _)) = found {
                    emit.process(key, role, &|| note(path.note()));
                }
            }
        }
    }
}

pub(super) fn suggest(store: &PrototypeStore, wanted: &DualVar, emit: &mut dyn FnMut(Suggestion)) {
    let game = catalog_game(store);
    let ctx = Context::new(store, &game);
    let fluid = wanted
        .get::<port::Fluid>()
        .map(|f| (f.name.as_str(), f.temperature));
    for entity in store.group(PrototypeGroup::Entity) {
        let id = entity.name.as_str();
        let mut ports = Ports::default();
        let kind = if let Some(g) = entity.component::<FusionGeneratorComponent>() {
            let inlet = g.input_fluid_box.filter.as_deref();
            let outlet = g.output_fluid_box.filter.as_deref();
            if fluid.is_some_and(|(q, _)| Some(q) != inlet && Some(q) != outlet) {
                continue;
            }
            if let Some((input, _)) = pair(store, inlet, outlet) {
                let bounds =
                    input.input_bounds(g.minimum_input_temperature, g.maximum_input_temperature);
                let mut row = FusionGeneratorMechanic {
                    generator: id.into(),
                    temperature: None,
                };
                for t in points(bounds, fluid.filter(|(q, _)| Some(*q) == inlet)) {
                    row.temperature = t;
                    ports.probe(&ctx, wanted, MechanicComponents::fusion_generator(&row));
                }
            } else {
                missing(&mut ports, fluid, inlet, outlet);
            }
            Kind::FusionGenerator
        } else if let Some(r) = entity.component::<FusionReactorComponent>() {
            let Some((q, range)) = fluid else { continue };
            let inlet = r.input_fluid_box.filter.as_deref();
            let outlet = r.output_fluid_box.filter.as_deref();
            if Some(q) != inlet && Some(q) != outlet {
                continue;
            }
            if let Some((_, output)) = pair(store, inlet, outlet) {
                let n = if Some(q) == outlet && r.neighbour_bonus != 0. {
                    neighbours(r, output, range)
                } else {
                    DEFAULT_REACTOR_NEIGHBOURS
                };
                let row = ReactorMechanic {
                    reactor: id.into(),
                    neighbours: Some(n),
                    ..Default::default()
                };
                ports.probe(&ctx, wanted, MechanicComponents::fusion_reactor(&row));
            } else {
                missing(&mut ports, fluid, inlet, outlet);
            }
            Kind::FusionReactor
        } else if let Some(g) = entity.component::<GeneratorComponent>() {
            let filter = g.fluid_box.filter.as_deref();
            // With no spent outlet, only the named inlet is of interest.
            let selected = filter.or_else(|| {
                fluid
                    .filter(|_| g.output_fluid_box.is_none())
                    .map(|(q, _)| q)
            });
            let mut inlets = store.matching_fluids(selected).peekable();
            if inlets.peek().is_none() {
                missing(&mut ports, fluid, filter, None);
            }
            let mut row = GeneratorMechanic {
                generator: id.into(),
                ..Default::default()
            };
            for (name, f) in inlets {
                if fluid.is_some_and(|(q, _)| {
                    q != name && g.effective_spent_fluid(f).is_none_or(|s| s.name != q)
                }) {
                    continue;
                }
                let bounds =
                    f.input_bounds(g.minimum_input_temperature, g.maximum_input_temperature);
                name.clone_into(&mut row.fluid);
                // A spent outlet's temperature says nothing about the inlet.
                for t in points(bounds, fluid.filter(|(q, _)| *q == name)) {
                    row.temperature = t;
                    ports.probe(&ctx, wanted, MechanicComponents::generator(&row));
                }
                if fluid.is_none() && ports.producer.is_some() {
                    break;
                }
            }
            Kind::Generator
        } else if fluid.is_none() && entity.component::<BurnerGeneratorComponent>().is_some() {
            ports.probe(
                &ctx,
                wanted,
                MechanicComponents::generator(&GeneratorMechanic {
                    generator: id.into(),
                    ..Default::default()
                }),
            );
            Kind::Generator
        } else if let Some(b) = entity.component::<BoilerComponent>()
            && let Some((q, range)) = fluid
        {
            boiler(&mut ports, &ctx, wanted, id, b, q, range);
            Kind::Boiler
        } else {
            continue;
        };
        ports.emit(emit, id, |point| point.device(kind, entity));
    }
    if let Some((name, range)) = fluid {
        recipes(&ctx, name, range, emit);
    }
}

fn pair<'a>(
    store: &'a PrototypeStore,
    inlet: Option<&str>,
    outlet: Option<&str>,
) -> Option<(&'a FluidComponent, &'a FluidComponent)> {
    let lookup = |name: &str| {
        store
            .get(PrototypeGroup::Fluid, name)?
            .component::<FluidComponent>()
    };
    Some((lookup(inlet?)?, lookup(outlet?)?))
}

// Only a queried plasma outlet needs this search. A project may override
// the default estimate with any u8. Prefer a normal, physically plausible
// layout over manual extrapolation; expand the chosen row just once.
fn neighbours(
    reactor: &FusionReactorComponent,
    output: &FluidComponent,
    range: [Temperature; 2],
) -> u8 {
    let default = DEFAULT_REACTOR_NEIGHBOURS;
    let limit = neighbour_limit(reactor);
    std::iter::once(default)
        .chain(0..=u8::MAX)
        .filter_map(|n| {
            let t = fusion_temperature(reactor, output, n)?;
            Some((n, route([t; 2], range)?))
        })
        .min_by_key(|&(n, path)| (usize::from(n) > limit, path))
        .map_or(default, |(n, _)| n)
}

fn neighbour_limit(reactor: &FusionReactorComponent) -> usize {
    reactor
        .neighbour_connectable
        .as_ref()
        .map_or(0, |c| c.connections.len())
        .max(usize::from(DEFAULT_REACTOR_NEIGHBOURS))
}

fn missing(
    ports: &mut Ports,
    fluid: Option<(&str, [Temperature; 2])>,
    inlet: Option<&str>,
    outlet: Option<&str>,
) {
    if fluid.is_none_or(|(name, _)| Some(name) == outlet) {
        ports.record(true, Some(Route::Missing), Point::default());
    }
    if fluid.is_some_and(|(name, _)| Some(name) == inlet) {
        ports.record(false, Some(Route::Missing), Point::default());
    }
}

// At most three trials. Default first (including interval fuel), then an
// actual requested grade or the upper working point for power and effluent.
fn points(
    bounds: [f64; 2],
    fluid: Option<(&str, [Temperature; 2])>,
) -> impl Iterator<Item = Option<Temperature>> {
    let hi = Temperature::range(bounds).map(|[_, hi]| hi);
    let requested = fluid
        .map(|(_, t)| t[1])
        .filter(|t| hi.is_some_and(|h| *t < h));
    std::iter::once(None).chain(requested.into_iter().chain(hi).map(Some))
}

fn boiler<'a>(
    ports: &mut Ports<'a>,
    ctx: &Context<'a>,
    wanted: &DualVar,
    id: &str,
    b: &BoilerComponent,
    q: &str,
    range: [Temperature; 2],
) {
    let filter = b.fluid_box.filter.as_deref();
    let inside = b.mode() == BoilerMode::HeatFluidInside;
    let fixed_product = !inside && b.output_fluid_box.filter.as_deref() == Some(q);
    let selected = filter.or((!fixed_product).then_some(q));
    let mut row = BoilerMechanic {
        boiler: id.into(),
        ..Default::default()
    };
    for (name, input) in ctx.prototype.matching_fluids(selected) {
        if name != q && !fixed_product {
            continue;
        }
        let Some([lo, hi]) = Temperature::range(
            input.input_bounds(b.minimum_input_temperature, b.maximum_input_temperature),
        ) else {
            continue;
        };
        // Producer: heat the coldest admissible inlet to an outlet in the
        // requested interval. Consumer: test the named inlet at full heat.
        name.clone_into(&mut row.fluid);
        let mut probe = |t, to| {
            row.temperature = t;
            row.output_temperature = to;
            ports.probe(ctx, wanted, MechanicComponents::boiler(&row));
        };
        probe(None, None);
        probe(Some(lo), inside.then_some(range[1].min(hi)));
        if name == q {
            probe(Some(range[1].min(hi)), inside.then_some(hi));
        }
    }
}

fn recipes(ctx: &Context, name: &str, range: [Temperature; 2], emit: &mut dyn FnMut(Suggestion)) {
    let missing = ctx
        .prototype
        .get(PrototypeGroup::Fluid, name)
        .and_then(|r| r.component::<FluidComponent>())
        .is_none();
    for record in ctx.prototype.group(PrototypeGroup::Recipe) {
        let Some(recipe) = record.component::<RecipeComponent>() else {
            continue;
        };
        let Ok(inlets) = record.recipe_inlets() else {
            continue;
        };
        let mut ports = Ports::default();
        for product in &recipe.results {
            if let Product::Fluid(p) = product
                && p.name == name
                && p.normalized_output().base > 0.
            {
                let path = if missing && p.temperature.is_none() {
                    Some(Route::Missing)
                } else {
                    route(recipe_fluid_outlet(ctx, p), range)
                };
                ports.record(true, path, Point::default());
            }
        }
        let liquids = recipe
            .ingredients
            .iter()
            .filter_map(|ingredient| match ingredient {
                Ingredient::Fluid(i) => Some(i),
                Ingredient::Item(_) => None,
            });
        for (i, &inlet) in liquids.zip(inlets) {
            if i.name == name && i.amount > 0. {
                let path = if missing
                    && i.temperature.is_none()
                    && (i.minimum_temperature.is_none() || i.maximum_temperature.is_none())
                {
                    Some(Route::Missing)
                } else {
                    route(range, inlet)
                };
                ports.record(false, path, Point::default());
            }
        }
        ports.emit(emit, &record.name, |_| {
            (
                NewMechanic::new(Kind::Recipe).with(Field::Select(SelectionEdit::Recipe(
                    record.name.as_str().into(),
                ))),
                String::new(),
            )
        });
    }
}
