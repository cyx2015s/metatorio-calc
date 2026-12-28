//! The provider selects and labels controls on native rows. The document
//! owns the addresses, defaults, value checks and edits of those rows.
use super::Project;
use crate::{
    AppMessage, ExternalInputAction, ExternalInputId, FactoryAction, ScopeAction, TableAction,
    TargetAction, TargetId, UniverseAction, analysis::AnalysisScope,
};
use ecs_app::App;
use metatorio_core::{DualVar, Location};
use metatorio_games::{Capability, Editor, Provider, Service};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, sync::Arc};

pub struct Parameters;

impl Capability for Parameters {
    const GAME: &'static str = super::ID;
    const ID: &'static str = "parameters";
    /// Return a title to offer this field. Returning None excludes it from
    /// both the form and edits, even for a caller who knows the field ID.
    type Provider = dyn Fn(Parameter<'_>) -> Option<String> + Send + Sync;
}

pub(super) fn install_service(app: &mut App) {
    app.provide::<Service>(Service::editor::<Parameters>(
        "工厂参数",
        "修改选中工厂的目标速率、外供单价及供需约束",
    ));
}

pub(super) fn install_provider(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Parameters>(
            "standard",
            "工厂流表",
            "每个目标和外供按行编辑，宇宙工厂同时显示地点",
            Arc::new(|field| Some(field.title())),
        )
        .preferred(),
    );
}

#[derive(Clone, Copy)]
pub enum Parameter<'a> {
    Target(TargetId, Option<&'a Location>, &'a DualVar, f64),
    ExternalInput(ExternalInputId, Option<&'a Location>, &'a DualVar, f64),
    StrictSource(bool),
    StrictSink(bool),
}

impl Parameter<'_> {
    pub fn title(self) -> String {
        let (label, id, location, flow) = match self {
            Self::Target(id, place, flow, _) => ("目标速率", id.0, place, flow),
            Self::ExternalInput(id, place, flow, _) => ("外供单价", id.0, place, flow),
            Self::StrictSource(_) => return "严格供给".into(),
            Self::StrictSink(_) => return "严格消耗".into(),
        };
        let site = location.map_or_else(String::new, |p| format!(" · {p}"));
        let resource = match flow {
            DualVar::Item(item) => format!("{} · {}", item.id, item.quality),
            other => format!("{other:?}"),
        };
        let unit = if matches!(self, Self::Target(..)) {
            if flow.is_energy() {
                "（W）"
            } else {
                "（/s）"
            }
        } else {
            ""
        };
        format!("{label} #{id}{site} · {resource}{unit}")
    }

    fn property(self, title: String) -> Value {
        match self {
            Self::Target(_, _, _, value) | Self::ExternalInput(_, _, _, value) => {
                json!({"type":"string", "title":title, "default":value.to_string()})
            }
            Self::StrictSource(value) | Self::StrictSink(value) => {
                json!({"type":"boolean", "title":title, "default":value})
            }
        }
    }

    fn table<F>(self, value: f64) -> TableAction<F> {
        match self {
            Self::Target(target, ..) => TableAction::Target(TargetAction::SetAmount {
                target,
                amount: value,
            }),
            Self::ExternalInput(input, ..) => {
                TableAction::ExternalInput(ExternalInputAction::SetPenalty {
                    input,
                    penalty: value,
                })
            }
            _ => unreachable!("only numerical table fields"),
        }
    }

    fn command(self, document: &Project, value: Value) -> Result<AppMessage, String> {
        let project = document.id();
        let scope = document.scope();
        match self {
            Self::StrictSource(_) | Self::StrictSink(_) => {
                let strict = value.as_bool().ok_or("需要布尔值")?;
                let action = if matches!(self, Self::StrictSource(_)) {
                    ScopeAction::SetStrictSource { strict }
                } else {
                    ScopeAction::SetStrictSink { strict }
                };
                Ok(AppMessage::edit(project, scope, action))
            }
            Self::Target(..) | Self::ExternalInput(..) => {
                let v = metatorio_json::parse_number(value.as_str().ok_or("需要数字字符串")?)?;
                Ok(match scope {
                    AnalysisScope::Factory(factory) => AppMessage::Factory {
                        project,
                        factory,
                        action: FactoryAction::Table(self.table(v)),
                    },
                    AnalysisScope::Universe(universe) => AppMessage::Universe {
                        project,
                        universe,
                        action: UniverseAction::Table(self.table(v)),
                    },
                })
            }
        }
    }
}

fn fields<'a>(
    document: &'a Project,
    provider: &'a <Parameters as Capability>::Provider,
) -> Result<impl Iterator<Item = (String, String, Parameter<'a>)> + 'a, String> {
    let scope = document
        .runtime()
        .state()
        .read_scope(document.id(), document.scope())
        .ok_or("选中的工厂不存在")?;
    let (kind, id) = match document.scope() {
        AnalysisScope::Factory(id) => ("factory", id.0),
        AnalysisScope::Universe(id) => ("universe", id.0),
    };
    let prefix = format!("project/{}/{kind}/{id}", document.id().0);
    let targets = (0..scope.target_count()).map(move |i| {
        let id = scope.target_id(i).expect("target in bounds");
        let (site, flow, amount) = scope.target(i);
        Parameter::Target(id, site, flow, amount)
    });
    let inputs = (0..scope.external_input_count()).map(move |i| {
        let id = scope.external_input_id(i).expect("input in bounds");
        let (site, flow, penalty) = scope.external_input(i);
        Parameter::ExternalInput(id, site, flow, penalty)
    });
    let strict = [
        Parameter::StrictSource(scope.strict_source()),
        Parameter::StrictSink(scope.strict_sink()),
    ];
    Ok(targets
        .chain(inputs)
        .chain(strict)
        .filter_map(move |field| {
            let title = provider(field)?;
            let key = match field {
                Parameter::Target(id, ..) => format!("{prefix}/target/{}/amount", id.0),
                Parameter::ExternalInput(id, ..) => {
                    format!("{prefix}/external-input/{}/penalty", id.0)
                }
                Parameter::StrictSource(_) => format!("{prefix}/strict-source"),
                Parameter::StrictSink(_) => format!("{prefix}/strict-sink"),
            };
            Some((key, title, field))
        }))
}

impl Editor for Parameters {
    type Document = Project;
    type Change = BTreeMap<String, Value>;

    fn schema(document: &Project, provider: &Self::Provider) -> Result<Value, String> {
        let mut properties = Map::new();
        for (key, title, field) in fields(document, provider)? {
            properties.insert(key, field.property(title));
        }
        Ok(json!({"type":"object", "properties":properties, "additionalProperties":false}))
    }

    fn edit(
        document: &Project,
        provider: &Self::Provider,
        mut change: Self::Change,
    ) -> Result<Option<Project>, String> {
        if change.is_empty() {
            return Ok(None);
        }
        document.edited(|draft| {
            let mut changed = false;
            for (key, _, field) in fields(document, provider)? {
                let Some(value) = change.remove(&key) else {
                    continue;
                };
                let message = field
                    .command(document, value)
                    .map_err(|e| format!("{key} — {e}"))?;
                let receipt = draft
                    .dispatch(message)
                    .map_err(|e| format!("{key} — {e}"))?;
                changed |= receipt.changed;
                if change.is_empty() {
                    return Ok(changed);
                }
            }
            let key = change.keys().next().expect("unmatched change");
            Err(format!("当前工厂没有可编辑的参数 {key}"))
        })
    }
}
