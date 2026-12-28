//! Optional parameter forms for native loaders. An editor declares the fields
//! on a private typed document. Only the loader can produce a model preview.

use crate::{Failure, Report, check_cancelled, parse_number};
use ecs_app::{Slot, order::Node};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

mod number;
pub use number::Number;

#[cfg(test)]
mod tests;

crate::json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Clone, Debug, Eq, PartialEq)]
    #[serde(rename = "ActivityChange")]
    pub struct Change {
        pub id: String,
        pub value: String,
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "ActivityConfiguration")]
pub struct Configuration {
    pub fields: Vec<Field>,
    pub document: Option<String>,
    pub preview: Option<Report>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "ActivityField")]
pub struct Field {
    pub id: String,
    pub label: String,
    pub value: String,
    pub kind: FieldKind,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "ActivityFieldKind", rename_all = "kebab-case")]
pub enum FieldKind {
    Number { unit: String },
    Choice { options: Vec<Choice> },
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(rename = "ActivityChoice")]
pub struct Choice {
    pub value: String,
    pub label: String,
}

type Edit = dyn Fn(&str, &mut Fields) -> Result<Option<String>, Failure> + Send + Sync;

/// Provide this slot under the loader's ID. Registration order is immaterial.
#[derive(Clone)]
pub struct Editor(Arc<Edit>);

impl Slot for Editor {
    type Item = Node<Self>;
}

impl Editor {
    /// Write the edited value as pretty-printed JSON. Use `with_writer` when
    /// the adapter owns a different encoding, including pre-encoded strings.
    pub fn new<T: Serialize>(
        edit: impl Fn(&str, &mut Fields) -> Result<T, Failure> + Send + Sync + 'static,
    ) -> Self {
        Self::with_writer(edit, |project| {
            serde_json::to_string_pretty(&project)
                .map_err(|e| Failure::new("invalid-editor", e.to_string()))
        })
    }

    /// Parse the input, declare each parameter once and return a private
    /// value. Keep declarations deterministic and free of side effects.
    /// Only an edit invokes the writer. Its UTF-8 output is compiled by the
    /// loader and read back by the editor before it can replace the source.
    pub fn with_writer<T>(
        edit: impl Fn(&str, &mut Fields) -> Result<T, Failure> + Send + Sync + 'static,
        write: impl Fn(T) -> Result<String, Failure> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(move |input, fields| {
            let project = edit(input, fields)?;
            fields.check_consumed()?;
            check_cancelled()?;
            if fields.pass != Pass::Apply {
                return Ok(None);
            }
            write(project).map(Some)
        }))
    }

    fn describe(&self, text: &str, pass: Pass) -> Result<Fields, Failure> {
        let mut fields = Fields::new(pass);
        (self.0)(text, &mut fields)?;
        Ok(fields)
    }

    pub(crate) fn configure(
        &self,
        input: String,
        changes: Vec<Change>,
        preview: impl FnOnce(&str) -> Result<Report, Failure>,
    ) -> Result<Configuration, Failure> {
        check_cancelled()?;
        let text = input.strip_prefix('\u{feff}').unwrap_or(&input);
        if changes.is_empty() {
            return Ok(Configuration {
                fields: self.describe(text, Pass::Read)?.output,
                document: None,
                preview: None,
            });
        }
        let (fields, ids, result) = Fields::apply(changes, |fields| (self.0)(text, fields))?;
        drop(input);
        let document =
            result.ok_or_else(|| Failure::new("invalid-editor", "未返回修改后的文档"))?;
        let preview = preview(&document)?;
        // Even a field declared before a mode selector can depend on that
        // selector. Publish what a fresh read of the saved bytes would see.
        let text = document.strip_prefix('\u{feff}').unwrap_or(&document);
        let updated = self.describe(text, Pass::Refresh)?;
        updated.check_targets(&ids, &fields)?;
        Ok(Configuration {
            fields: updated.output,
            document: Some(document),
            preview: Some(preview),
        })
    }
}

fn invalid_change(message: String) -> Failure {
    Failure::new("invalid-change", message)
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
    /// Declare a form on a private native draft. Only pending inputs may
    /// change the draft. Declarations run again without pending inputs to
    /// check dynamic controls. Discard the entire draft on any failure.
    pub fn edit_draft(
        changes: Vec<Change>,
        mut declare: impl FnMut(&mut Self) -> Result<(), Failure>,
    ) -> Result<Vec<Field>, Failure> {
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
    /// declares. Unlike Editor::configure there is no editable source text
    /// or dynamic second pass: the caller receives a separate value.
    pub fn resolve<T>(
        changes: Vec<Change>,
        declare: impl FnOnce(&mut Self) -> Result<T, Failure>,
    ) -> Result<(Vec<Field>, T), Failure> {
        let mut fields = Self::with_changes(changes)?;
        let result = declare(&mut fields)?;
        fields.check_consumed()?;
        Ok((fields.output, result))
    }

    fn with_changes(changes: Vec<Change>) -> Result<Self, Failure> {
        let mut fields = Self::new(Pass::Apply);
        for Change { id, value } in changes {
            if fields.pending.insert(id.clone(), value).is_some() {
                return Err(invalid_change(format!("重复修改字段 {id:?}")));
            }
        }
        check_cancelled()?;
        Ok(fields)
    }

    fn check_consumed(&self) -> Result<(), Failure> {
        if let Some(id) = self.pending.keys().next() {
            return Err(invalid_change(format!("未知字段 {id:?}")));
        }
        Ok(())
    }

    fn apply<T>(
        changes: Vec<Change>,
        mut declare: impl FnMut(&mut Self) -> Result<T, Failure>,
    ) -> Result<(Self, Vec<String>, T), Failure> {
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

    fn field(&self, id: &str) -> Result<&Field, Failure> {
        self.declared
            .get(id)
            .and_then(|&i| self.output.get(i))
            .ok_or_else(|| invalid_change(format!("字段 {id:?} 在切换前后不可同时编辑")))
    }

    fn check_targets(&self, ids: &[String], applied: &Fields) -> Result<(), Failure> {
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

    fn take(&mut self, id: &str, label: &str) -> Result<Option<String>, Failure> {
        check_cancelled()?;
        if id.trim().is_empty()
            || id.contains('=')
            || label.trim().is_empty()
            || self
                .declared
                .insert(id.to_owned(), self.output.len())
                .is_some()
        {
            return Err(Failure::new(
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
    ) -> Result<(), Failure> {
        let (id, label) = (id.into(), label.into());
        if let Some(token) = self.take(&id, &label)? {
            *value = parse_number(&token)
                .map_err(|e| invalid_change(format!("字段 {id:?} 数字无效，{e}")))?;
        }
        if !value.is_finite() {
            return Err(Failure::invalid(format!("字段 {id:?} 需要有限数值")));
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
    ) -> Result<(), Failure> {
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
    ) -> Result<(), Failure> {
        self.choice_field(id.into(), label.into(), options, value, true)
    }

    fn choice_field(
        &mut self,
        id: String,
        label: String,
        options: Vec<Choice>,
        value: &mut String,
        repairable: bool,
    ) -> Result<(), Failure> {
        let mut allowed = HashSet::new();
        for option in &options {
            if option.label.trim().is_empty() || !allowed.insert(&option.value) {
                return Err(Failure::new(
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
            return Err(Failure::invalid(format!(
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
