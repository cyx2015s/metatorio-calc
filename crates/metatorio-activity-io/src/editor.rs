//! Optional parameter forms for native loaders. An editor declares the fields
//! on a private typed document. Only the loader can produce a model preview.

use crate::{Failure, Report};
use ecs_app::{Slot, order::Node};
use serde::Serialize;
use std::sync::Arc;

// These types also appear in the activity loader's wire format.
pub use metatorio_forms::{Change, Choice, Field, FieldKind, Fields, Number, number_text};

#[cfg(test)]
mod tests;

impl From<metatorio_forms::Error> for Failure {
    fn from(error: metatorio_forms::Error) -> Self {
        match error.code {
            "invalid-field" => Self::invalid(error.message),
            code => Self::new(code, error.message),
        }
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

/// Provide this slot under the loader's ID. Registration order is immaterial.
#[derive(Clone)]
pub struct Editor(Arc<metatorio_forms::TextEditor<Failure>>);

impl Slot for Editor {
    type Item = Node<Self>;
}

impl Editor {
    pub(crate) fn require(id: &str, editor: Option<Self>) -> Result<Self, Failure> {
        editor.ok_or_else(|| {
            Failure::new(
                "read-only-loader",
                format!("活动加载器 {id:?} 未注册编辑器"),
            )
        })
    }

    #[cfg(feature = "game")]
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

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
        Self(Arc::new(metatorio_forms::TextEditor::with_writer(
            edit, write,
        )))
    }
    pub(crate) fn configure(
        &self,
        input: String,
        changes: Vec<Change>,
        preview: impl FnOnce(&str) -> Result<Report, Failure>,
    ) -> Result<Configuration, Failure> {
        let result = self.0.configure(input, changes, preview)?;
        let (document, preview) = result.revision.unzip();
        Ok(Configuration {
            fields: result.fields,
            document,
            preview,
        })
    }
}
