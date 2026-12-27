//! Serde buffers internally tagged enums before choosing a variant. The
//! outer `serde_ignored` visitor cannot see discarded fields inside Mechanic,
//! LocatedMechanic or Fuel. Compare input keys to the *selected* variant's
//! serialized keys. The file scanner and callers with a decoded Value follow
//! the same path, keeping only a single mechanism's projection at a time.
use super::{AppDocument, RuntimeError, Value, unknown};
use crate::{
    FactoryDocument, LocalSettings, MechanicEntry, ProjectDocument, UniverseDocument,
    UniverseMechanicEntry,
};

pub(super) fn check(doc: &AppDocument, input: &Value) -> Result<(), RuntimeError> {
    Node::Document(doc)
        .check(input)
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
pub(super) enum Node<'a> {
    Document(&'a AppDocument),
    Projects(&'a [ProjectDocument]),
    Project(&'a ProjectDocument),
    Factories(&'a [FactoryDocument]),
    Factory(&'a FactoryDocument),
    Universes(&'a [UniverseDocument]),
    Universe(&'a UniverseDocument),
    Overrides(&'a LocalSettings),
    Setting(&'a LocalSettings),
    Entries(&'a [MechanicEntry]),
    LocatedEntries(&'a [UniverseMechanicEntry]),
    Entry(&'a MechanicEntry),
    LocatedEntry(&'a UniverseMechanicEntry),
    Mechanic(&'a metatorio_core::Mechanic),
    Located(&'a metatorio_core::LocatedMechanic),
    Fields(&'a Value),
    Ignore,
}

pub(super) enum Field<'a> {
    Name(&'a str),
    Index(usize),
}

/// Apply the same v3 named-field check to an independently installed layer.
pub(crate) fn check_setting_fields(
    input: &Value,
    saved: &Value,
    field: &str,
) -> Result<(), RuntimeError> {
    setting_fields(input, saved, field).map_err(Issue::into_runtime)
}

// Unlike the historical document envelope, v3 settings have only ever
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
    pub(super) fn child(self, field: Field<'_>, is_null: bool) -> Result<Self, Issue> {
        use Field::*;
        use Node::*;
        Ok(match (self, field) {
            (Document(d), Name("projects") | Index(1)) => Projects(&d.projects),
            (Project(p), Name("factories") | Index(5)) => Factories(&p.factories),
            (Project(p), Name("universes") | Index(6)) => Universes(&p.universes),
            (Factory(f), Name("mechanics") | Index(6)) => Entries(&f.mechanics),
            (Universe(u), Name("mechanics") | Index(2)) => LocatedEntries(&u.mechanics),
            (Factory(f), Name("overrides") | Index(10)) => Overrides(&f.overrides),
            (Universe(u), Name("overrides") | Index(9)) => Overrides(&u.overrides),
            (Overrides(layer), Index(_)) => Setting(layer),
            (Projects(v), Index(i)) if i < v.len() => Project(&v[i]),
            (Factories(v), Index(i)) if i < v.len() => Factory(&v[i]),
            (Universes(v), Index(i)) if i < v.len() => Universe(&v[i]),
            (Entries(v), Index(i)) if i < v.len() => Entry(&v[i]),
            (LocatedEntries(v), Index(i)) if i < v.len() => LocatedEntry(&v[i]),
            (Entry(e), Name("mechanic") | Index(2)) => Mechanic(&e.mechanic),
            (LocatedEntry(e), Name("mechanic") | Index(2)) => Located(&e.mechanic),
            (Fields(saved), Name(key)) => {
                if let Some(child) = saved.get(key) {
                    Fields(child)
                } else {
                    match (saved.get("type").and_then(Value::as_str), key) {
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
            Self::Mechanic(m) => serde_json::to_value(m),
            Self::Located(m) => serde_json::to_value(m),
            _ => return Ok(None),
        };
        result.map(Some).map_err(|e| Issue::Invalid(e.to_string()))
    }

    pub(super) fn check(self, input: &Value) -> Result<(), Issue> {
        if matches!(self, Self::Ignore) {
            return Ok(());
        }
        if let Self::Setting(settings) = self {
            // LocalSettings sorts the entries. Select by key, never by input
            // position. When "value" precedes "field", serde buffers the value
            // and an ordinary ignored-field visitor misses nested typos.
            let field = input
                .get("field")
                .and_then(Value::as_str)
                .ok_or_else(|| Issue::Invalid("本地设置缺少 field 字段".into()))?;
            let key = serde_json::from_value(input["field"].clone())
                .map_err(|e| Issue::Invalid(e.to_string()))?;
            let entry = settings
                .get(key)
                .ok_or_else(|| Issue::Invalid(format!("无法匹配本地设置 {field}")))?;
            // A missing Option payload can otherwise turn into an explicit
            // quality_limit = null, changing inheritance on round-trip.
            if input.get("value").is_none() {
                return Err(Issue::Invalid(format!("本地设置 {field} 缺少 value 字段")));
            }
            let saved = serde_json::to_value(entry).map_err(|e| Issue::Invalid(e.to_string()))?;
            return setting_fields(input, &saved, field);
        }
        let saved = self.selected()?;
        let node = saved.as_ref().map(Node::Fields).unwrap_or(self);
        match input {
            Value::Object(map) => {
                for (key, value) in map {
                    node.child(Field::Name(key), value.is_null())?
                        .check(value)
                        .map_err(|e| e.at(key))?;
                }
            }
            Value::Array(values) => {
                for (i, value) in values.iter().enumerate() {
                    node.child(Field::Index(i), value.is_null())?
                        .check(value)
                        .map_err(|e| e.at(i))?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
