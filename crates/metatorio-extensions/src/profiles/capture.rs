//! A provider describes the fields in its own save fragment. The host owns
//! the force, base, source identity and editor. Saved values are inert data.
//! A recompiled projection is always derived from the original dump.
use ecs_app::{App, Slot, Slots};
use metatorio_data::profile::{Authoring, Profile, Selection};
use metatorio_forms::Change;
use metatorio_json::json_record;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[cfg(all(test, feature = "lua"))]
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

use metatorio_forms::linked::{Compiler, Compilers as Linked};
pub use metatorio_forms::linked::{Lookup, ProfileOption, Resolve};

#[derive(Clone, Default)]
pub struct Compilers(Linked);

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
    pub fn catalog(&self) -> Vec<(String, String)> {
        self.0.catalog()
    }

    /// Attach a trusted native rule compiler. The input and result use the
    /// same capture, form and contribution schema as the external interface.
    /// Change version whenever code, preset data or semantics change. The
    /// host also records the declared reads in the replay identity.
    pub fn register(
        app: &mut App,
        id: &str,
        title: &str,
        version: &str,
        reads: Vec<String>,
        evaluate: impl Fn(Value, &Lookup<'_>, Resolve<'_>) -> Result<Value, String>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), String> {
        app.provide::<Installed>(Compiler::native(id, title, version, reads, evaluate)?);
        Ok(())
    }

    #[cfg(feature = "lua")]
    pub fn install(app: &mut App, path: &std::path::Path) -> Result<(), String> {
        app.provide::<Installed>(metatorio_lua::form::Program::linked(
            path,
            "factorio-profile",
        )?);
        Ok(())
    }

    pub(crate) fn assemble(slots: &mut Slots<'_>) -> Result<Self, String> {
        Linked::new(slots.take::<Installed>()).map(Self)
    }

    /// Accept either a fresh game capture or the resolved rules of an earlier
    /// edit. Replaying requires the original compiler bytes, solving does not.
    pub fn preview(
        &self,
        source: &super::ProfileSource,
        input: &str,
        changes: Vec<Change>,
    ) -> Result<ProfilePreview, String> {
        self.preview_with(source.id(), input, changes, || source.store())
    }

    pub fn preview_with(
        &self,
        base: &str,
        input: &str,
        changes: Vec<Change>,
        open: impl FnOnce() -> Result<metatorio_data::store::PrototypeStore, String>,
    ) -> Result<ProfilePreview, String> {
        let catalog = std::cell::LazyCell::new(open);
        // All providers, including verification before an edit, see one
        // pinned source. Providers that need no lookups pay no load cost.
        let lookup = |table: &str, key: &str| {
            super::source::lookup(catalog.as_ref().map_err(Clone::clone)?, table, key)
        };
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
                    "未安装 {id} 的规则扩展，请注册对应编译器或检查 {}",
                    crate::LUA_PROFILES
                )
            })?;
            if entry.version.trim().is_empty()
                || !entry.payload.is_object()
                || compilers
                    .insert(id.clone(), installed.revision().to_owned())
                    .is_some()
            {
                return Err(format!("重复或无效的采集来源 {id}"));
            }
            providers.insert(id.clone(), installed.title().to_owned());
            entry.payload.sort_all_objects();
        }
        if replay.is_some_and(|r| r.compilers != compilers) {
            return Err("规则扩展版本已改变。原副本仍可计算，需要用原采集文件新建方案".into());
        }
        if let Some(previous) = old.as_ref() {
            // Validate the entire saved projection even for an edit. Otherwise
            // an override (including a no-op) could silently drop a manual rule.
            let checked =
                self.compile(&data, &providers, &compilers, &lookup, replay, Vec::new())?;
            let saved = serde_json::to_string(previous).map_err(|e| e.to_string())?;
            if checked.rules.as_deref() != Some(saved.as_str()) {
                return Err("重新编译与已保存的规则不同，请用原采集文件新建方案".into());
            }
            if changes.is_empty() {
                return Ok(checked);
            }
        }
        self.compile(&data, &providers, &compilers, &lookup, replay, changes)
    }

    fn compile(
        &self,
        data: &Capture,
        providers: &BTreeMap<String, String>,
        compilers: &BTreeMap<String, String>,
        lookup: &Lookup<'_>,
        replay: Option<&Authoring>,
        changes: Vec<Change>,
    ) -> Result<ProfilePreview, String> {
        let base = data.base_context.as_str();
        let capture = serde_json::to_string(&data).map_err(|e| e.to_string())?;
        let mut result = Assembly::default();
        // Replay through the same typed input validation as a fresh edit.
        // Keep duplicate edits for Fields::resolve to reject.
        let mut changes = changes;
        if let Some(prior) = replay {
            let mut saved = prior.values.clone();
            for edit in &changes {
                saved.remove(&edit.id);
            }
            changes.extend(saved.into_iter().map(|(id, value)| Change { id, value }));
        }
        // Keep capture bytes canonical. Execution alone follows field
        // dependencies and cannot see values from the previous replay.
        let sources = data.providers.iter().map(|p| (p.id.clone(), p)).collect();
        let fields = self.0.compile(
            sources,
            |provider| {
                json!({
                    "version": provider.version,
                    "payload": provider.payload,
                    "labels": provider.labels,
                    "force": data.force,
                    "save": data.save,
                    "revision": data.revision,
                    "base_context": base
                })
            },
            lookup,
            changes,
            |id, output| result.append(id, output),
        )?;
        let values: BTreeMap<_, _> = fields
            .iter()
            .map(|f| (f.field.id.clone(), f.field.value.clone()))
            .collect();
        if replay.is_some_and(|r| !r.values.keys().eq(values.keys())) {
            return Err("重放时字段集合发生变化".into());
        }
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
    selections: Vec<Selection>,
    notes: Vec<String>,
    blocked: Vec<String>,
}

impl Assembly {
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
