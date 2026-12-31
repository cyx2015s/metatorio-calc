//! Serde buffers internally tagged enums before choosing a variant. The
//! outer `serde_ignored` visitor cannot see discarded fields inside LocalActivity,
//! LocatedMechanic or Fuel. Compare input keys to the *selected* variant's
//! serialized keys. The file scanner and callers with a decoded Value follow
//! the same path, keeping only a single mechanism's projection at a time.
use super::{AppDocument, RuntimeError, Value, unknown};
use crate::{
    FactoryDocument, MechanicEntry, ProjectDocument, UniverseDocument, UniverseMechanicEntry,
    document::StoredScope,
};
use metatorio_core::process::offshore;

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
pub(super) enum Node<'a> {
    Document(&'a AppDocument),
    Projects(&'a [ProjectDocument]),
    Project(&'a ProjectDocument),
    Scopes(&'a [StoredScope]),
    Scope(&'a StoredScope),
    Split(&'a [StoredScope]),
    Factory(&'a FactoryDocument),
    Universe(&'a UniverseDocument),
    Entries(&'a [MechanicEntry]),
    LocatedEntries(&'a [UniverseMechanicEntry]),
    Entry(&'a MechanicEntry),
    LocatedEntry(&'a UniverseMechanicEntry),
    Mechanic(&'a metatorio_core::LocalActivity),
    Located(&'a metatorio_core::LocatedMechanic),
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
            (Scopes(v), Index(i)) if i < v.len() => Scope(&v[i]),
            (Scope(StoredScope::Factory(f)), Name("factory")) => Factory(f),
            (Scope(StoredScope::Universe(u)), Name("universe")) => Universe(u),
            // Only the split input has a factory prefix and universe suffix.
            // Resolve the boundary once for the list, never once per row.
            (Project(p), Name("factories") | Index(5)) => Split(&p.scopes),
            (Project(p), Name("universes") | Index(6)) => {
                let first = p
                    .scopes
                    .partition_point(|s| matches!(s, StoredScope::Factory(_)));
                Split(&p.scopes[first..])
            }
            (Split(v), Index(i)) if i < v.len() => match &v[i] {
                StoredScope::Factory(f) => Factory(f),
                StoredScope::Universe(u) => Universe(u),
            },
            (Factory(f), Name("mechanics") | Index(6)) => Entries(&f.mechanics),
            (Universe(u), Name("mechanics") | Index(2)) => LocatedEntries(&u.mechanics),
            (Projects(v), Index(i)) if i < v.len() => Project(&v[i]),
            (Entries(v), Index(i)) if i < v.len() => Entry(&v[i]),
            (LocatedEntries(v), Index(i)) if i < v.len() => LocatedEntry(&v[i]),
            (Entry(e), Name("mechanic") | Index(2)) => Mechanic(&e.mechanic),
            (LocatedEntry(e), Name("mechanic") | Index(2)) => Located(&e.mechanic),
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
            Self::Mechanic(m) => serde_json::to_value(m),
            Self::Located(m) => serde_json::to_value(m),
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
