//! A catalog lookup is not a feasibility proof. Test the actual port keys
//! (including one-way conversion edges) and report any extra conditions.
use super::*;
use metatorio_core::{
    BoilerMechanic, FusionGeneratorMechanic, GeneratorMechanic, ReactorMechanic, Temperature,
    expand::{expand_one, recipe_fluid_outlet},
    mechanic::MechanicComponents,
};
use metatorio_data::{
    BoilerComponent, FluidComponent, FusionGeneratorComponent, FusionReactorComponent,
    GeneratorComponent,
    fusion::{DEFAULT_REACTOR_NEIGHBOURS, fusion_temperature},
    types::BoilerMode,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Route {
    Direct,
    Cool,
    Missing,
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

#[derive(Default)]
struct Ports {
    producer: Option<(Route, String)>,
    consumer: Option<(Route, String)>,
}

impl Ports {
    fn record(&mut self, produces: bool, path: Option<Route>, setup: &str) {
        let Some(path) = path else { return };
        let best = if produces {
            &mut self.producer
        } else {
            &mut self.consumer
        };
        if best
            .as_ref()
            .is_none_or(|(old, note)| (path, !setup.is_empty()) < (*old, !note.is_empty()))
        {
            *best = Some((path, setup.to_owned()));
        }
    }

    // Check actual positive/negative coefficients. A turbine's rated
    // temperature is not its inlet limit. A cold inlet may discard fluid
    // without generating power or producing a spent fluid.
    fn probe(&mut self, ctx: &Context, wanted: &DualVar, row: MechanicComponents<'_>, setup: &str) {
        if let Some(column) = expand_one((), row, ctx) {
            for (key, amount) in column.flow {
                self.flow(&key, amount, wanted, setup);
            }
        }
    }

    fn flow(&mut self, key: &DualVar, amount: f64, wanted: &DualVar, setup: &str) {
        if amount == 0.0 || !amount.is_finite() {
            return;
        }
        let produces = amount > 0.;
        let path = match (key, wanted) {
            (DualVar::Item(a), DualVar::Item(b)) if a == b => Some(Route::Direct),
            (DualVar::Electricity, DualVar::Electricity) if produces => Some(Route::Direct),
            (
                DualVar::Fluid {
                    name,
                    temperature: port,
                },
                DualVar::Fluid {
                    name: id,
                    temperature: demand,
                },
            ) if name == id => {
                if produces {
                    route(*port, *demand)
                } else {
                    route(*demand, *port)
                }
            }
            _ => return,
        };
        self.record(produces, path, setup);
    }

    fn append(
        self,
        out: &mut Vec<Suggestion>,
        kind: Kind,
        name: &str,
        initial: impl Fn() -> Field,
    ) {
        for (role, found) in [("producer", self.producer), ("consumer", self.consumer)] {
            let Some((path, mut note)) = found else {
                continue;
            };
            note.push_str(match path {
                Route::Direct => "",
                Route::Cool => "需要降温转换，请核对余热去向。",
                Route::Missing => "流体原型不完整，仅按名称匹配，无法确认温度和出力。",
            });
            out.push(Suggestion {
                kind,
                initial: initial(),
                name: name.to_string(),
                role: role.into(),
                note: (!note.is_empty()).then_some(note),
            });
        }
    }
}

// Known, fixed execution modes can distinguish a net change from an
// internal return. Use the same directional temperature matching as native
// devices. A balanced catalyst is neither a source nor a disposal route.
pub(super) fn scripted(store: &PrototypeStore, wanted: &DualVar, out: &mut Vec<Suggestion>) {
    for (key, mode) in metatorio_core::Processes::modes(store) {
        let mut ports = Ports::default();
        for (flow, &rate) in mode.net() {
            ports.flow(flow, rate, wanted, "");
        }
        let returning = mode.returns().iter().find(|(flow, ..)| flow == wanted);
        if ports.producer.is_none() && ports.consumer.is_none() && returning.is_none() {
            continue;
        }
        let mut note = format!("每台 {}（{}）。", mode.machine().id, mode.machine().quality);
        if let Some((_, input, output)) = returning {
            note.push_str(&format!("每秒输入 {}、返还 {}。", -input, output));
            if ports.producer.is_none() && ports.consumer.is_none() {
                note.push_str("仅内部回流，不能提供净供给或消耗。");
                out.push(Suggestion {
                    kind: Kind::Process,
                    initial: Field::SetProcess(key.clone()),
                    name: key.to_string(),
                    role: "return".into(),
                    note: Some(note),
                });
                continue;
            }
        }
        for (_, detail) in ports.producer.iter_mut().chain(&mut ports.consumer) {
            detail.push_str(&note);
        }
        ports.append(out, Kind::Process, &key.to_string(), || {
            Field::SetProcess(key.clone())
        });
    }
}

pub(super) fn suggest(store: &PrototypeStore, wanted: &DualVar) -> Vec<Suggestion> {
    let mut out = Vec::new();
    let game = catalog_game(store);
    let ctx = Context::new(store, &game);
    let fluid = match wanted {
        DualVar::Fluid { name, temperature } => {
            scripted(store, wanted, &mut out);
            Some((name.as_str(), *temperature))
        }
        DualVar::Electricity => None,
        _ => unreachable!(),
    };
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
                for t in points(bounds, fluid) {
                    row.temperature = t;
                    ports.probe(
                        &ctx,
                        wanted,
                        MechanicComponents::fusion_generator(&row),
                        &setup(None, t),
                    );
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
                let (n, note) = if Some(q) == outlet && r.neighbour_bonus != 0. {
                    neighbours(r, output, range)
                } else {
                    (DEFAULT_REACTOR_NEIGHBOURS, String::new())
                };
                let row = ReactorMechanic {
                    reactor: id.into(),
                    neighbours: Some(n),
                    ..Default::default()
                };
                ports.probe(
                    &ctx,
                    wanted,
                    MechanicComponents::fusion_reactor(&row),
                    &note,
                );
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
            for (name, f) in inlets {
                if fluid.is_some_and(|(q, _)| {
                    q != name && g.effective_spent_fluid(f).is_none_or(|s| s.name != q)
                }) {
                    continue;
                }
                let bounds =
                    f.input_bounds(g.minimum_input_temperature, g.maximum_input_temperature);
                let mut row = GeneratorMechanic {
                    generator: id.into(),
                    fluid: name.into(),
                    temperature: None,
                };
                for t in points(bounds, fluid) {
                    row.temperature = t;
                    ports.probe(
                        &ctx,
                        wanted,
                        MechanicComponents::generator(&row),
                        &setup(filter.is_none().then_some(name), t),
                    );
                }
                if fluid.is_none() && ports.producer.is_some() {
                    break;
                }
            }
            Kind::Generator
        } else if fluid.is_none() && entity.has("BurnerGeneratorComponent") {
            ports.probe(
                &ctx,
                wanted,
                MechanicComponents::generator(&GeneratorMechanic {
                    generator: id.into(),
                    ..Default::default()
                }),
                "",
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
        ports.append(&mut out, kind, id, || Field::SetMachine(id.into()));
    }
    if let Some((name, range)) = fluid {
        recipes(&ctx, name, range, &mut out);
    }
    out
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
) -> (u8, String) {
    let default = DEFAULT_REACTOR_NEIGHBOURS;
    let limit = reactor
        .neighbour_connectable
        .as_ref()
        .map_or(0, |c| c.connections.len())
        .max(usize::from(default));
    let n = std::iter::once(default)
        .chain(0..=u8::MAX)
        .filter_map(|n| {
            let t = fusion_temperature(reactor, output, n)?;
            Some((n, route([t; 2], range)?))
        })
        .min_by_key(|&(n, path)| (usize::from(n) > limit, path))
        .map_or(default, |(n, _)| n);
    let note = if usize::from(n) > limit {
        format!("仅手工相邻数估算可匹配，需设为 {n}，超出目录连接数和默认估计，请核对实际布局。")
    } else {
        format!("按相邻数 {n} 计算，请核对工厂设置。")
    };
    (n, note)
}

fn missing(
    ports: &mut Ports,
    fluid: Option<(&str, [Temperature; 2])>,
    inlet: Option<&str>,
    outlet: Option<&str>,
) {
    if fluid.is_none_or(|(name, _)| Some(name) == outlet) {
        ports.record(true, Some(Route::Missing), "");
    }
    if fluid.is_some_and(|(name, _)| Some(name) == inlet) {
        ports.record(false, Some(Route::Missing), "");
    }
}

fn setup(fluid: Option<&str>, t: Option<Temperature>) -> String {
    let mut note = String::new();
    if let Some(name) = fluid {
        note.push_str(&format!("需选择入口流体 {name}。"));
    }
    if let Some(t) = t {
        note.push_str(&format!("需将入口设为 {t} ℃。"));
    }
    note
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

fn boiler(
    ports: &mut Ports,
    ctx: &Context,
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
        let mut row = BoilerMechanic {
            boiler: id.into(),
            fluid: name.into(),
            ..Default::default()
        };
        let mut probe = |t, to| {
            let mut note = setup(filter.is_none().then_some(name), t);
            if let Some(to) = to {
                note.push_str(&format!("需将出口设为 {to} ℃。"));
            }
            row.temperature = t;
            row.output_temperature = to;
            ports.probe(ctx, wanted, MechanicComponents::boiler(&row), &note);
        };
        probe(None, None);
        probe(Some(lo), inside.then_some(range[1].min(hi)));
        probe(Some(range[1].min(hi)), inside.then_some(hi));
    }
}

fn recipes(ctx: &Context, name: &str, range: [Temperature; 2], out: &mut Vec<Suggestion>) {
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
                ports.record(true, path, "");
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
                ports.record(false, path, "");
            }
        }
        ports.append(out, Kind::Recipe, &record.name, || {
            Field::SetRecipe(record.name.as_str().into())
        });
    }
}
