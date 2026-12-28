//! Reopen a text editor's own output before handing it to the caller.
use super::{Change, Error, Field, Fields, Pass, check_cancelled};

type Edit<E> = dyn Fn(&str, &mut Fields) -> Result<Option<String>, E> + Send + Sync;
pub struct TextEditor<E = Error>(Box<Edit<E>>);

/// A read has no revision. An edit always pairs the accepted bytes with
/// the result of validating those exact bytes.
#[derive(Debug)]
pub struct TextEdit<T> {
    pub fields: Vec<Field>,
    pub revision: Option<(String, T)>,
}

impl<E: From<Error>> TextEditor<E> {
    /// Parse the input, declare each parameter once and return a private
    /// value. Keep declarations deterministic and free of side effects.
    /// Only an edit invokes the writer. Its UTF-8 output is validated by
    /// the caller and read back before it can replace the source.
    pub fn with_writer<T>(
        edit: impl Fn(&str, &mut Fields) -> Result<T, E> + Send + Sync + 'static,
        write: impl Fn(T) -> Result<String, E> + Send + Sync + 'static,
    ) -> Self {
        Self(Box::new(move |input, fields| {
            let project = edit(input, fields)?;
            fields.check_consumed()?;
            check_cancelled()?;
            if fields.pass != Pass::Apply {
                return Ok(None);
            }
            write(project).map(Some)
        }))
    }

    fn describe(&self, text: &str, pass: Pass) -> Result<Fields, E> {
        let mut fields = Fields::new(pass);
        (self.0)(text, &mut fields)?;
        Ok(fields)
    }

    pub fn configure<T>(
        &self,
        input: String,
        changes: Vec<Change>,
        preview: impl FnOnce(&str) -> Result<T, E>,
    ) -> Result<TextEdit<T>, E> {
        check_cancelled()?;
        let text = input.strip_prefix('\u{feff}').unwrap_or(&input);
        if changes.is_empty() {
            return Ok(TextEdit {
                fields: self.describe(text, Pass::Read)?.output,
                revision: None,
            });
        }
        let (fields, ids, result) = Fields::apply(changes, |fields| (self.0)(text, fields))?;
        drop(input);
        let document = result.ok_or_else(|| Error::new("invalid-editor", "未返回修改后的文档"))?;
        let preview = preview(&document)?;
        // Even a field declared before a mode selector can depend on that
        // selector. Publish what a fresh read of the saved bytes would see.
        let text = document.strip_prefix('\u{feff}').unwrap_or(&document);
        let updated = self.describe(text, Pass::Refresh)?;
        updated.check_targets(&ids, &fields)?;
        Ok(TextEdit {
            fields: updated.output,
            revision: Some((document, preview)),
        })
    }
}
