//! Optional, bounded presentation for native game commands. Write the
//! summary directly from the typed result, never by parsing a serialized
//! copy. A plain serializable result requires no presentation code.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize, Deserialize)]
pub struct ReportFact {
    pub label: String,
    pub value: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize, Deserialize)]
pub struct ReportTable {
    pub title: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub total: usize,
}

/// An ordinary editor request, prepared from a concrete result. The user
/// still initiates the edit against the original host ticket. No callback,
/// command name or path is passed to the UI. Input stays exact JSON text.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize, Deserialize)]
pub struct ProposedEdit {
    pub game: String,
    pub capability: String,
    pub provider: String,
    pub label: String,
    pub input: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ReportView {
    pub facts: Vec<ReportFact>,
    pub notes: Vec<String>,
    pub tables: Vec<ReportTable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<ProposedEdit>,
}

impl ReportView {
    /// Offer the exact delta, rather than a request to rerun an optimizer.
    /// Failure to encode a convenience action never discards the result.
    pub fn propose<C: crate::Editor>(
        &mut self,
        editor: crate::Selected<'_, C>,
        label: impl Into<String>,
        change: &C::Change,
    ) where
        C::Change: Serialize,
    {
        match serde_json::to_string(change) {
            Ok(input) => {
                self.edit = Some(ProposedEdit {
                    game: C::GAME.to_owned(),
                    capability: C::ID.to_owned(),
                    provider: editor.id().to_owned(),
                    label: label.into(),
                    input,
                })
            }
            Err(e) => self.notes.push(format!("无法编码建议修改，{e}")),
        }
    }
    // A broken optional preview must never corrupt or suppress the original
    // response. This also covers authors constructing the public DTO by hand.
    pub(crate) fn bounded(mut self) -> Self {
        self.tables
            .retain(|t| !t.columns.is_empty() && !t.rows.is_empty());
        for t in &mut self.tables {
            t.total = t.total.max(t.rows.len());
            t.rows.truncate(20);
        }
        let invalid = self
            .tables
            .iter()
            .any(|t| t.rows.iter().any(|row| row.len() != t.columns.len()));
        if self.edit.as_ref().is_some_and(|e| {
            e.label.trim().is_empty() || e.label.len() > 512 || e.input.len() > 128 * 1024
        }) {
            self.edit = None;
            self.notes
                .push("建议修改过大或标签无效，已保留完整结果。".into());
        }
        let budget = {
            let mut text = self
                .notes
                .iter()
                .chain(self.facts.iter().flat_map(|f| [&f.label, &f.value]))
                .chain(self.tables.iter().flat_map(|t| {
                    std::iter::once(&t.title)
                        .chain(&t.columns)
                        .chain(t.rows.iter().flatten())
                }));
            // Include overhead per cell, so a grid of empty strings cannot
            // bypass the text budget. The raw result has no such limit.
            text.try_fold(128 * 1024usize, |n, v| n.checked_sub(v.len() + 16))
        };
        if invalid || budget.is_none() {
            return Self {
                notes: vec!["摘要过大或表格结构无效，请查看完整结果。".into()],
                ..Self::default()
            };
        }
        self
    }

    pub fn fact(&mut self, label: impl Into<String>, value: impl ToString) {
        self.facts.push(ReportFact {
            label: label.into(),
            value: value.to_string(),
        });
    }
    /// Render only a short preview even for a million-row raw result.
    /// Width is checked at compile time, and the original row count is kept.
    pub fn table<const N: usize, T>(
        &mut self,
        title: impl Into<String>,
        columns: [&str; N],
        items: &[T],
        mut row: impl FnMut(&T) -> [String; N],
    ) {
        if items.is_empty() {
            return;
        }
        self.tables.push(ReportTable {
            title: title.into(),
            columns: columns.into_iter().map(String::from).collect(),
            rows: items
                .iter()
                .take(20)
                .map(|item| Vec::from(row(item)))
                .collect(),
            total: items.len(),
        });
    }
}

/// A UI gets the original lossless JSON text and a small, text-only view
/// in the same response. No extra command or second solve is needed.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize, Deserialize)]
pub struct GameQuery {
    pub raw: String,
    pub view: Option<ReportView>,
}

pub trait Response {
    #[doc(hidden)]
    fn encode(self, view: bool) -> Result<(Value, Option<ReportView>), String>;
}

impl<T: Serialize> Response for T {
    fn encode(self, _: bool) -> Result<(Value, Option<ReportView>), String> {
        Ok((serde_json::to_value(self).map_err(|e| e.to_string())?, None))
    }
}

struct Presented<T, F>(T, F);
impl<T: Serialize, F: FnOnce(&T) -> ReportView> Response for Presented<T, F> {
    fn encode(self, view: bool) -> Result<(Value, Option<ReportView>), String> {
        let preview = view.then(|| (self.1)(&self.0));
        Ok((
            serde_json::to_value(self.0).map_err(|e| e.to_string())?,
            preview,
        ))
    }
}

/// Opt in for one command. CLI and MCP readers requesting only the raw
/// result never execute this callback.
pub fn present<T: Serialize, F: FnOnce(&T) -> ReportView>(value: T, view: F) -> impl Response {
    Presented(value, view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_request_never_runs_the_optional_renderer() {
        let value = present(u64::MAX, |_| panic!("raw reader must skip UI computation"));
        assert_eq!(value.encode(false).unwrap().0, u64::MAX);
    }

    #[test]
    fn only_preview_rows_are_formatted_and_invalid_shapes_fall_back() {
        let mut view = ReportView::default();
        let mut calls = 0;
        view.table("data", ["name"], &[0; 2048], |v| {
            calls += 1;
            [v.to_string()]
        });
        assert_eq!(calls, 20);
        assert_eq!(view.tables[0].total, 2048);
        view.tables[0].rows[0].push("extra".to_string());
        assert!(view.bounded().tables.is_empty());
        let mut heavy = ReportView::default();
        heavy.fact("label", "x".repeat(200_000));
        assert!(heavy.bounded().facts.is_empty());
    }
}
