//! Project input and a read-only quote. Both use the same operating points
//! as installation. The UI never computes physical ports or writes a cache.
use super::*;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    Open {
        focus: Option<metatorio_core::ProcessKey>,
    },
    Example,
    Import {
        text: String,
    },
    Preview {
        plan: FlightPlan,
    },
}

#[derive(Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Reply {
    Editor { data: Box<Editor> },
    Imported { survey: Survey },
    Preview { schedule: Schedule },
}

#[derive(Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Editor {
    pub equipment: Equipment,
    pub plan: Option<FlightPlan>,
    pub service: Option<u32>,
    pub stacks: BTreeMap<String, u32>,
    pub fluids: BTreeMap<String, f64>,
}

pub fn query(c: &PrototypeCatalog, request: Request) -> Result<Reply, String> {
    let e = c
        .resource::<Equipment>()
        .ok_or("当前原型目录没有太空探索物流设备")?;
    match request {
        Request::Example => Ok(Reply::Imported {
            survey: Survey::read(include_str!("../known.json"))?,
        }),
        Request::Import { text } => Ok(Reply::Imported {
            survey: Survey::read(&text)?,
        }),
        Request::Preview { plan } => Ok(Reply::Preview {
            schedule: build(c, &plan)?.1,
        }),
        Request::Open { focus } => {
            let service = focus
                .map(|key| {
                    if key.provider != ID || key.revision != REVISION {
                        return Err("当前生产方式不属于这个版本的物流插件".to_owned());
                    }
                    // The caller treats this key as opaque. Only the provider
                    // decodes the typed choice that it generated.
                    serde_json::from_str::<(u32, Option<String>)>(&key.id)
                        .map(|(id, _)| id)
                        .map_err(|e| e.to_string())
                })
                .transpose()?;
            let plan = c
                .resource::<ProjectPlans>()
                .and_then(|p| p.get(ID))
                .map(|p| FlightPlan::deserialize(&p.input))
                .transpose()
                .map_err(|e| e.to_string())?;
            let stacks = c
                .query::<metatorio_data::ItemComponent>()
                .filter(|(_, item)| item.stack_size > 0 && !item.cursor_only())
                .map(|(r, i)| (r.name.clone(), u32::from(i.stack_size)))
                .collect();
            let fluids = c
                .query::<metatorio_data::FluidComponent>()
                .map(|(r, f)| (r.name.clone(), f.default_temperature))
                .collect();
            Ok(Reply::Editor {
                data: Box::new(Editor {
                    equipment: e.clone(),
                    plan,
                    service,
                    stacks,
                    fluids,
                }),
            })
        }
    }
}

#[cfg(feature = "specta")]
pub fn editor_types() -> specta::Types {
    specta::Types::default()
        .register::<Request>()
        .register::<Reply>()
}
