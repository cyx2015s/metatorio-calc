//! Serde buffers internally tagged enums before choosing a variant. The
//! outer `serde_ignored` visitor cannot see discarded fields inside LocalActivity
//! or Fuel. Compare input keys to the *selected* variant's
//! serialized keys. The file scanner and callers with a decoded Value follow
//! the same path, keeping only a single mechanism's projection at a time.
use super::{AppDocument, RuntimeError, Value, unknown};
use crate::{FactoryDocument, ProjectDocument};
use metatorio_core::PlanColumn;
use metatorio_core::process::offshore;
use metatorio_factorio_model::ProductionEntry;

pub(super) fn check(doc: &AppDocument, input: &Value) -> Result<(), RuntimeError> {
    Node::Document(doc)
        .check(input, doc.origin.is_legacy())
        .map_err(Issue::into_runtime)
}

pub(super) enum Issue {
    Unknown(String),
    Invalid(String),
}

impl Issue {
    // Format paths only on failure. Token errors already carry a byte offset.
    pub(super) fn at(self, prefix: impl std::fmt::Display) -> Self {
        match self {
            Self::Unknown(path) => Self::Unknown(format!("{prefix}.{path}")),
            other => other,
        }
    }
    pub(super) fn into_runtime(self) -> RuntimeError {
        match self {
            Issue::Unknown(path) => unknown(&path),
            Issue::Invalid(reason) => RuntimeError::DataLoad(reason),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Layout {
    Unified,
    Relative,
    Placed,
}
#[derive(Clone, Copy)]
pub(super) enum Node<'a> {
    Document(&'a AppDocument),
    Projects(&'a [ProjectDocument]),
    Project(&'a ProjectDocument),
    Scopes(&'a [FactoryDocument]),
    Factories(&'a [FactoryDocument], Layout),
    Scope(&'a FactoryDocument, Layout),
    Entries(&'a [ProductionEntry], Layout),
    Entry(&'a ProductionEntry, Layout),
    Mechanic(&'a PlanColumn, Layout),
    Fields(&'a Value),
    Ignore,
}

pub(super) enum Field<'a> {
    Name(&'a str),
    Index(usize),
}

/// Apply the same named-field check to every local or installed setting.
pub(crate) fn check_setting_fields(
    input: &Value,
    saved: &Value,
    field: &str,
) -> Result<(), RuntimeError> {
    setting_fields(input, saved, field).map_err(|e| e.at(field).into_runtime())
}

// Unlike the historical document envelope, scoped settings have only ever
// used named fields. A serde(default) struct will silently accept [] as all
// defaults. Check the supplied shape recursively, allowing omitted defaults
// and integer literals for floating-point fields. The typed reader and
// LocalSettings::validate check numeric ranges and domain constraints.
fn setting_fields(input: &Value, saved: &Value, field: &str) -> Result<(), Issue> {
    match (input, saved) {
        (Value::Object(src), Value::Object(dst)) => {
            for (key, value) in src {
                let child = dst.get(key).ok_or_else(|| Issue::Unknown(key.clone()))?;
                setting_fields(value, child, field).map_err(|e| e.at(key))?;
            }
        }
        (Value::Array(src), Value::Array(dst)) if src.len() == dst.len() => {
            for (i, (value, child)) in src.iter().zip(dst).enumerate() {
                setting_fields(value, child, field).map_err(|e| e.at(i))?;
            }
        }
        (Value::Number(src), Value::Number(dst))
            if dst.is_f64()
                && !src.is_f64()
                && src.as_i128() == dst.as_f64().map(|v| v as i128) => {}
        (src, dst) if src == dst => {}
        _ => {
            return Err(Issue::Invalid(format!(
                "本地设置 {field} 的类型或内容无法原样保留"
            )));
        }
    }
    Ok(())
}

impl Node<'_> {
    // Also visit the positional structs the reader historically accepted.
    pub(super) fn child(
        self,
        field: Field<'_>,
        is_null: bool,
        legacy: bool,
    ) -> Result<Self, Issue> {
        use Field::*;
        use Node::*;
        Ok(match (self, field) {
            (Document(d), Name("projects") | Index(1)) => Projects(&d.projects),
            (Project(p), Name("scopes")) => Scopes(&p.scopes),
            (Scopes(v), Index(i)) if i < v.len() => Scope(&v[i], Layout::Unified),
            (Scope(f, _), Name("factory")) => Scope(f, Layout::Relative),
            (Scope(f, _), Name("universe")) => Scope(f, Layout::Placed),
            (Project(p), Name("factories") | Index(5)) => Factories(&p.scopes, Layout::Relative),
            (Project(p), Name("universes") | Index(6)) => {
                let first = p.scopes.partition_point(|s| !s.discover_sites);
                Factories(&p.scopes[first..], Layout::Placed)
            }
            (Factories(v, l), Index(i)) if i < v.len() => Scope(&v[i], l),
            (Scope(f, l), Name("mechanics")) => Entries(&f.mechanics, l),
            (Scope(f, l), Index(i))
                if i == match l {
                    Layout::Relative => 6,
                    Layout::Placed => 2,
                    Layout::Unified => 7,
                } =>
            {
                Entries(&f.mechanics, l)
            }
            (Projects(v), Index(i)) if i < v.len() => Project(&v[i]),
            (Entries(v, l), Index(i)) if i < v.len() => Entry(&v[i], l),
            (Entry(e, l), Name("mechanic") | Index(2)) => Mechanic(&e.mechanic, l),
            (Fields(saved), Name(key @ ("launch" | "weight_mode")))
                if saved.get("type").and_then(Value::as_str) == Some("item-launch") =>
            {
                match (key, legacy) {
                    ("weight_mode", true) => Ignore,
                    ("launch", false) => Fields(&saved["launch"]),
                    _ => {
                        return Err(Issue::Invalid(format!(
                            "发射设置 {key} 与工程能力声明不匹配"
                        )));
                    }
                }
            }
            // The released files recorded pump tiles, never a provider key.
            // Reject a current process masquerading as a released row even
            // if its provider and tile exactly match an original pump.
            (Fields(saved), Name("process"))
                if legacy && saved.get("type").and_then(Value::as_str) == Some("process") =>
            {
                return Err(Issue::Invalid(
                    "工作点 process 需要工程能力声明 process-keys".into(),
                ));
            }
            // Old shipments and their nested item and location are already
            // checked by their strict, untagged archive records.
            (Fields(saved), Name("shipment"))
                if saved.get("activity").is_some() && saved["type"].is_null() =>
            {
                Ignore
            }
            (Fields(saved), Name(key)) => {
                if let Some(child) = saved.get(key) {
                    Fields(child)
                } else {
                    match (saved.get("type").and_then(Value::as_str), key) {
                        // The typed decoder already moved a legacy intake's tile
                        // into its ProcessKey. Choice and ProcessMechanic both
                        // deny unknown fields, so neither accepts a mixed record.
                        (Some("process"), "tile")
                            if legacy
                                && saved["process"]["provider"] == offshore::ID
                                && saved["process"]["revision"] == offshore::REVISION =>
                        {
                            Ignore
                        }
                        (Some("boiler"), "heat_temperature") if is_null => Ignore,
                        (Some("fluid-fuel"), "temperature") => {
                            return Err(Issue::Unknown(
                                "temperature（当前液体燃料采用全温区，不支持旧版锁温）".into(),
                            ));
                        }
                        _ => return Err(Issue::Unknown(key.to_owned())),
                    }
                }
            }
            (Fields(saved), Index(i)) => {
                Fields(if saved.is_array() {
                    &saved[i]
                } else if saved.get("beacons").is_some() && i < 2 {
                    &saved[["modules", "beacons"][i]]
                } else if saved.get("beacon").is_some() && i < 4 {
                    &saved[["modules", "beacon", "count", "share"][i]]
                } else {
                    // A positional ID or location contains only scalar values.
                    &Value::Null
                })
            }
            _ => Ignore,
        })
    }

    pub(super) fn selected(self) -> Result<Option<Value>, Issue> {
        let result = match self {
            Self::Mechanic(m, Layout::Unified) => {
                // The typed reader checks wrapper fields and their permitted
                // combinations, including the former externally tagged form.
                // Only the internally tagged activity needs field comparison.
                Ok(serde_json::json!({"type":null,"location":m.location,"activity":m.activity}))
            }
            Self::Mechanic(m, Layout::Relative) => serde_json::to_value(&m.activity),
            // The typed archive reader checks the tag and field combinations.
            // Project all accepted keys for the nested unknown-field scan. A
            // current local activity can itself carry item and peer components.
            Self::Mechanic(m, Layout::Placed) => {
                let fields = m.components();
                Ok(serde_json::json!({
                    "type":null, "location":m.location, "mechanic":m.activity,
                    "item":fields.item, "platform":fields.peer,
                }))
            }
            _ => return Ok(None),
        };
        result.map(Some).map_err(|e| Issue::Invalid(e.to_string()))
    }

    pub(super) fn check(self, input: &Value, legacy: bool) -> Result<(), Issue> {
        if matches!(self, Self::Ignore) {
            return Ok(());
        }
        let saved = self.selected()?;
        let node = saved.as_ref().map(Node::Fields).unwrap_or(self);
        match input {
            Value::Object(map) => {
                for (key, value) in map {
                    node.child(Field::Name(key), value.is_null(), legacy)?
                        .check(value, legacy)
                        .map_err(|e| e.at(key))?;
                }
            }
            Value::Array(values) => {
                for (i, value) in values.iter().enumerate() {
                    node.child(Field::Index(i), value.is_null(), legacy)?
                        .check(value, legacy)
                        .map_err(|e| e.at(i))?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
