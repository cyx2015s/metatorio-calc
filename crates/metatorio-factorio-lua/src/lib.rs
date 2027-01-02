//! Compile Factorio declarations at catalog publication. The table supplies
//! concrete payloads, endpoints and operating temperatures at binding time.
//! No Lua interpreter survives publication.
use ecs_app::App;
use metatorio_data::{
    FluidComponent, ItemComponent, PrototypeBaseComponent, QualityComponent,
    SpaceConnectionComponent, TechnologyComponent, TileComponent,
    store::{PrototypeCatalog, PrototypeGroup},
};
use metatorio_factorio_catalog::processes::{
    Declaration, Dimensions, DualVar, Facet, IdWithQuality, Inventory, ItemRoute, Location,
    Manifest, Process, ProcessPort, Resource, ResourceId, RouteEnd, Temperature, TileOutput,
    compiled_provider, exact_amount as scalar,
};
use metatorio_games::Provider;
use metatorio_lua::catalog::Compiler;
use serde::Deserialize;
use serde_json::{Number, Value, json};
use std::path::Path;

/// Install explicitly trusted, local Factorio compiler manifests. Snapshot
/// the entire set before registering anything. The normal game preference
/// then controls which providers can actually run during catalog import.
pub fn install_processes(
    app: &mut App,
    paths: impl IntoIterator<Item = impl AsRef<Path>>,
) -> Result<(), String> {
    let providers = paths
        .into_iter()
        .map(|path| {
            let path = path.as_ref();
            if !path.is_absolute() {
                return Err(format!("生产方式清单需要绝对路径，收到 {path:?}"));
            }
            load(path).map_err(|e| format!("生产方式 {} — {e}", path.display()))
        })
        .collect::<Result<Vec<Provider>, String>>()?;
    for provider in providers {
        app.provide::<Provider>(provider);
    }
    Ok(())
}

fn load(path: &Path) -> Result<Provider, String> {
    let mut script = Compiler::load(path, "factorio-processes")?;
    let group = script.menu_group.take();
    let provider = compiled_provider(
        script.id.clone(),
        script.revision,
        script.title.clone(),
        script.description.clone(),
        move |store| {
            let rows = script.compile(&|table, key| lookup(store, table, key))?;
            let mut inventory = Inventory::default();
            let mut modes = Vec::with_capacity(rows.len());
            for (i, row) in rows.into_iter().enumerate() {
                if row.get("inventory").is_some() {
                    let record = metatorio_json::from_record::<Stock>(row)
                        .map_err(|e| format!("第 {} 项库存声明无效，{e}", i + 1))?;
                    inventory.extend(record.inventory);
                } else {
                    modes.push(
                        metatorio_json::from_record::<Mode>(row)
                            .and_then(Mode::declaration)
                            .map_err(|e| format!("第 {} 项生产方式无效，{e}", i + 1))?,
                    );
                }
            }
            Ok(Manifest { inventory, modes })
        },
    );
    Ok(match group {
        Some(group) => provider.menu_group(group),
        None => provider,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stock {
    inventory: Inventory,
}

// Absent records are distinguishable from unsupported lookups. Neither
// raw dumps, application settings nor other providers' data are exposed.
fn lookup(store: &PrototypeCatalog, table: &str, key: &str) -> Result<Value, String> {
    let result = match table {
        "catalog" => return catalog(store, key),
        "entity" => store.entity(key).map(|r| json!({"type":r.type_})),
        "item" => store.item(key)
            .and_then(|r| r.component::<ItemComponent>())
            .map(|i| json!({"stack_size":i.stack_size})),
        "fluid" => store.get(PrototypeGroup::Fluid, key)
            .and_then(|r| r.component::<FluidComponent>())
            .map(|f| json!({
                "default_temperature": f.default_temperature, "max_temperature": f.max_temperature(),
                "heat_capacity": f.heat_capacity().amount
            })),
        "tile" => store.get(PrototypeGroup::Tile, key)
            .and_then(|r| r.component::<TileComponent>())
            .map(|tile| json!({"fluid":tile.fluid})),
        "planet" => store.get(PrototypeGroup::Planet, key).map(|_| Value::Bool(true)),
        "space-location" => store.get(PrototypeGroup::SpaceLocation, key).map(|_| Value::Bool(true)),
        // Existence in this installation only. Unlock state varies by scope.
        "technology" => store.get(PrototypeGroup::Technology, key)
            .and_then(|r| r.component::<TechnologyComponent>())
            .map(|_| Value::Bool(true)),
        "quality" => store.get(PrototypeGroup::Quality, key)
            .and_then(|r| r.component::<QualityComponent>())
            .map(|q| json!({"level":q.level, "default_multiplier":q.default_multiplier()})),
        "pollution" => store.knows_pollutant(key).then_some(Value::Bool(true)),
        _ => return Err(format!("生产方式不支持查询 {table:?}")),
    };
    Ok(result.unwrap_or(Value::Null))
}

// ECS iteration order is not an author's choice order. Only publish the
// named physical records, never unresolved fluid references from a recipe.
fn catalog(store: &PrototypeCatalog, key: &str) -> Result<Value, String> {
    let mut rows: Vec<_> = match key {
        "space-connections" => store
            .query::<SpaceConnectionComponent>()
            .map(|(record, link)| {
                let id = record.identity().name.as_str();
                // SpaceConnectionPrototype.length defaults to 600 km.
                (id, json!({"id":id,"from":link.from,"to":link.to,"length":link.length.unwrap_or(600)}))
            })
            .collect(),
        "fluids" => store
            .query::<FluidComponent>()
            .map(|(record, fluid)| {
                let id = record.identity().name.as_str();
                (id, json!({
                    "id": id, "default_temperature": fluid.default_temperature,
                    "max_temperature": fluid.max_temperature(),
                    "heat_capacity": fluid.heat_capacity().amount,
                    "auto_barrel": fluid.auto_barrel, "hidden": fluid.hidden,
                    "parameter": record.component::<PrototypeBaseComponent>().is_some_and(|p| p.parameter),
                    "temperatures": store.temperatures(id).unwrap_or_default()
                }))
            })
            .collect(),
        _ => return Err(format!("生产方式不支持目录视图 {key:?}")),
    };
    rows.sort_unstable_by_key(|(id, _)| *id);
    Ok(Value::Array(rows.into_iter().map(|(_, row)| row).collect()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mode {
    id: Value,
    title: String,
    #[serde(default)]
    facets: Vec<Facet>,
    #[serde(default, deserialize_with = "present")]
    machine: Option<String>,
    #[serde(default, deserialize_with = "present")]
    quality: Option<String>,
    #[serde(default, deserialize_with = "present")]
    required_tile: Option<String>,
    #[serde(default, deserialize_with = "present")]
    tile_output: Option<Yield>,
    #[serde(default, deserialize_with = "present")]
    required_technology: Option<String>,
    #[serde(default, deserialize_with = "present")]
    required_site: Option<Location>,
    #[serde(default, deserialize_with = "present")]
    watts: Option<Number>,
    #[serde(default)]
    ports: Vec<Port>,
    #[serde(default, deserialize_with = "present")]
    base_cost: Option<Number>,
    #[serde(default, deserialize_with = "present")]
    cycle_seconds: Option<Number>,
    #[serde(default, deserialize_with = "present")]
    route: Option<ItemRoute>,
    #[serde(default, deserialize_with = "present")]
    connection: Option<ResourceId>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Yield {
    Rate(Number),
    Pumping(Number),
}
impl Yield {
    fn compile(self) -> Result<TileOutput, String> {
        Ok(match self {
            Self::Rate(value) => TileOutput::Rate(scalar(value)?),
            Self::Pumping(value) => TileOutput::Pumping(scalar(value)?),
        })
    }
}
// The game canonicalizes the complete choice, including its JSON types.
// A missing lookup result must not become part of a replayable key.
fn valid_choice(value: &Value) -> bool {
    fn name(s: &str) -> bool {
        !s.is_empty() && s.trim() == s && !s.contains(char::is_control)
    }
    match value {
        Value::String(id) => name(id),
        Value::Array(values) => !values.is_empty() && values.iter().all(valid_choice),
        Value::Object(fields) => {
            !fields.is_empty() && fields.iter().all(|(k, v)| name(k) && valid_choice(v))
        }
        Value::Null => false,
        Value::Number(_) | Value::Bool(_) => true,
    }
}

fn normal() -> String {
    "normal".into()
}

// Only omission means unrestricted. A failed api.lookup returns api.null,
// which must never remove a site or progression prerequisite.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct Port {
    #[serde(default, deserialize_with = "present")]
    location: Option<Location>,
    #[serde(default)]
    dimensions: Dimensions,
    #[serde(default)]
    end: RouteEnd,
    #[serde(default)]
    track_temperature: bool,
    #[serde(default, deserialize_with = "present")]
    per_degree_from: Option<Number>,
    rate: Number,
    // Pass all remaining fields to the strict, kind-specific declaration.
    #[serde(flatten)]
    flow: PortFlow,
}

// Only public roles are scriptable. Working power belongs to the host
// and cannot be moved to an arbitrary remote site.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum PortFlow {
    Item {
        name: String,
        #[serde(default = "normal")]
        quality: String,
    },
    Fluid {
        name: String,
        temperature: [Number; 2],
    },
    Pollution {
        name: String,
    },
    Resource {
        resource: ResourceId,
    },
}

impl Port {
    fn physical(self) -> Result<(ProcessPort, f64), String> {
        let flow = match self.flow {
            PortFlow::Item { name, quality } => DualVar::item(IdWithQuality::new(name, quality)),
            PortFlow::Fluid {
                name,
                temperature: [lo, hi],
            } => {
                let temperature =
                    Temperature::range([scalar(lo)?, scalar(hi)?]).ok_or("流体温区上下限无效")?;
                DualVar::fluid(name, temperature)
            }
            PortFlow::Pollution { name } => DualVar::pollution(name),
            PortFlow::Resource { resource } => DualVar::resource(resource),
        };
        let port = ProcessPort {
            resource: Resource {
                flow,
                location: self.location,
                dimensions: self.dimensions,
            },
            end: self.end,
            track_temperature: self.track_temperature,
            per_degree_from: self
                .per_degree_from
                .map(|n| {
                    Temperature::new(scalar(n)?).ok_or_else(|| "温差参考点必须为有限值".to_owned())
                })
                .transpose()?,
        };
        Ok((port, scalar(self.rate)?))
    }
}

impl Mode {
    fn declaration(self) -> Result<Declaration<ProcessPort>, String> {
        if matches!(self.id, Value::Bool(_) | Value::Number(_)) || !valid_choice(&self.id) {
            return Err("生产方式 id 需要非空名称、参数记录或参数数组，不能包含空值".into());
        }
        let machine = match self.machine {
            Some(_) if self.watts.is_none() => return Err("设备须声明工作功率 watts".into()),
            Some(name) => Some(IdWithQuality::new(
                name,
                self.quality.unwrap_or_else(normal),
            )),
            None if self.quality.is_some() => return Err("无设备时不能指定设备品质".into()),
            None if self.route.is_none() && self.base_cost.is_none() => {
                return Err("无设备的固定工艺须声明 base_cost".into());
            }
            None => None,
        };
        let physical = Process {
            machine,
            required_technology: self.required_technology,
            required_site: self.required_site,
            required_tile: self.required_tile,
            tile_output: self.tile_output.map(Yield::compile).transpose()?,
            watts: self.watts.map(scalar).transpose()?.unwrap_or(0.),
            base_cost: self.base_cost.map(scalar).transpose()?.unwrap_or(0.),
            cycle_seconds: self.cycle_seconds.map(scalar).transpose()?,
            ports: self
                .ports
                .into_iter()
                .map(Port::physical)
                .collect::<Result<_, _>>()?,
            route: self.route,
            connection: self.connection,
        };
        Ok(Declaration {
            id: self.id,
            title: self.title,
            facets: self.facets,
            process: physical,
        })
    }
}
