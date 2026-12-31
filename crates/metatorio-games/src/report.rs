//! Optional, bounded presentation for native game commands. Write the
//! summary directly from the typed result, never by parsing a serialized
//! copy. A plain serializable result requires no presentation code.
use serde::Serialize;
use serde_json::Value;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct ReportFact {
    pub label: String,
    pub value: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct ReportTable {
    pub title: String,
    pub columns: Vec<String>,
    pub rows: Vec<ReportRow>,
    pub total: usize,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct ReportRow {
    pub cells: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<ReportIcon>,
}

// Separate from the text allowance. A missing or excessive illustration
// must never hide the row, its caveats or a proposed change.
const PIXEL_BUDGET: usize = 1024 * 1024;

/// A small, self-contained thumbnail. Only the game's presenter knows
/// the native asset identity. No URL, path or interpretation of cell text
/// is needed by a client. Row zero is the top, alpha is unpremultiplied.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct ReportIcon {
    width: u16,
    height: u16,
    #[serde(serialize_with = "encode_rgba")]
    #[cfg_attr(feature = "specta", specta(type = String))]
    pixels: Vec<u8>,
}

impl ReportIcon {
    pub fn rgba(width: u16, height: u16, pixels: Vec<u8>) -> Result<Self, String> {
        if !(1..=256).contains(&width)
            || !(1..=256).contains(&height)
            || pixels.len() != 4 * usize::from(width) * usize::from(height)
        {
            return Err("预览图标需要逐行 RGBA8 像素，长宽各为 1 至 256".into());
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
    pub fn size(&self) -> [usize; 2] {
        [self.width.into(), self.height.into()]
    }
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

fn encode_rgba<S: serde::Serializer>(pixels: &[u8], encoder: S) -> Result<S::Ok, S::Error> {
    // Native consumers borrow the original bytes, JSON clients need a
    // compact representation that doesn't materialize an array of numbers.
    use base64::{display::Base64Display, engine::general_purpose::STANDARD};
    encoder.collect_str(&Base64Display::new(pixels, &STANDARD))
}

/// Offer created by [ReportView::propose]. Its serialized fields are portable
/// editor input. The in-process binding is checked before publication and is
/// never part of a CLI request or an interactive action ID.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct ProposedEdit {
    pub game: String,
    pub capability: String,
    pub provider: String,
    pub label: String,
    pub input: String,
    #[serde(skip)]
    #[cfg_attr(feature = "specta", specta(skip))]
    binding: crate::BindingIdentity,
}

impl ProposedEdit {
    pub(super) fn targets(&self, selected: crate::Binding<'_>) -> bool {
        self.binding.matches(selected)
    }

    fn caption(&self) -> (&str, &str, &str, &str) {
        (&self.game, &self.capability, &self.provider, &self.label)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Default, Serialize)]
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
                binding: editor.binding.identity(),
            }),
            Err(e) => self.notes.push(format!("无法编码建议修改，{e}")),
        }
    }
    // A broken optional preview must never corrupt or suppress the original
    // response. This also covers authors constructing the public DTO by hand.
    pub(crate) fn bounded(mut self) -> Self {
        self.bound_edits();
        // Keep complete warnings and facts ahead of the tables. Losing a
        // warning about replacing existing rows because one name or cell
        // was large would turn confirmation into a blind edit.
        let mut budget = 128 * 1024usize;
        let mut take = |size: usize| {
            if let Some(left) = budget.checked_sub(size) {
                budget = left;
                true
            } else {
                false
            }
        };
        let before = self.notes.len() + self.facts.len() + self.tables.len();
        self.notes.retain(|text| take(text.len() + 16));
        self.facts
            .retain(|fact| take(fact.label.len() + fact.value.len() + 32));
        self.tables.retain_mut(|t| {
            t.total = t.total.max(t.rows.len());
            t.rows.truncate(20);
            if t.rows.is_empty()
                || t.columns.is_empty()
                || t.rows.iter().any(|row| row.cells.len() != t.columns.len())
            {
                return false;
            }
            // Charge empty cells too. Never cut off an individual ID or
            // attach a row to the wrong column to fit the text budget.
            let cells = std::iter::once(&t.title)
                .chain(&t.columns)
                .chain(t.rows.iter().flat_map(|r| &r.cells));
            take(cells.map(|v| v.len() + 16).sum())
        });
        let mut remaining = PIXEL_BUDGET;
        let mut omitted = false;
        for row in self.tables.iter_mut().flat_map(|t| &mut t.rows) {
            if let Some(icon) = &row.icon {
                if let Some(left) = remaining.checked_sub(icon.pixels.len() / 4) {
                    remaining = left;
                } else {
                    row.icon = None;
                    omitted = true;
                }
            }
        }
        if before != self.notes.len() + self.facts.len() + self.tables.len() {
            self.notes
                .push("部分摘要过长或格式无效，已省略。可下载完整运行结果。".into());
        }
        if omitted {
            self.notes
                .push("本次摘要图标过多，部分行只显示文字。".into());
        }
        self
    }

    // Independent plugins may use the same caption. Within a single
    // provider, two indistinguishable buttons must not mean different edits.
    // The resulting order and budget never depend on registration order.
    fn bound_edits(&mut self) {
        let mut omitted = false;
        self.edits.retain_mut(|edit| {
            let label = edit.label.trim();
            if label.is_empty() || label.len() > 512 || edit.input.is_empty() {
                omitted = true;
                return false;
            }
            if label.len() != edit.label.len() {
                edit.label = label.to_owned();
            }
            true
        });
        self.edits
            .sort_unstable_by(|a, b| a.caption().cmp(&b.caption()));
        let mut offers = std::mem::take(&mut self.edits).into_iter().peekable();
        // The caller explicitly requested portable edits (CLI --view) or
        // keeps them locally. Only captions are rendered on the screen.
        let mut caption_budget = 128 * 1024usize;
        while let Some(edit) = offers.next() {
            let mut ambiguous = false;
            while let Some(other) = offers.next_if(|o| o.caption() == edit.caption()) {
                ambiguous |= other.input != edit.input;
            }
            let caption = edit.game.len()
                + edit.capability.len()
                + edit.provider.len()
                + edit.label.len()
                + 16;
            if ambiguous || caption > caption_budget {
                omitted = true;
                continue;
            }
            caption_budget -= caption;
            self.edits.push(edit);
        }
        if omitted {
            self.notes
                .push("部分建议未显示，原因是标题过长、输入为空或同一来源的标题有歧义。".into());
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
        self.push_table(title, columns, items, prefer, |item| ReportRow {
            cells: row(item).into(),
            icon: None,
        });
    }

    /// Resolve only visible rows, before returning to the UI thread. Raw
    /// results and saved documents never contain presenter assets.
    pub fn table_with_icons<const N: usize, T>(
        &mut self,
        title: impl Into<String>,
        columns: [&str; N],
        items: &[T],
        mut row: impl FnMut(&T) -> [String; N],
        mut icon: impl FnMut(&T) -> Result<Option<ReportIcon>, String>,
    ) {
        let mut fault = None;
        self.push_table(
            title,
            columns,
            items,
            |_| true,
            |item| {
                let icon = icon(item).unwrap_or_else(|e| {
                    fault.get_or_insert(e);
                    None
                });
                ReportRow {
                    cells: row(item).into(),
                    icon,
                }
            },
        );
        if let Some(reason) = fault {
            self.notes.push(format!("部分图标无法显示，{reason}"));
        }
    }

    fn push_table<const N: usize, T>(
        &mut self,
        title: impl Into<String>,
        columns: [&str; N],
        items: &[T],
        prefer: impl Fn(&T) -> bool,
        row: impl FnMut(&T) -> ReportRow,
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
                .map(row)
                .collect(),
            total: items.len(),
        });
    }
}

/// A UI gets the original lossless JSON text and a bounded preview
/// in the same response. No extra command or second solve is needed.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct GameQuery {
    pub raw: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worksheet: Option<std::sync::Arc<crate::worksheet::Worksheet>>,
    /// A failed interactive solve may point at controls in that worksheet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<crate::worksheet::SheetProblem>,
    pub view: Option<ReportView>,
    /// Interactive alternatives. The actual versions and editor inputs stay
    /// on the host that authorized them, outside the presentation budget.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<PreparedEdit>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct PreparedEdit {
    pub id: String,
    pub capability: String,
    pub provider: String,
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
            binding: crate::BindingIdentity {
                services: std::sync::Weak::new(),
                registration: std::sync::Weak::<()>::new(),
            },
        };
        let edits = vec![
            offer("c", "1"),
            offer("b", "3"),
            offer("b", "4"),
            offer("a", "2"),
            offer("c", "1"),
            offer("bad", "1"),
            offer("bad", &"2".repeat(128 * 1024 + 1)),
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
    }

    #[test]
    fn damaged_and_over_budget_images_degrade_to_readable_rows() {
        let mut view = ReportView::default();
        let numbers: Vec<_> = (0..21).collect();
        view.table_with_icons(
            "parts",
            ["article"],
            &numbers,
            |n| [n.to_string()],
            |n| match n {
                0 => ReportIcon::rgba(2, 2, vec![0; 8]).map(Some),
                1 => ReportIcon::rgba(257, 1, vec![0; 4 * 257]).map(Some),
                20 => panic!("off-screen asset should not be read"),
                _ => ReportIcon::rgba(256, 256, vec![255; 4 * 256 * 256]).map(Some),
            },
        );
        let visible = view.bounded();
        let table = &visible.tables[0];
        assert_eq!(table.total, numbers.len());
        assert_eq!(table.rows.len(), 20);
        for (n, row) in table.rows.iter().enumerate() {
            assert_eq!(row.cells, [n.to_string()]);
        }
        assert!(table.rows[..2].iter().all(|row| row.icon.is_none()));
        assert!(table.rows[2].icon.is_some());
        assert!(table.rows.last().unwrap().icon.is_none());
        assert!(!visible.notes.is_empty());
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
        view.tables[0].rows[0].cells.push("extra".to_string());
        assert!(view.bounded().tables.is_empty());
        let mut heavy = ReportView::default();
        heavy.fact("label", "x".repeat(200_000));
        heavy.fact("removed", 3);
        heavy.notes.push("remove all".into());
        let visible = heavy.bounded();
        assert_eq!(visible.notes[0], "remove all");
        let [fact] = visible.facts.as_slice() else {
            panic!("missing change count")
        };
        assert_eq!(fact.value, "3");
    }
}
