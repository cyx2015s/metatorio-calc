//! A native editor can expose named collections alongside a live solve.
//! Row identities are scoped to one document ticket. No model or document
//! bytes round-trip through the UI. A cell stays text until its owner parses it.
use crate::{Document, Editor, Response, Selected};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// One edit is a nonempty list of row changes. All addresses come from the
/// same immutable worksheet, even if one change renames or removes a row.
/// The editor receives the entire list once to resolve identities before
/// making changes. The game validates and publishes only the final draft.
pub trait WorksheetEditor: Editor<Change = Vec<RowEdit>> {
    /// Read only the current controls. Do not evaluate the plan to populate
    /// the editor: the user must be able to fix infeasible documents too.
    fn worksheet(
        document: &Self::Document,
        selected: Selected<'_, Self>,
    ) -> Result<Worksheet, String>;

    /// The caller chooses a preset, never a replacement set of arguments.
    /// An editor can attach navigation to an error it can explain, using
    /// this exact provider's controls. The normal game solve is the default.
    fn solve<'a>(
        document: &'a Self::Document,
        _: Selected<'a, Self>,
        input: <Self::Document as Document>::Solve,
    ) -> Result<impl Response + 'a, SheetProblem> {
        Ok(document.solve(input)?)
    }
}

/// Empty input reads the current form. A preset executes its native solve.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SheetRequest {
    pub preset: Option<String>,
}

/// An explanation does not grant edit authority. An existing row may only
/// be revealed. A suggested insertion always needs explicit confirmation.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct SheetHint {
    pub label: String,
    pub group: String,
    pub row: Option<String>,
    pub initial: BTreeMap<String, String>,
}

impl SheetHint {
    pub fn reveal(
        label: impl Into<String>,
        group: impl Into<String>,
        row: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            group: group.into(),
            row: Some(row.into()),
            initial: BTreeMap::new(),
        }
    }

    pub fn insert(
        label: impl Into<String>,
        group: impl Into<String>,
        initial: BTreeMap<String, String>,
    ) -> Self {
        Self {
            label: label.into(),
            group: group.into(),
            row: None,
            initial,
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct SheetProblem {
    pub message: String,
    pub hints: Vec<SheetHint>,
}

impl From<String> for SheetProblem {
    fn from(message: String) -> Self {
        Self {
            message,
            hints: Vec::new(),
        }
    }
}

/// All rows in a group use the same fields. Lists are shared, for example
/// by purchases and deliveries. The first solve preset is the default.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Default, Serialize)]
pub struct Worksheet {
    pub presets: Vec<SolvePreset>,
    pub lists: BTreeMap<String, Vec<SheetChoice>>,
    pub groups: Vec<SheetGroup>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct SolvePreset {
    pub id: String,
    pub title: String,
    pub description: String,
    /// Opaque arguments for this game's native solve. No client-side merging.
    pub input: String,
    /// Request explicit approval before the first solve of this preset
    /// for the current open project (for example a known approximation).
    pub consent: Option<String>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct SheetChoice {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<crate::AssetKey>,
    pub value: String,
    pub title: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Default, Serialize)]
pub struct SheetGroup {
    pub id: String,
    pub title: String,
    pub description: String,
    pub fields: Vec<SheetField>,
    pub rows: Vec<SheetRow>,
    /// Label for inserting a record. None for a fixed set of rows.
    pub add: Option<String>,
    pub expanded: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Default, Serialize)]
pub struct SheetRow {
    pub id: String,
    pub title: String,
    pub values: BTreeMap<String, String>,
    pub removable: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct SheetField {
    pub id: String,
    pub title: String,
    pub initial: String,
    /// Empty text is allowed for an optional input, e.g. an uncapped limit.
    pub optional: bool,
    pub input: CellInput,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CellInput {
    Number { unit: String },
    Choice { list: String },
}

impl SheetField {
    pub fn number(id: &str, title: &str, unit: &str, initial: &str, optional: bool) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            initial: initial.into(),
            optional,
            input: CellInput::Number { unit: unit.into() },
        }
    }
    pub fn choice(id: &str, title: &str, list: &str, initial: &str) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            initial: initial.into(),
            optional: false,
            input: CellInput::Choice { list: list.into() },
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum RowEdit {
    /// None inserts a new row. Send every field of just this record,
    /// including empty optional fields. The editor validates all values.
    Set {
        group: String,
        row: Option<String>,
        values: BTreeMap<String, String>,
    },
    Remove {
        group: String,
        row: String,
    },
}

impl RowEdit {
    pub fn parts(&self) -> (&str, Option<&str>, Option<&BTreeMap<String, String>>) {
        match self {
            Self::Set { group, row, values } => (group, row.as_deref(), Some(values)),
            Self::Remove { group, row } => (group, Some(row), None),
        }
    }
}

impl Worksheet {
    pub(crate) fn offers(&self, hint: &SheetHint) -> bool {
        let Some(group) = self.groups.iter().find(|g| g.id == hint.group) else {
            return false;
        };
        if let Some(id) = &hint.row {
            hint.initial.is_empty() && group.rows.iter().any(|r| r.id == *id)
        } else {
            group.add.is_some()
                && hint.initial.iter().all(|(id, value)| {
                    group
                        .fields
                        .iter()
                        .any(|f| f.id == *id && self.check_value(f, value).is_ok())
                })
        }
    }

    /// Check addresses and advertised controls against the original sheet.
    /// Prices, rates and other domain invariants still belong to the game.
    pub(crate) fn check_edits(&self, changes: &[RowEdit]) -> Result<(), String> {
        if changes.is_empty() {
            return Err("请至少提交一处修改".into());
        }
        let mut touched = HashSet::new();
        for change in changes {
            let (group, row, values) = change.parts();
            if let Some(row) = row
                && !touched.insert((group, row))
            {
                return Err("同一条记录只能提交一次，请合并修改".into());
            }
            self.check_row(group, row, values)?;
        }
        Ok(())
    }

    fn check_row(
        &self,
        group: &str,
        row: Option<&str>,
        values: Option<&BTreeMap<String, String>>,
    ) -> Result<(), String> {
        let group = self
            .groups
            .iter()
            .find(|g| g.id == group)
            .ok_or("没有这个编辑分组")?;
        if let Some(id) = row {
            let row = group
                .rows
                .iter()
                .find(|r| r.id == id)
                .ok_or("要编辑的记录已不存在")?;
            if values.is_none() && !row.removable {
                return Err("这条记录不能删除".into());
            }
        } else if group.add.is_none() {
            return Err("此分组不能添加记录".into());
        }
        let Some(values) = values else {
            return Ok(());
        };
        if values.len() != group.fields.len() {
            return Err("请提交这一行的全部字段".into());
        }
        for field in &group.fields {
            let value = values
                .get(&field.id)
                .ok_or_else(|| format!("缺少{}", field.title))?;
            self.check_value(field, value)?;
        }
        Ok(())
    }

    fn check_value(&self, field: &SheetField, value: &str) -> Result<(), String> {
        if field.optional && value.is_empty() {
            return Ok(());
        }
        match &field.input {
            CellInput::Choice { list }
                if !self
                    .lists
                    .get(list)
                    .is_some_and(|choices| choices.iter().any(|choice| choice.value == value)) =>
            {
                return Err(format!("请选择有效的{}", field.title));
            }
            CellInput::Number { .. } if !value.parse::<f64>().is_ok_and(f64::is_finite) => {
                return Err(format!("{}需要有效数值", field.title));
            }
            _ => {}
        }
        Ok(())
    }
}
