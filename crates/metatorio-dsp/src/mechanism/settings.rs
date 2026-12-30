//! A mechanism edits only its own typed settings. The worksheet owns the
//! group identity, list namespace and application to the private draft.
use super::{Context, Mechanism};
use metatorio_games::worksheet::{SheetChoice, SheetField};
use serde::Serialize;
use std::collections::BTreeMap;

#[cfg(feature = "editors")]
use {
    super::{Families, decode, encode},
    crate::order::{Draft, RuleChange},
    metatorio_games::worksheet::{CellInput, RowEdit, SheetGroup, SheetRow, Worksheet},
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
    #[cfg(feature = "editors")]
    encode: fn(&Option<S>) -> Result<Value, String>,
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
            #[cfg(feature = "editors")]
            encode,
        }
    }
}

pub(super) trait Controls {
    #[cfg(feature = "editors")]
    fn row(&self, ctx: Context<'_>, kind: &str) -> Result<Option<SettingsRow>, String>;
    #[cfg(feature = "editors")]
    fn change(&self, ctx: Context<'_>, values: Values) -> Result<Value, String>;
}

impl<M: Mechanism> Controls for M {
    #[cfg(feature = "editors")]
    fn row(&self, ctx: Context<'_>, kind: &str) -> Result<Option<SettingsRow>, String> {
        let Some(editor) = self.settings_editor() else {
            return Ok(None);
        };
        let current = ctx
            .project
            .rules()
            .parameters
            .get(kind)
            .map(decode)
            .transpose()?;
        (editor.read)(ctx, current)
    }
    #[cfg(feature = "editors")]
    fn change(&self, ctx: Context<'_>, values: Values) -> Result<Value, String> {
        let editor = self.settings_editor().ok_or("该机制不支持工作表编辑")?;
        (editor.encode)(&(editor.edit)(ctx, values)?)
    }
}

#[cfg(feature = "editors")]
impl Families {
    pub(crate) fn append_settings(
        &self,
        ctx: Context<'_>,
        sheet: &mut Worksheet,
    ) -> Result<(), String> {
        for (kind, family) in &self.0 {
            let Some(mut row) = family.0.row(ctx, kind)? else {
                continue;
            };
            // A stock group may be absent from this catalog but still have
            // a native edit handler. Keep all extension groups disjoint.
            let group = format!("mechanism:{kind}");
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

    pub(crate) fn edit_settings(
        &self,
        ctx: Context<'_>,
        draft: &mut Draft,
        edit: RowEdit,
    ) -> Result<(), String> {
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
        let (_, family) = self.resolve(&kind)?;
        let next = family.change(ctx, values)?;
        draft.update_rules(RuleChange {
            parameters: [(kind, next)].into(),
            ..Default::default()
        });
        Ok(())
    }
}
