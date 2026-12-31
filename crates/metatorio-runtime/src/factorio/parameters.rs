//! The provider selects and labels controls on native rows. The document
//! owns the addresses, defaults, value checks and edits of those rows.
use super::{Project, ScopePath, project::path_id};
use crate::{
    AppMessage, ExternalInputAction, ExternalInputId, FactoryAction, ScopeAction, TableAction,
    TargetAction, TargetId, UniverseAction, analysis::AnalysisScope, state::read::ReadScope,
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

impl<'a> Parameter<'a> {
    fn target(scope: ReadScope<'a>, index: usize) -> Self {
        let id = scope.target_id(index).expect("target in bounds");
        let (site, flow, amount) = scope.target(index);
        Self::Target(id, site, flow, amount)
    }

    fn input(scope: ReadScope<'a>, index: usize) -> Self {
        let id = scope.external_input_id(index).expect("input in bounds");
        let (site, flow, penalty) = scope.external_input(index);
        Self::ExternalInput(id, site, flow, penalty)
    }

    /// Resolve only submitted fields. Positions restore the original form
    /// order for a batch, independently of the spelling or order of IDs.
    fn resolve(scope: ReadScope<'a>, field: &str) -> Option<(usize, Self)> {
        let inputs = scope.target_count();
        let strict = inputs + scope.external_input_count();
        match field {
            "strict-source" => Some((strict, Self::StrictSource(scope.strict_source()))),
            "strict-sink" => Some((strict + 1, Self::StrictSink(scope.strict_sink()))),
            _ => {
                let (table, rest) = field.split_once('/')?;
                let (id, column) = rest.split_once('/')?;
                let id = path_id(id)?;
                match (table, column) {
                    ("target", "amount") => {
                        let i = scope.target_index(TargetId(id))?;
                        Some((i, Self::target(scope, i)))
                    }
                    ("external-input", "penalty") => {
                        let i = scope.external_input_index(ExternalInputId(id))?;
                        Some((inputs + i, Self::input(scope, i)))
                    }
                    _ => None,
                }
            }
        }
    }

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

fn selected_scope(document: &Project) -> Result<ReadScope<'_>, String> {
    document
        .runtime()
        .state()
        .read_scope(document.id(), document.scope())
        .ok_or_else(|| "选中的工厂不存在".into())
}

impl Editor for Parameters {
    type Document = Project;
    type Change = BTreeMap<String, Value>;

    fn schema(
        document: &Project,
        selected: metatorio_games::Selected<'_, Self>,
    ) -> Result<Value, String> {
        let scope = selected_scope(document)?;
        let prefix = document.scope_path().to_string();
        let targets = (0..scope.target_count()).map(|i| Parameter::target(scope, i));
        let inputs = (0..scope.external_input_count()).map(|i| Parameter::input(scope, i));
        let strict = [
            Parameter::StrictSource(scope.strict_source()),
            Parameter::StrictSink(scope.strict_sink()),
        ];
        let mut properties = Map::new();
        for field in targets.chain(inputs).chain(strict) {
            let Some(title) = (selected.provider)(field) else {
                continue;
            };
            let key = match field {
                Parameter::Target(id, ..) => format!("{prefix}/target/{}/amount", id.0),
                Parameter::ExternalInput(id, ..) => {
                    format!("{prefix}/external-input/{}/penalty", id.0)
                }
                Parameter::StrictSource(_) => format!("{prefix}/strict-source"),
                Parameter::StrictSink(_) => format!("{prefix}/strict-sink"),
            };
            properties.insert(key, field.property(title));
        }
        Ok(json!({"type":"object", "properties":properties, "additionalProperties":false}))
    }

    fn edit(
        document: &Project,
        draft: &mut super::ScopeDraft<'_>,
        selected: metatorio_games::Selected<'_, Self>,
        change: Self::Change,
    ) -> Result<(), String> {
        if change.is_empty() {
            return Ok(());
        }
        let scope = selected_scope(document)?;
        let owner = document.scope_path();
        let mut edits = Vec::with_capacity(change.len());
        for (key, value) in change {
            let (index, field) = ScopePath::split(&key)
                .filter(|(path, _)| *path == owner)
                .and_then(|(_, name)| Parameter::resolve(scope, name))
                .ok_or_else(|| format!("当前工厂没有可编辑的参数 {key}"))?;
            edits.push((index, field, key, value));
        }
        edits.sort_unstable_by_key(|edit| edit.0);
        for (_, field, key, value) in edits {
            if (selected.provider)(field).is_none() {
                return Err(format!("当前工厂没有可编辑的参数 {key}"));
            }
            let message = field
                .command(document, value)
                .map_err(|e| format!("{key} — {e}"))?;
            draft
                .dispatch(message)
                .map_err(|e| format!("{key} — {e}"))?;
        }
        Ok(())
    }
}
