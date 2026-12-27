//! A provider describes the choices in its own save fragment. The host owns
//! the force, base, source identity and editor. Saved values are inert data.
//! A recompiled projection is always derived from the original dump.
use crate::activities::editor::{Change, Choice, Field, FieldKind, Fields};
use ecs_app::{App, Slot, Slots};
use metatorio_data::profile::{Authoring, Profile, Selection};
use metatorio_json::json_record;
use metatorio_lua::form::Program;
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::Arc};

#[cfg(test)]
mod tests;

json_record! {
    struct Capture {
        version: u32,
        base_context: String,
        save: String,
        force: String,
        revision: String,
        providers: Vec<Provider>,
    }
}

json_record! {
    struct Provider {
        id: String,
        version: String,
        payload: Value,
        #[serde(default,skip_serializing_if="BTreeMap::is_empty")]
        labels: BTreeMap<String,String>,
    }
}

json_record! {
    struct FieldSpec {
        id: String,
        label: String,
        value: String,
        #[serde(default)]
        help: String,
        options: Vec<Variant>,
    }
}

json_record! {
    struct Variant {
        value: String,
        label: String,
        #[serde(default)]
        detail: String,
    }
}

json_record! {
    struct Contribution {
        selections: Vec<Selection>,
        #[serde(default)]
        inactive: bool,
        #[serde(default)]
        notes: Vec<String>,
        #[serde(default)]
        blocked: Vec<String>,
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ProfileOption {
    pub field: Field,
    pub captured: String,
    pub help: String,
    pub details: BTreeMap<String, String>,
}

impl ProfileOption {
    /// Machine and recipe IDs often only occur inside the effects of a
    /// choice. Native hosts can cache this index for the life of a preview.
    pub fn search_text(&self) -> String {
        let mut text = format!("{}\n{}\n{}", self.field.label, self.field.id, self.help);
        if let FieldKind::Choice { options } = &self.field.kind {
            for option in options {
                text.push('\n');
                text.push_str(&option.label);
                text.push('\n');
                text.push_str(&option.value);
            }
        }
        for detail in self.details.values() {
            text.push('\n');
            text.push_str(detail);
        }
        text.to_lowercase()
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct ProfilePreview {
    pub base_context: String,
    pub save: String,
    pub force: String,
    pub revision: String,
    pub providers: BTreeMap<String, String>,
    pub fields: Vec<ProfileOption>,
    pub notes: Vec<String>,
    pub blocked: Vec<String>,
    /// Only a fully composed, structurally checked snapshot can be installed.
    /// Installing also checks it against the complete base prototypes.
    pub rules: Option<String>,
}

impl ProfilePreview {
    pub fn into_rules(self) -> Result<String, String> {
        self.rules.ok_or_else(|| self.blocked.join("\n"))
    }
}

struct Compiler {
    revision: String,
    program: Program,
}

#[derive(Clone, Default)]
pub struct Compilers(Arc<BTreeMap<String, Compiler>>);

struct Installed;
impl Slot for Installed {
    type Item = Compiler;
}

fn parse(text: &str) -> Result<Value, String> {
    if text.len() > 16 << 20 {
        return Err("采集数据超过 16 MiB".into());
    }
    metatorio_json::parse(text.strip_prefix('\u{feff}').unwrap_or(text)).map_err(|e| e.to_string())
}

impl Compilers {
    /// Public identities for capture commands and remote discovery. Never
    /// return an installation path, executable source or loader diagnostics.
    pub(crate) fn catalog(&self) -> Vec<(String, String)> {
        self.0
            .iter()
            .map(|(id, compiler)| (id.clone(), compiler.program.title.clone()))
            .collect()
    }

    pub fn install(app: &mut App, path: &Path) -> Result<(), String> {
        let program = Program::load(path, "factorio-profile")?;
        let bytes = serde_json::to_vec(&program.revision_inputs()).map_err(|e| e.to_string())?;
        let revision = format!("{:032x}", xxhash_rust::xxh3::xxh3_128(&bytes));
        app.provide::<Installed>(Compiler { revision, program });
        Ok(())
    }

    pub(crate) fn assemble(slots: &mut Slots<'_>) -> Result<Self, String> {
        let mut installed = BTreeMap::new();
        for compiler in slots.take::<Installed>() {
            let id = compiler.program.id.clone();
            if installed.insert(id.clone(), compiler).is_some() {
                return Err(format!("规则扩展 {id} 重复注册"));
            }
        }
        Ok(Self(Arc::new(installed)))
    }

    /// Accept either a fresh game capture or the resolved rules of an earlier
    /// edit. Replaying requires the original compiler bytes, solving does not.
    pub fn preview(
        &self,
        base: &str,
        input: &str,
        changes: Vec<Change>,
    ) -> Result<ProfilePreview, String> {
        let json = parse(input)?;
        let prior = if json.get("authoring").is_some() {
            let mut old: Profile = serde_json::from_value(json).map_err(|e| e.to_string())?;
            old.normalize()?;
            let recipe = old.authoring.as_ref().ok_or("没有可重放的原始记录")?;
            let data = parse(&recipe.capture)?;
            (data, Some(old))
        } else {
            (json, None)
        };
        let (json, old) = prior;
        let mut data: Capture =
            serde_json::from_value(json).map_err(|e| format!("需要游戏采集记录，{e}"))?;
        if data.version != 1 || data.providers.is_empty() {
            return Err("需要非空的版本 1 采集记录".into());
        }
        if base != data.base_context
            || base.len() != 16
            || !base.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(format!(
                "采集记录需要原始上下文 {}，收到 {base}",
                data.base_context
            ));
        }
        if let Some(p) = &old
            && (p.base_context != data.base_context
                || p.save != data.save
                || p.force != data.force
                || p.revision != data.revision)
        {
            return Err("原始采集记录与规则档的存档、势力或修订不一致".into());
        }
        let replay = old.as_ref().and_then(|p| p.authoring.as_ref());
        data.providers.sort_by(|a, b| a.id.cmp(&b.id));
        let mut compilers = BTreeMap::new();
        let mut providers = BTreeMap::new();
        for entry in &mut data.providers {
            let id = &entry.id;
            let installed = self.0.get(id).ok_or_else(|| {
                format!(
                    "未安装 {id} 的规则扩展，请配置 {} 并重启",
                    crate::extensions::LUA_PROFILES
                )
            })?;
            if entry.version.trim().is_empty()
                || !entry.payload.is_object()
                || compilers
                    .insert(id.clone(), installed.revision.clone())
                    .is_some()
            {
                return Err(format!("重复或无效的采集来源 {id}"));
            }
            providers.insert(id.clone(), installed.program.title.clone());
            entry.payload.sort_all_objects();
        }
        if replay.is_some_and(|r| r.compilers != compilers) {
            return Err("规则扩展版本已改变。原副本仍可计算，需要用原采集文件新建方案".into());
        }
        if let Some(previous) = old.as_ref() {
            // Validate the entire saved projection even for an edit. Otherwise
            // an override (including a no-op) could silently drop a manual rule.
            let checked = self.compile(&data, &providers, &compilers, replay, Vec::new())?;
            let saved = serde_json::to_string(previous).map_err(|e| e.to_string())?;
            if checked.rules.as_deref() != Some(saved.as_str()) {
                return Err("重新编译与已保存的规则不同，请用原采集文件新建方案".into());
            }
            if changes.is_empty() {
                return Ok(checked);
            }
        }
        self.compile(&data, &providers, &compilers, replay, changes)
    }

    fn compile(
        &self,
        data: &Capture,
        providers: &BTreeMap<String, String>,
        compilers: &BTreeMap<String, String>,
        replay: Option<&Authoring>,
        changes: Vec<Change>,
    ) -> Result<ProfilePreview, String> {
        let base = data.base_context.as_str();
        let capture = serde_json::to_string(&data).map_err(|e| e.to_string())?;
        let mut result = Assembly::default();
        let (fields, ()) = Fields::resolve(changes, |fields| {
            for provider in &data.providers {
                let id = &provider.id;
                let program = &self.0[id].program;
                let source = json!({
                    "version": provider.version,
                    "payload": provider.payload,
                    "labels": provider.labels,
                    "force": data.force,
                    "save": data.save,
                    "revision": data.revision,
                    "base_context": base
                });
                program
                    .evaluate(source, |form| result.resolve(fields, id, form, replay))
                    .and_then(|v| result.append(id, v))
                    .map_err(|message| crate::activities::Failure::new("profile-error", message))?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        let values: BTreeMap<_, _> = fields
            .iter()
            .map(|f| (f.id.clone(), f.value.clone()))
            .collect();
        if replay.is_some_and(|r| !r.values.keys().eq(values.keys())) {
            return Err("重放时字段集合发生变化".into());
        }
        let fields = fields
            .into_iter()
            .zip(result.descriptions)
            .map(|(field, (captured, help, details))| ProfileOption {
                field,
                captured,
                help,
                details,
            })
            .collect();
        if result.selections.is_empty() && result.blocked.is_empty() {
            // Keep the form editable. Never publish an empty profile.
            result
                .blocked
                .push("当前所有扩展均未启用规则。请至少启用一项再生成副本。".into());
        }
        let rules = if result.blocked.is_empty() {
            let mut rules = Profile {
                version: 2,
                base_context: base.into(),
                save: data.save.clone(),
                force: data.force.clone(),
                revision: data.revision.clone(),
                selections: result.selections,
                authoring: None,
            };
            rules.record_authoring(capture, compilers.clone(), values, result.notes.clone())?;
            let text = serde_json::to_string(&rules).map_err(|e| e.to_string())?;
            if text.len() > 16 << 20 {
                return Err("重放规则超过 16 MiB".into());
            }
            Some(text)
        } else {
            None
        };
        Ok(ProfilePreview {
            base_context: base.into(),
            save: data.save.clone(),
            force: data.force.clone(),
            revision: data.revision.clone(),
            providers: providers.clone(),
            fields,
            notes: result.notes,
            blocked: result.blocked,
            rules,
        })
    }
}

#[derive(Default)]
struct Assembly {
    descriptions: Vec<(String, String, BTreeMap<String, String>)>,
    selections: Vec<Selection>,
    notes: Vec<String>,
    blocked: Vec<String>,
}

impl Assembly {
    fn resolve(
        &mut self,
        fields: &mut Fields,
        id: &str,
        form: Value,
        replay: Option<&Authoring>,
    ) -> Result<Value, String> {
        let specs: Vec<FieldSpec> =
            serde_json::from_value(form).map_err(|e| format!("表单无效，{e}"))?;
        let mut values = serde_json::Map::new();
        for f in specs {
            let key = format!("{id}/{}", f.id);
            let mut value = replay
                .and_then(|r| r.values.get(&key))
                .cloned()
                .unwrap_or_else(|| f.value.clone());
            let mut details = BTreeMap::new();
            let options: Vec<_> = f
                .options
                .into_iter()
                .map(|o| {
                    if !o.detail.is_empty() {
                        details.insert(o.value.clone(), o.detail);
                    }
                    Choice {
                        label: o.label,
                        value: o.value,
                    }
                })
                .collect();
            if f.id.trim() != f.id
                || f.id.is_empty()
                || f.id.contains(char::is_control)
                || !options.iter().any(|o| o.value == f.value)
            {
                return Err(format!("无效的字段或采集值 {key}"));
            }
            fields
                .choice(key, f.label, options, &mut value)
                .map_err(|e| e.to_string())?;
            self.descriptions.push((f.value, f.help, details));
            values.insert(f.id, value.into());
        }
        Ok(Value::Object(values))
    }

    fn append(&mut self, id: &str, output: Value) -> Result<(), String> {
        let c: Contribution =
            serde_json::from_value(output).map_err(|e| format!("{id} 返回无效规则，{e}"))?;
        if c.blocked
            .iter()
            .chain(&c.notes)
            .any(|s| s.trim().is_empty())
            || (!c.inactive && c.blocked.is_empty() && c.selections.is_empty())
        {
            return Err(format!("{id} 没有规则或缺少原因"));
        }
        if c.inactive {
            if !c.selections.is_empty() || !c.blocked.is_empty() {
                return Err(format!("{id} 声明 inactive 时不能同时提交规则或阻止原因"));
            }
            // Only physical rules are absent. The provider still participates
            // in authoring, version checks and replay of the combined form.
            self.notes.push(format!("{id} · 本方案未启用此扩展的规则"));
        }
        self.notes
            .extend(c.notes.into_iter().map(|s| format!("{id} · {s}")));
        self.blocked
            .extend(c.blocked.into_iter().map(|s| format!("{id} · {s}")));
        for mut entry in c.selections {
            if entry.source.trim().is_empty() {
                return Err(format!("{id} 缺少规则来源"));
            }
            entry.source = format!("{id}/{}", entry.source);
            self.selections.push(entry);
        }
        Ok(())
    }
}
