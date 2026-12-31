//! A mechanism edits only its own typed settings. The worksheet owns the
//! group identity, list namespace and application to the private draft.
use super::{Context, Material, Mechanism};
use metatorio_games::worksheet::{SheetChoice, SheetField};
use serde::Serialize;
use std::collections::BTreeMap;

#[cfg(feature = "editors")]
use {
    super::{CapacityOwner, decode, encode},
    crate::model::Gap,
    crate::order::Draft,
    metatorio_games::worksheet::{CellInput, RowEdit, SheetGroup, SheetHint, SheetRow, Worksheet},
    serde_json::Value,
};

type Values = BTreeMap<String, String>;

/// One fixed row. Each field's initial value is its current value. Choice
/// lists are local to this family and may depend on the current catalog.
pub struct SettingsRow {
    pub title: String,
    pub description: String,
    pub fields: Vec<SheetField>,
    pub lists: BTreeMap<String, Vec<SheetChoice>>,
}

/// A plugin may supply these controls independently of the host's decision
/// to install the worksheet. Only the worksheet needs the erased writer.
#[non_exhaustive]
pub struct SettingsEditor<S> {
    pub read: fn(Context<'_>, Option<S>) -> Result<Option<SettingsRow>, String>,
    pub edit: fn(Context<'_>, Values) -> Result<Option<S>, String>,
    source: Option<fn(Context<'_>, Option<S>, Material) -> Option<String>>,
    #[cfg(feature = "editors")]
    encode: fn(&S) -> Result<Value, String>,
}

impl<S: Serialize> SettingsEditor<S> {
    /// A missing row hides the controls. A missing replacement clears the
    /// settings. Only authors opting into editing need serializable settings.
    pub fn new(
        read: fn(Context<'_>, Option<S>) -> Result<Option<SettingsRow>, String>,
        edit: fn(Context<'_>, Values) -> Result<Option<S>, String>,
    ) -> Self {
        Self {
            read,
            edit,
            source: None,
            #[cfg(feature = "editors")]
            encode,
        }
    }

    /// Optional route to these settings when a material has no sufficient
    /// source. Called only after a proven shortage on an automatic solve.
    pub fn suggest_source(
        mut self,
        suggest: fn(Context<'_>, Option<S>, Material) -> Option<String>,
    ) -> Self {
        self.source = Some(suggest);
        self
    }
}

#[cfg(feature = "editors")]
fn group_id(kind: &str) -> String {
    format!("mechanism:{kind}")
}

#[cfg(feature = "editors")]
fn current<S: serde::de::DeserializeOwned>(
    ctx: Context<'_>,
    kind: &str,
) -> Result<Option<S>, String> {
    ctx.project
        .rules()
        .parameters
        .get(kind)
        .map(decode)
        .transpose()
}

pub(super) trait Controls {
    #[cfg(feature = "editors")]
    fn source(
        &self,
        ctx: Context<'_>,
        kind: &str,
        material: Material,
    ) -> Result<Option<String>, String>;
    #[cfg(feature = "editors")]
    fn row(&self, ctx: Context<'_>, kind: &str) -> Result<Option<SettingsRow>, String>;
    #[cfg(feature = "editors")]
    fn change(&self, ctx: Context<'_>, values: Values) -> Result<Option<Value>, String>;
}

impl<M: Mechanism> Controls for M {
    #[cfg(feature = "editors")]
    fn source(
        &self,
        ctx: Context<'_>,
        kind: &str,
        material: Material,
    ) -> Result<Option<String>, String> {
        let Some(suggest) = self.settings_editor().and_then(|e| e.source) else {
            return Ok(None);
        };
        Ok(suggest(ctx, current(ctx, kind)?, material))
    }
    #[cfg(feature = "editors")]
    fn row(&self, ctx: Context<'_>, kind: &str) -> Result<Option<SettingsRow>, String> {
        let Some(editor) = self.settings_editor() else {
            return Ok(None);
        };
        (editor.read)(ctx, current(ctx, kind)?)
    }
    #[cfg(feature = "editors")]
    fn change(&self, ctx: Context<'_>, values: Values) -> Result<Option<Value>, String> {
        let editor = self.settings_editor().ok_or("该机制不支持工作表编辑")?;
        (editor.edit)(ctx, values)?
            .as_ref()
            .map(editor.encode)
            .transpose()
    }
}

#[cfg(feature = "editors")]
impl Context<'_> {
    pub(crate) fn settings_hints(
        self,
        automatic: bool,
        gap: &Gap,
    ) -> Result<Vec<SheetHint>, String> {
        let mut hints = Vec::new();
        match gap {
            Gap::Material { material, .. } if automatic => {
                for (kind, family) in &self.families.0 {
                    if let Some(label) = family.0.source(self, kind, *material)? {
                        hints.push(SheetHint::reveal(label, group_id(kind), kind));
                    }
                }
            }
            Gap::Capacity { key, .. } => {
                if let CapacityOwner::Mechanism(kind) = &key.owner {
                    hints.push(SheetHint::reveal("查看可用额度", group_id(kind), kind));
                }
            }
            _ => {}
        }
        Ok(hints)
    }

    pub(crate) fn append_settings(self, sheet: &mut Worksheet) -> Result<(), String> {
        for (kind, family) in &self.families.0 {
            let Some(mut row) = family.0.row(self, kind)? else {
                continue;
            };
            // A stock group may be absent from this catalog but still have
            // a native edit handler. Keep all extension groups disjoint.
            let group = group_id(kind);
            if sheet.groups.iter().any(|g| g.id == group) {
                return Err(format!("生产机制 {kind} 与已有工作表分组重名"));
            }
            let mut values = Values::new();
            for field in &mut row.fields {
                if values
                    .insert(field.id.clone(), field.initial.clone())
                    .is_some()
                {
                    return Err(format!("{kind} 参数字段重复 {}", field.id));
                }
                if let CellInput::Choice { list } = &mut field.input {
                    if !row.lists.contains_key(list) {
                        return Err(format!("{kind} 缺少选项表 {list}"));
                    }
                    *list = format!("{group}:{list}");
                }
            }
            for (name, choices) in row.lists {
                let key = format!("{group}:{name}");
                if sheet.lists.contains_key(&key) {
                    return Err(format!("工作表选项表重名 {key}"));
                }
                sheet.lists.insert(key, choices);
            }
            sheet.groups.push(SheetGroup {
                id: group,
                title: row.title,
                description: row.description,
                fields: row.fields,
                rows: vec![SheetRow {
                    id: kind.clone(),
                    values,
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        Ok(())
    }

    pub(crate) fn edit_settings(self, draft: &mut Draft, edit: RowEdit) -> Result<(), String> {
        // The SDK already matched this fixed row to its own group. Its ID
        // is the registration key, so no display or group string is parsed.
        let RowEdit::Set {
            row: Some(kind),
            values,
            ..
        } = edit
        else {
            return Err("不能删除机制参数行".into());
        };
        let family = self.family(&kind)?;
        draft.update_parameter(kind, family.methods.change(self, values)?);
        Ok(())
    }
}
