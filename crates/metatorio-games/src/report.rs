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
    /// Independent alternatives for the same document ticket. Applying one
    /// never implies applying the rest or choosing a default for a service.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<ProposedEdit>,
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
            Ok(input) => self.edits.push(ProposedEdit {
                game: C::GAME.to_owned(),
                capability: C::ID.to_owned(),
                provider: editor.id().to_owned(),
                label: label.into(),
                input,
            }),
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
        self.bound_edits();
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
                edits: self.edits,
                ..Self::default()
            };
        }
        self
    }

    // Independent plugins may use the same caption. Within a single
    // provider, two indistinguishable buttons must not mean different edits.
    // The resulting order and budget never depend on registration order.
    fn bound_edits(&mut self) {
        let mut offers = std::collections::BTreeMap::new();
        let mut omitted = false;
        for ProposedEdit {
            game,
            capability,
            provider,
            label,
            input,
        } in self.edits.drain(..)
        {
            let label = label.trim();
            if label.is_empty() || label.len() > 512 || input.is_empty() || input.len() > 128 * 1024
            {
                omitted = true;
                continue;
            }
            offers
                .entry((game, capability, provider, label.to_owned()))
                .and_modify(|stored: &mut Option<String>| {
                    if stored.as_ref() != Some(&input) {
                        *stored = None;
                    }
                })
                .or_insert(Some(input));
        }
        let mut input_budget = 128 * 1024usize;
        let mut caption_budget = 128 * 1024usize;
        for ((game, capability, provider, label), input) in offers {
            let Some(input) = input else {
                omitted = true;
                continue;
            };
            let caption = game.len() + capability.len() + provider.len() + label.len() + 16;
            if caption > caption_budget || input.len() > input_budget {
                omitted = true;
                continue;
            }
            input_budget -= input.len();
            caption_budget -= caption;
            self.edits.push(ProposedEdit {
                game,
                capability,
                provider,
                label,
                input,
            });
        }
        if omitted {
            self.notes
                .push("已隐藏过大、无效或同一来源标签有歧义的建议，完整结果可查看。".into());
        }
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
        row: impl FnMut(&T) -> [String; N],
    ) {
        self.table_first(title, columns, items, |_| true, row)
    }

    /// Show the most relevant rows of a bounded preview first, preserving
    /// order within either group. No sort or full set of temporary indexes.
    pub fn table_first<const N: usize, T>(
        &mut self,
        title: impl Into<String>,
        columns: [&str; N],
        items: &[T],
        prefer: impl Fn(&T) -> bool,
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
                .filter(|item| prefer(item))
                .chain(items.iter().filter(|item| !prefer(item)))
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
    /// Only a document host can issue a handle for a native version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared: Option<PreparedEdit>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize, Deserialize)]
pub struct PreparedEdit {
    pub id: String,
    pub label: String,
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
    fn invalid_or_ambiguous_edits_do_not_hide_independent_choices() {
        let offer = |provider: &str, input: &str| ProposedEdit {
            game: "test".into(),
            capability: "save".into(),
            label: "Apply".into(),
            provider: provider.into(),
            input: input.into(),
        };
        let edits = vec![
            offer("c", "1"),
            offer("b", "3"),
            offer("b", "4"),
            offer("a", "2"),
            offer("c", "1"),
            offer("bad", &"1".repeat(128 * 1024 + 1)),
        ];
        let preview = ReportView {
            edits,
            ..Default::default()
        }
        .bounded();
        assert!(!preview.notes.is_empty());
        let [first, second]: [_; 2] = preview.edits.try_into().unwrap();
        assert_eq!((&*first.provider, &*first.input), ("a", "2"));
        assert_eq!((&*second.provider, &*second.input), ("c", "1"));

        let full = " ".repeat(128 * 1024 - 2) + "{}";
        let edits = vec![offer("z", "1"), offer("a", &full)];
        let preview = ReportView {
            edits,
            ..Default::default()
        }
        .bounded();
        assert!(!preview.notes.is_empty());
        let [only]: [_; 1] = preview.edits.try_into().unwrap();
        assert_eq!(only.input, full);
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
