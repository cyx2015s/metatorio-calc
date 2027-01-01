//! Publishing a derived context is independent of activating it. Only a
//! subsequent user command binds the project, with normal undo and invalidation.
use super::*;
use metatorio_data::profile;
use std::fs;

#[cfg(test)]
mod tests;

/// Re-check the manifest against the projection in the dump at installation.
/// The manifest alone is only a cheap index for the data picker.
pub(super) struct Loaded {
    pub id: String,
    pub store: PrototypeStore,
    content: String,
    profile: Option<ProfileSummary>,
}

impl Loaded {
    pub fn read(
        path: &Path,
        expected: Option<&str>,
        passes: &metatorio_factorio_catalog::CatalogPasses,
    ) -> Result<Self, String> {
        let raw = fs::read(path).map_err(|e| e.to_string())?;
        let raw = raw.as_slice();
        let source = metatorio_data::dump::Source::new(raw);
        let content = source.id().to_owned();
        let id = expected.unwrap_or(&content).to_owned();
        if id != content {
            profile::check_binding(&id, raw)?;
        }
        let metatorio_extensions::profiles::Parsed { store, profile, .. } =
            source.parse_with(|b| passes.attach(b))?;
        let profile = profile.map(ProfileSummary::from);
        Ok(Self {
            id,
            store,
            content,
            profile,
        })
    }

    pub fn install(self, state: &FactorioEditor, runtime: &mut Runtime) -> Result<(), String> {
        let mut registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
        let meta = registry
            .meta
            .get(&self.id)
            .ok_or("上下文在载入期间被移除")?;
        if meta.profile != self.profile {
            return Err(format!("上下文 {} 的规则与清单不匹配", self.id));
        }
        registry.install_store(runtime, &self.id, self.store, self.content)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileSummary {
    pub base_context: String,
    pub save: String,
    pub force: String,
    pub revision: String,
    pub choices: Vec<(String, String)>,
    pub replacements: usize,
    pub machine_effects: usize,
    #[serde(default)]
    pub machine_replacements: usize,
    #[serde(default)]
    pub enabled_recipes: usize,
    #[serde(default)]
    pub disabled_recipes: usize,
    #[serde(default)]
    pub replayable: bool,
    #[serde(default)]
    pub notes: Vec<String>,
}

impl From<profile::Profile> for ProfileSummary {
    fn from(data: profile::Profile) -> Self {
        let mut choices = Vec::new();
        let mut replacements = 0;
        let mut machine_effects = 0;
        let mut machine_replacements = 0;
        let mut enabled_recipes = 0;
        let mut disabled_recipes = 0;
        for entry in data.selections {
            choices.push((entry.source, entry.choice));
            replacements += entry.recipe_replacements.len() + entry.recipe_substitutions.len();
            machine_effects += entry.machine_base_effects.len() + entry.scripted_beacons.len();
            machine_replacements += entry.machine_replacements.len();
            enabled_recipes += entry.enabled_recipes.len();
            disabled_recipes += entry.disabled_recipes.len();
        }
        // A single selection may materialize a full set of independent
        // choices. Keep those inspectable without starting a Lua VM.
        if let Some(authoring) = &data.authoring
            && !authoring.values.is_empty()
        {
            choices = authoring
                .values
                .iter()
                .map(|(id, value)| (id.clone(), value.clone()))
                .collect();
        }
        Self {
            base_context: data.base_context,
            save: data.save,
            force: data.force,
            revision: data.revision,
            choices,
            replacements,
            machine_effects,
            machine_replacements,
            enabled_recipes,
            disabled_recipes,
            replayable: data.authoring.is_some(),
            notes: data.authoring.map(|a| a.notes).unwrap_or_default(),
        }
    }
}

/// Shared by the desktop and MCP. The compiler can read facts only from
/// the catalog installed from the exact input bytes named in the capture.
pub fn preview_profile(
    state: &FactorioEditor,
    base: &str,
    input: &str,
    changes: Vec<metatorio_activity_io::editor::Change>,
) -> Result<metatorio_extensions::profiles::ProfilePreview, String> {
    state
        .profile_compilers()?
        .preview_with(base, input, changes, || {
            with_loaded_context(state, base, |runtime| {
                let store = runtime.context_arc_by_id(base).ok_or("找不到原始上下文")?;
                let registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
                if registry.store_content(base, &store) != Some(base) {
                    return Err("无法核对采集记录与已载入原型的来源".into());
                }
                Ok((*store).clone())
            })
        })
}

/// Only data from a content-addressed, registered context may be read back.
/// No compiler is needed for this read or for loading an existing project.
pub fn profile_rules(state: &FactorioEditor, context: &str) -> Result<String, String> {
    let path = {
        let registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
        let profile = registry
            .meta
            .get(context)
            .and_then(|m| m.profile.as_ref())
            .ok_or("找不到规则副本")?;
        if !profile.replayable {
            return Err("该副本没有可重放的采集数据".into());
        }
        registry.dump_path(context)
    };
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    if context != profile::context_id(&raw) {
        return Err("规则副本内容与登记的上下文不匹配".into());
    }
    // Skip the large prototype tables; the immutable file was checked when
    // it was added to the cache. Only the authoring data crosses the IPC.
    serde_json::to_string(&metatorio_extensions::profiles::read_rules(&raw)?)
        .map_err(|e| e.to_string())
}

pub(super) fn import(
    state: &FactorioEditor,
    name: String,
    raw: &[u8],
    locale: Option<&[u8]>,
    icons: &IconSource,
) -> Result<ContextInfo, String> {
    register_context_files(state, name, None, Vec::new(), raw, locale, icons).map(|(info, _)| info)
}

fn derive(state: &FactorioEditor, base: &str, rules: &str) -> Result<ContextInfo, String> {
    let (source, dump, locale, icons) = {
        let registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
        let source = registry.meta.get(base).ok_or("找不到原始上下文")?;
        if source.profile.is_some() {
            return Err("请选择原始上下文，不能在已有规则上叠加".into());
        }
        (
            source.clone(),
            registry.dump_path(base),
            registry.locale_path(base),
            registry.icon_root(base),
        )
    };
    let raw = fs::read(dump).map_err(|e| e.to_string())?;
    profile::check_binding(base, &raw)?;
    let passes = state.catalog_passes();
    let prepared = profile::prepare_with(&raw, rules, |b| passes.attach(b))?;
    drop(raw);
    let header = ProfileSummary::from(prepared.profile);
    let id = context_id_of(&prepared.raw);
    let name = if header.replayable {
        // Several what-if scenarios share the same save, force and tick.
        format!(
            "{} · {} / {} · {}",
            source.name,
            header.save,
            header.force,
            &id[..8]
        )
    } else {
        format!("{} · {} ({})", source.name, header.force, header.revision)
    };
    let meta = ContextMeta {
        id,
        name,
        game_version: source.game_version,
        mods: source.mods,
        created_at: now_secs(),
        profile: Some(header),
    };
    let icons = if icons.is_dir() {
        IconSource::Copy(icons)
    } else {
        IconSource::None
    };
    let locale = fs::read(locale).ok();
    let job = cache::Registration::begin(state, meta.id.clone())?;
    let stage = job.prepare(&meta, &prepared.raw, locale.as_deref(), &icons, |_| {
        Ok(false)
    })?;
    job.publish(state, &meta, &prepared.raw, &icons, stage)?;
    // A force-specific projection must never auto-rebind other projects.
    job.install(state, prepared.store, false)
}

pub async fn install_profile(
    host: &Arc<FactorioEditor>,
    base: String,
    rules: String,
) -> Result<ContextInfo, String> {
    let worker = host.clone();
    let info = tokio::task::spawn_blocking(move || derive(&worker, &base, &rules))
        .await
        .map_err(|e| format!("规则处理失败，{e}"))??;
    publish_contexts(host);
    Ok(info)
}
