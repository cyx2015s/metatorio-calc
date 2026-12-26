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
    profile: Option<ProfileSummary>,
}

impl Loaded {
    pub fn read(path: &Path, expected: Option<&str>) -> Result<Self, String> {
        let raw = fs::read(path).map_err(|e| e.to_string())?;
        Self::parse(&raw, expected)
    }

    fn parse(raw: &[u8], expected: Option<&str>) -> Result<Self, String> {
        let id = if let Some(id) = expected {
            profile::check_binding(id, raw)?;
            id.to_owned()
        } else {
            context_id_of(raw)
        };
        let crate::profiles::Parsed { store, profile, .. } = crate::profiles::parse(raw)?;
        let profile = profile.map(ProfileSummary::from);
        Ok(Self { id, store, profile })
    }

    pub fn install(self, state: &AppState, runtime: &mut Runtime) -> Result<(), String> {
        let registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
        let meta = registry
            .meta
            .get(&self.id)
            .ok_or("上下文在载入期间被移除")?;
        if meta.profile != self.profile {
            return Err(format!("上下文 {} 的规则与清单不匹配", self.id));
        }
        if runtime.context_store_by_id(&self.id).is_none() {
            runtime.install_context(self.id, self.store);
        }
        Ok(())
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
}

impl From<profile::Profile> for ProfileSummary {
    fn from(data: profile::Profile) -> Self {
        let mut choices = Vec::new();
        let mut replacements = 0;
        let mut machine_effects = 0;
        for entry in data.selections {
            choices.push((entry.source, entry.choice));
            replacements += entry.recipe_replacements.len();
            machine_effects += entry.machine_base_effects.len();
        }
        Self {
            base_context: data.base_context,
            save: data.save,
            force: data.force,
            revision: data.revision,
            choices,
            replacements,
            machine_effects,
        }
    }
}

pub(super) fn import(
    state: &AppState,
    name: String,
    raw: &[u8],
    locale: Option<&[u8]>,
    icons: &IconSource,
) -> Result<ContextInfo, String> {
    register_context_files(state, name, None, Vec::new(), raw, locale, icons).map(|(info, _)| info)
}

fn derive(state: &AppState, base: &str, rules: &str) -> Result<ContextInfo, String> {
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
    let prepared = profile::prepare(&raw, rules)?;
    drop(raw);
    let header = ProfileSummary::from(prepared.profile);
    let meta = ContextMeta {
        id: context_id_of(&prepared.raw),
        name: format!("{} · {} ({})", source.name, header.force, header.revision),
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
    host: &Arc<dyn Host>,
    base: String,
    rules: String,
) -> Result<ContextInfo, String> {
    let worker = host.clone();
    let info = tokio::task::spawn_blocking(move || derive(worker.state(), &base, &rules))
        .await
        .map_err(|e| format!("规则处理失败，{e}"))??;
    emit_contexts_changed(host, host.state(), None);
    Ok(info)
}
