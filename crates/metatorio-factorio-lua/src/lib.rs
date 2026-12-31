//! Compile Factorio declarations at catalog publication. A process may
//! combine a device, fixed ports and an item parameter. Bind the payload
//! and endpoints from the table, without retaining a Lua interpreter.
use ecs_app::App;
use metatorio_data::{
    FluidComponent, ItemComponent, QualityComponent, TechnologyComponent, TileComponent,
    store::{PrototypeCatalog, PrototypeGroup},
};
use metatorio_games::Provider;
use metatorio_lua::catalog::Compiler;
use metatorio_runtime::factorio::processes::{
    Declaration, Dimensions, DualVar, Facet, IdWithQuality, Inventory, ItemRoute, Location,
    Manifest, Process, Resource, ResourceId, Temperature, WithSite, WithTechnology,
    compiled_provider, exact_amount as scalar,
};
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
    let script = Compiler::load(path, "factorio-processes")?;
    Ok(compiled_provider(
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
                    inventory.sites.extend(record.inventory.sites);
                    inventory.dimensions.extend(record.inventory.dimensions);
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
    ))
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
        "entity" => store.entity(key).map(|r| json!({"type":r.type_})),
        "item" => store.item(key)
            .and_then(|r| r.component::<ItemComponent>())
            .map(|i| json!({"stack_size":i.stack_size})),
        "fluid" => store.get(PrototypeGroup::Fluid, key)
            .and_then(|r| r.component::<FluidComponent>())
            .map(|f| json!({"default_temperature": f.default_temperature, "max_temperature": f.max_temperature()})),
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mode {
    id: String,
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
    route: Option<ItemRoute>,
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
    fn physical(self) -> Result<(Resource, f64), String> {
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
        Ok((
            Resource {
                flow,
                location: self.location,
                dimensions: self.dimensions,
            },
            scalar(self.rate)?,
        ))
    }
}

impl Mode {
    fn declaration(self) -> Result<Declaration<WithTechnology<WithSite>>, String> {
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
            required_tile: self.required_tile,
            watts: self.watts.map(scalar).transpose()?.unwrap_or(0.),
            base_cost: self.base_cost.map(scalar).transpose()?.unwrap_or(0.),
            ports: self
                .ports
                .into_iter()
                .map(Port::physical)
                .collect::<Result<_, _>>()?,
            route: self.route,
        };
        Ok(Declaration {
            id: self.id,
            title: self.title,
            facets: self.facets,
            process: WithTechnology {
                required_technology: self.required_technology,
                physical: WithSite {
                    required_site: self.required_site,
                    physical,
                },
            },
        })
    }
}
