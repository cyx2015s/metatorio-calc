//! Compile finite Factorio modes at catalog publication. Scripts can name
//! public material ports, a required tile, a technology and electrical demand. The native
//! checks still own placement, surface heat, cost and the accepted resources.
use ecs_app::App;
use metatorio_data::{
    FluidComponent, ItemComponent, QualityComponent, TechnologyComponent, TileComponent,
    store::{PrototypeCatalog, PrototypeGroup},
};
use metatorio_games::Provider;
use metatorio_lua::catalog::Compiler;
use metatorio_runtime::factorio::processes::{
    Declaration, DualVar, Facet, IdWithQuality, Process, ResourceId, Temperature, WithTechnology,
    compiled_provider,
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
            rows.into_iter()
                .enumerate()
                .map(|(i, row)| {
                    metatorio_json::from_record::<Mode>(row)
                        .and_then(Mode::declaration)
                        .map_err(|e| format!("第 {} 项生产方式无效，{e}", i + 1))
                })
                .collect()
        },
    ))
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
    machine: String,
    #[serde(default = "normal")]
    quality: String,
    #[serde(default, deserialize_with = "required_name")]
    required_tile: Option<String>,
    #[serde(default, deserialize_with = "required_name")]
    required_technology: Option<String>,
    watts: Number,
    ports: Vec<Port>,
}

fn normal() -> String {
    "normal".into()
}

// Only omission means unrestricted. A failed api.lookup returns api.null,
// which must never remove a site or progression prerequisite.
fn required_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

// A declaration is deliberately narrower than the internal DualVar enum.
// Temperature bounds are always explicit. The sign defines the direction.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Port {
    Item {
        name: String,
        #[serde(default = "normal")]
        quality: String,
        rate: Number,
    },
    Fluid {
        name: String,
        temperature: [Number; 2],
        rate: Number,
    },
    Pollution {
        name: String,
        rate: Number,
    },
    Resource {
        resource: ResourceId,
        rate: Number,
    },
}

// The Lua bridge preserves integers. Reject an inexact transition to
// physical f64 coefficients instead of silently moving a grade or rate.
fn scalar(n: Number) -> Result<f64, String> {
    let x = n.as_f64().filter(|x| x.is_finite()).ok_or("需要有限数值")?;
    if n.as_i64().is_some_and(|i| i128::from(i) != x as i128)
        || n.as_u64().is_some_and(|i| i128::from(i) != x as i128)
    {
        return Err(format!("整数 {n} 无法精确表示为 f64"));
    }
    Ok(x)
}

impl Port {
    fn physical(self) -> Result<(DualVar, f64), String> {
        Ok(match self {
            Self::Item {
                name,
                quality,
                rate,
            } => (
                DualVar::Item(IdWithQuality::new(name, quality)),
                scalar(rate)?,
            ),
            Self::Fluid {
                name,
                temperature: [lo, hi],
                rate,
            } => {
                let temperature =
                    Temperature::range([scalar(lo)?, scalar(hi)?]).ok_or("流体温区上下限无效")?;
                (DualVar::Fluid { name, temperature }, scalar(rate)?)
            }
            Self::Pollution { name, rate } => (DualVar::Pollution { name }, scalar(rate)?),
            Self::Resource { resource, rate } => (DualVar::Resource(resource), scalar(rate)?),
        })
    }
}

impl Mode {
    fn declaration(self) -> Result<Declaration<WithTechnology>, String> {
        Ok(Declaration {
            id: self.id,
            title: self.title,
            facets: self.facets,
            process: WithTechnology {
                required_technology: self.required_technology,
                physical: Process {
                    machine: IdWithQuality::new(self.machine, self.quality),
                    required_tile: self.required_tile,
                    watts: scalar(self.watts)?,
                    ports: self
                        .ports
                        .into_iter()
                        .map(Port::physical)
                        .collect::<Result<_, _>>()?,
                },
            },
        })
    }
}
