//! Small, deterministic parameter forms. The caller owns a private draft
//! or an immutable capture. No game, storage format or solver is required.
#![forbid(unsafe_code)]

use metatorio_json::parse_number;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[cfg(feature = "linked")]
pub mod linked;
mod number;
pub use number::Number;
mod text;
pub use text::{TextEdit, TextEditor};

#[derive(Debug)]
pub struct Error {
    pub code: &'static str,
    pub message: String,
}

impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid-field", message)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}
impl std::error::Error for Error {}

fn check_cancelled() -> Result<(), Error> {
    metatorio_tasks::check_cancelled().map_err(|e| Error::new("cancelled", e))
}

metatorio_json::json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Clone, Debug, Eq, PartialEq)]
    #[cfg_attr(feature="schema",derive(schemars::JsonSchema))]
    #[serde(rename = "FormChange")]
    pub struct Change {
        pub id: String,
        pub value: String,
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "FormField")]
pub struct Field {
    pub id: String,
    pub label: String,
    pub value: String,
    pub kind: FieldKind,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "FormFieldKind", rename_all = "kebab-case")]
pub enum FieldKind {
    Number { unit: String },
    Choice { options: Vec<Choice> },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "FormChoice")]
pub struct Choice {
    pub value: String,
    pub label: String,
}

fn invalid_change(message: String) -> Error {
    Error::new("invalid-change", message)
}

#[derive(PartialEq)]
enum Pass {
    Read,
    Original,
    Apply,
    Refresh,
}

/// The display value is also a resubmittable edit token. The shortest
/// decimal for i64::MIN can be outside i64. Conversely, a large float
/// outside that range must not look like a rounded integer literal.
pub fn number_text(value: f64) -> String {
    if value.abs() >= (1_u64 << 53) as f64 {
        if let Ok(integer) = i64::try_from(value as i128) {
            return integer.to_string();
        }
        return format!("{value:e}");
    }
    value.to_string()
}

/// Declaration order defines presentation order. A field ID must keep its
/// meaning across modes. Use different IDs for independently edited values.
/// Values stay as strings on the wire to avoid rounding in the UI.
/// Use stable, unique IDs without '=' (the CLI assignment separator).
pub struct Fields {
    output: Vec<Field>,
    declared: HashMap<String, usize>,
    pending: BTreeMap<String, String>,
    pass: Pass,
}

impl Fields {
    /// Describe the same controls to a JSON Schema consumer. Changes are
    /// string tokens even for numeric fields, preserving large integer IDs.
    /// Missing keys leave the corresponding controls untouched.
    pub fn schema(
        declare: impl FnOnce(&mut Self) -> Result<(), Error>,
    ) -> Result<serde_json::Value, Error> {
        check_cancelled()?;
        let mut declared = Self::new(Pass::Read);
        declare(&mut declared)?;
        Ok(Self::schema_for(declared.output))
    }

    /// Reuse a validated declaration, e.g. the read pass of a text editor.
    pub fn schema_for(fields: Vec<Field>) -> serde_json::Value {
        use serde_json::{Map, Value, json};
        let mut properties = Map::new();
        for field in fields {
            let mut property = json!({
                "type": "string", "title": field.label, "default": field.value
            });
            match field.kind {
                FieldKind::Number { unit } if !unit.is_empty() => {
                    property["title"] = json!(format!("{}（{unit}）", field.label));
                }
                FieldKind::Number { .. } => {}
                FieldKind::Choice { options } => {
                    let choices = options
                        .into_iter()
                        .map(|o| json!({ "const": o.value, "title": o.label }))
                        .collect();
                    property["oneOf"] = Value::Array(choices);
                }
            }
            properties.insert(field.id, property);
        }
        json!({ "type": "object", "additionalProperties": false, "properties": properties })
    }

    /// Declare a form on a private native draft. Only pending inputs may
    /// change the draft. Declarations run again without pending inputs to
    /// check dynamic controls. Discard the entire draft on any failure.
    pub fn edit_draft(
        changes: Vec<Change>,
        mut declare: impl FnMut(&mut Self) -> Result<(), Error>,
    ) -> Result<Vec<Field>, Error> {
        check_cancelled()?;
        if changes.is_empty() {
            let mut fields = Self::new(Pass::Read);
            declare(&mut fields)?;
            return Ok(fields.output);
        }
        let (fields, ids, ()) = Self::apply(changes, &mut declare)?;
        let mut updated = Self::new(Pass::Refresh);
        declare(&mut updated)?;
        updated.check_targets(&ids, &fields)?;
        Ok(updated.output)
    }

    /// Resolve a form whose declarations come from an immutable external
    /// document. The callback can only consume changes to fields it actually
    /// declares. Unlike TextEditor::configure there is no editable source text
    /// or dynamic second pass: the caller receives a separate value.
    pub fn resolve<T>(
        changes: Vec<Change>,
        declare: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<(Vec<Field>, T), Error> {
        let mut fields = Self::with_changes(changes)?;
        let result = declare(&mut fields)?;
        fields.check_consumed()?;
        Ok((fields.output, result))
    }

    fn with_changes(changes: Vec<Change>) -> Result<Self, Error> {
        let mut fields = Self::new(Pass::Apply);
        for Change { id, value } in changes {
            if fields.pending.insert(id.clone(), value).is_some() {
                return Err(invalid_change(format!("重复修改字段 {id:?}")));
            }
        }
        check_cancelled()?;
        Ok(fields)
    }

    fn check_consumed(&self) -> Result<(), Error> {
        if let Some(id) = self.pending.keys().next() {
            return Err(invalid_change(format!("未知字段 {id:?}")));
        }
        Ok(())
    }

    fn apply<T, E: From<Error>>(
        changes: Vec<Change>,
        mut declare: impl FnMut(&mut Self) -> Result<T, E>,
    ) -> Result<(Self, Vec<String>, T), E> {
        let mut fields = Self::with_changes(changes)?;
        let ids: Vec<_> = fields.pending.keys().cloned().collect();
        // A previous assignment in the same batch can expose a new field
        // or change its unit or options. A single edit has no predecessor.
        let mut original = Self::new(Pass::Original);
        if ids.len() > 1 {
            declare(&mut original)?;
        }
        let result = declare(&mut fields);
        check_cancelled()?;
        let result = result?;
        fields.check_consumed()?;
        if ids.len() > 1 {
            original.check_targets(&ids, &fields)?;
        }
        Ok((fields, ids, result))
    }

    fn new(pass: Pass) -> Self {
        Self {
            output: Vec::new(),
            declared: HashMap::new(),
            pending: BTreeMap::new(),
            pass,
        }
    }

    /// True throughout an edit, including declaration-only passes. Use it
    /// only to skip redundant compilation. The loader validates the edited
    /// bytes on preview. Field declarations must not depend on this flag.
    pub fn is_editing(&self) -> bool {
        self.pass != Pass::Read
    }

    /// Inspect a submitted token before its declaration consumes it, for
    /// example to check exact integer representability before conversion.
    pub fn pending_value(&self, id: &str) -> Option<&str> {
        self.pending.get(id).map(String::as_str)
    }

    fn field(&self, id: &str) -> Result<&Field, Error> {
        self.declared
            .get(id)
            .and_then(|&i| self.output.get(i))
            .ok_or_else(|| invalid_change(format!("字段 {id:?} 在切换前后不可同时编辑")))
    }

    fn check_targets(&self, ids: &[String], applied: &Fields) -> Result<(), Error> {
        for id in ids {
            check_cancelled()?;
            let field = self.field(id)?;
            let edit = applied.field(id)?;
            let compatible = match (&field.kind, &edit.kind) {
                (FieldKind::Number { unit }, FieldKind::Number { unit: other }) => unit == other,
                (FieldKind::Choice { options }, FieldKind::Choice { .. }) => {
                    options.iter().any(|o| o.value == edit.value)
                }
                _ => false,
            };
            if !compatible || (self.pass == Pass::Refresh && field.value != edit.value) {
                return Err(invalid_change(format!(
                    "字段 {id:?} 的类型、单位、可用选项或提交值发生变化，请分别修改"
                )));
            }
        }
        Ok(())
    }

    fn take(&mut self, id: &str, label: &str) -> Result<Option<String>, Error> {
        check_cancelled()?;
        if id.trim().is_empty()
            || id.contains('=')
            || label.trim().is_empty()
            || self
                .declared
                .insert(id.to_owned(), self.output.len())
                .is_some()
        {
            return Err(Error::new(
                "invalid-editor",
                format!("无效或重复字段 {id:?}"),
            ));
        }
        Ok(self.pending.remove(id))
    }

    pub fn number(
        &mut self,
        id: impl Into<String>,
        label: impl Into<String>,
        unit: impl Into<String>,
        value: &mut f64,
    ) -> Result<(), Error> {
        let (id, label) = (id.into(), label.into());
        if let Some(token) = self.take(&id, &label)? {
            *value = parse_number(&token)
                .map_err(|e| invalid_change(format!("字段 {id:?} 数字无效，{e}")))?;
        }
        if !value.is_finite() {
            return Err(Error::invalid(format!("字段 {id:?} 需要有限数值")));
        }
        self.output.push(Field {
            id,
            label,
            value: number_text(*value),
            kind: FieldKind::Number { unit: unit.into() },
        });
        Ok(())
    }

    pub fn choice(
        &mut self,
        id: impl Into<String>,
        label: impl Into<String>,
        options: Vec<Choice>,
        value: &mut String,
    ) -> Result<(), Error> {
        self.choice_field(id.into(), label.into(), options, value, false)
    }

    /// A raw document may refer to a choice removed in a newer adapter.
    /// Describe it verbatim, outside the selectable options. An edit must
    /// explicitly replace every unavailable choice before preview.
    pub fn repairable_choice(
        &mut self,
        id: impl Into<String>,
        label: impl Into<String>,
        options: Vec<Choice>,
        value: &mut String,
    ) -> Result<(), Error> {
        self.choice_field(id.into(), label.into(), options, value, true)
    }

    fn choice_field(
        &mut self,
        id: String,
        label: String,
        options: Vec<Choice>,
        value: &mut String,
        repairable: bool,
    ) -> Result<(), Error> {
        let mut allowed = HashSet::new();
        for option in &options {
            if option.label.trim().is_empty() || !allowed.insert(&option.value) {
                return Err(Error::new(
                    "invalid-editor",
                    format!("字段 {id:?} 选项无效或重复"),
                ));
            }
        }
        let allow_old = self.pass == Pass::Original
            || (repairable && self.pass == Pass::Read && !allowed.is_empty());
        if let Some(new) = self.take(&id, &label)? {
            if !allowed.contains(&new) {
                return Err(invalid_change(format!("字段 {id:?} 没有选项 {new:?}")));
            }
            *value = new;
        } else if !allow_old && !allowed.contains(value) {
            return Err(Error::invalid(format!(
                "字段 {id:?} 当前选项 {value:?} 不可用"
            )));
        }
        self.output.push(Field {
            id,
            label,
            value: value.clone(),
            kind: FieldKind::Choice { options },
        });
        Ok(())
    }
}
