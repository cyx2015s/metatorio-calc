//! A provider describes the fields in its own save fragment. The host owns
//! the force, base, source identity and editor. Saved values are inert data.
//! A recompiled projection is always derived from the original dump.
use ecs_app::{App, Slot, Slots};
use metatorio_activity_io::editor::Number;
use metatorio_activity_io::editor::{Change, Choice, Field, FieldKind, Fields};
use metatorio_data::profile::{Authoring, Profile, Selection};
use metatorio_json::json_record;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod links;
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

// Keep the original choice contract. Numeric fields require a numeric
// capture and a unit. Each variant rejects the other variant's keys.
enum FieldSpec {
    Choice(ChoiceSpec),
    Number(NumberSpec),
}

json_record! {
    struct NumberSpec {
        id: String,
        label: String,
        value: serde_json::Number,
        unit: String,
        #[serde(default)]
        help: String,
        #[serde(default,deserialize_with="bound")]
        min: Option<serde_json::Number>,
        #[serde(default,deserialize_with="bound")]
        max: Option<serde_json::Number>,
    }
}

fn bound<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<serde_json::Number>, D::Error> {
    serde::Deserialize::deserialize(d).map(Some)
}

json_record! {
    struct ChoiceSpec {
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
        match &self.field.kind {
            FieldKind::Number { unit } => {
                text.push('\n');
                text.push_str(unit);
            }
            FieldKind::Choice { options } => {
                for option in options {
                    text.push('\n');
                    text.push_str(&option.label);
                    text.push('\n');
                    text.push_str(&option.value);
                }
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

/// Detached facts from the original catalog, or a declared upstream choice.
pub type Lookup<'a> = dyn Fn(&str, &str) -> Result<Value, String> + 'a;

/// Give the host a field array and receive checked values. A transform must
/// call this exactly once, even for an empty form. The callback cannot escape.
pub type Resolve<'a> = Box<dyn FnOnce(Value) -> Result<Value, String> + 'a>;
type Transform = dyn Fn(Value, &Lookup<'_>, Resolve<'_>) -> Result<Value, String> + Send + Sync;

struct Compiler {
    id: String,
    title: String,
    revision: String,
    evaluate: Box<Transform>,
    reads: BTreeSet<String>,
    exports: BTreeSet<String>,
    rank: usize,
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
    pub fn catalog(&self) -> Vec<(String, String)> {
        self.0
            .iter()
            .map(|(id, compiler)| (id.clone(), compiler.title.clone()))
            .collect()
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
        if version.trim().is_empty() {
            return Err(format!("{id} 需要声明规则编译器的版本"));
        }
        let bytes = serde_json::to_vec(&("native-v1", id, title, version, &reads))
            .map_err(|e| e.to_string())?;
        Self::attach(
            app,
            id.into(),
            title.into(),
            &bytes,
            reads,
            Box::new(evaluate),
        )
    }

    fn attach(
        app: &mut App,
        id: String,
        title: String,
        revision_inputs: &[u8],
        declared: Vec<String>,
        evaluate: Box<Transform>,
    ) -> Result<(), String> {
        if id.is_empty()
            || id.len() > 128
            || id.contains(['/', '=', '\\'])
            || id.contains(|ch: char| ch.is_control() || ch.is_whitespace())
            || title.trim().is_empty()
            || title.len() > 256
            || title.contains(char::is_control)
        {
            return Err("需要有效的扩展 ID 和标题".into());
        }
        let mut reads = BTreeSet::new();
        for key in declared {
            if !reads.insert(key) {
                return Err(format!("{id} 的 reads 重复声明字段"));
            }
        }
        let revision = format!("{:032x}", xxhash_rust::xxh3::xxh3_128(revision_inputs));
        app.provide::<Installed>(Compiler {
            revision,
            id,
            title,
            evaluate,
            reads,
            exports: BTreeSet::new(),
            rank: 0,
        });
        Ok(())
    }

    #[cfg(feature = "lua")]
    pub fn install(app: &mut App, path: &std::path::Path) -> Result<(), String> {
        let (program, declared) =
            metatorio_lua::form::Program::load_with_reads(path, "factorio-profile")?;
        // Keep the manifest and source byte identity of existing profiles.
        let bytes = serde_json::to_vec(&program.revision_inputs()).map_err(|e| e.to_string())?;
        Self::attach(
            app,
            program.id.clone(),
            program.title.clone(),
            &bytes,
            declared,
            Box::new(move |input, lookup, resolve| program.evaluate(input, lookup, resolve)),
        )
    }

    pub(crate) fn assemble(slots: &mut Slots<'_>) -> Result<Self, String> {
        let mut installed = BTreeMap::new();
        for compiler in slots.take::<Installed>() {
            let id = compiler.id.clone();
            if installed.insert(id.clone(), compiler).is_some() {
                return Err(format!("规则扩展 {id} 重复注册"));
            }
        }
        links::order(&mut installed)?;
        Ok(Self(Arc::new(installed)))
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
                    .insert(id.clone(), installed.revision.clone())
                    .is_some()
            {
                return Err(format!("重复或无效的采集来源 {id}"));
            }
            providers.insert(id.clone(), installed.title.clone());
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
        let (fields, ()) = Fields::resolve(changes, |fields| {
            // Keep capture bytes canonical. Execution alone follows field
            // dependencies and cannot see values from the previous replay.
            let mut order: Vec<_> = data.providers.iter().collect();
            order.sort_unstable_by_key(|p| self.0[&p.id].rank);
            let mut shared = BTreeMap::new();
            for provider in order {
                let id = &provider.id;
                let source = json!({
                    "version": provider.version,
                    "payload": provider.payload,
                    "labels": provider.labels,
                    "force": data.force,
                    "save": data.save,
                    "revision": data.revision,
                    "base_context": base
                });
                self.0[id]
                    .evaluate(source, lookup, &mut shared, |form| {
                        result.resolve(fields, id, form)
                    })
                    .and_then(|v| result.append(id, v))
                    .map_err(|message| {
                        metatorio_activity_io::Failure::new("profile-error", message)
                    })?;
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

impl NumberSpec {
    fn resolve(&self, fields: &mut Fields, key: &str) -> Result<(String, Value), String> {
        if self.unit.trim().is_empty() || self.unit.contains(char::is_control) {
            return Err(format!("数字字段 {key} 缺少有效单位"));
        }
        let read = |n| Number::read(key, n).map_err(|e| e.to_string());
        let lo = self.min.as_ref().map(read).transpose()?.map(Number::value);
        let hi = self.max.as_ref().map(read).transpose()?.map(Number::value);
        if lo.zip(hi).is_some_and(|(a, b)| a > b) {
            return Err(format!("数字字段 {key} 下限高于上限"));
        }
        let check = |v: f64| {
            if let Some(min) = lo
                && v < min
            {
                return Err(format!("数字字段 {key} 不能低于 {min} {}", self.unit));
            }
            if let Some(max) = hi
                && v > max
            {
                return Err(format!("数字字段 {key} 不能高于 {max} {}", self.unit));
            }
            Ok(())
        };
        let mut value = read(&self.value)?;
        check(value.value())?;
        let captured = metatorio_activity_io::editor::number_text(value.value());
        value
            .edit(fields, key, &self.label, &self.unit)
            .map_err(|e| e.to_string())?;
        check(value.value())?;
        Ok((captured, value.into_json()))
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
        provider: &str,
        form: Value,
    ) -> Result<Value, String> {
        let Value::Array(specs) = form else {
            return Err(format!("扩展 {provider} 的表单需要字段数组"));
        };
        let mut values = serde_json::Map::new();
        for (index, raw) in specs.into_iter().enumerate() {
            let key = match raw.get("id").and_then(Value::as_str) {
                Some(id) if id.trim() != id || id.is_empty() || id.contains(char::is_control) => {
                    return Err(format!("扩展 {provider} 第 {} 个字段 id 无效", index + 1));
                }
                Some(id) => format!("{provider}/{id}"),
                None => {
                    return Err(format!(
                        "扩展 {provider} 第 {} 个字段缺少字符串 id",
                        index + 1
                    ));
                }
            };
            // The type of the captured value is the discriminant. Decode
            // only that variant so authors see the actual misspelled key.
            let field = match raw.get("value") {
                Some(Value::Number(_)) => serde_json::from_value(raw).map(FieldSpec::Number),
                Some(Value::String(_)) => serde_json::from_value(raw).map(FieldSpec::Choice),
                _ => return Err(format!("字段 {key} 需要数字或字符串 value")),
            }
            .map_err(|e| format!("字段 {key} 无效，{e}"))?;
            let mut details = BTreeMap::new();
            let (id, captured, help, value) = match field {
                FieldSpec::Choice(f) => {
                    if !f.options.iter().any(|o| o.value == f.value) {
                        return Err(format!("无效的字段或采集值 {key}"));
                    }
                    let mut value = f.value.clone();
                    let options = f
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
                    fields
                        .choice(key, f.label, options, &mut value)
                        .map_err(|e| e.to_string())?;
                    (f.id, f.value, f.help, Value::String(value))
                }
                FieldSpec::Number(f) => {
                    let (captured, value) = f.resolve(fields, &key)?;
                    (f.id, captured, f.help, value)
                }
            };
            self.descriptions.push((captured, help, details));
            values.insert(id, value);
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
