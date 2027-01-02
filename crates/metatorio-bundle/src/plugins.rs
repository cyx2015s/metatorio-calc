//! Desktop and non-interactive programs assemble the same installation.
//! Editing preferences never mutates a running document's provider graph.
use super::{BUNDLED, NATIVE, factorio};
use ecs_app::App;
use metatorio_extensions::selection::{Header, Kind, Script, Selection};
use metatorio_games::Games;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub(super) fn games(selected: &Selection) -> Result<Games, String> {
    let mut app = App::new();
    factorio::install(&mut app, |id| !selected.disabled.contains(id));
    let mut games = metatorio_games::finish(app, Games::assemble)?;
    let mut paths = selected.paths(Kind::Processes).peekable();
    if paths.peek().is_some() {
        games = factorio::with_processes(games, paths)?;
    }
    games.with_provider_env()
}

/// Validate in isolation before changing the saved choice. The real game
/// validates generated modes afterwards, when a dump is available.
fn validate(selected: &Selection) -> Result<(), String> {
    let installed = games(selected)?;
    if let Some(reason) = installed
        .descriptors()
        .into_iter()
        .find(|g| g.id == "factorio")
        .and_then(|g| g.capabilities.into_iter().find(|c| c.id == "processes"))
        .and_then(|service| service.unavailable)
    {
        return Err(reason);
    }
    BUNDLED.scripts.profiles(selected.paths(Kind::Profile))?;
    BUNDLED.inspectors_for(&installed, selected.paths(Kind::Inspector))?;
    Ok(())
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Inventory {
    pub file: String,
    pub read_error: Option<String>,
    pub entries: Vec<Entry>,
    pub restart: bool,
    pub error: Option<String>,
    pub supports_lua: bool,
    pub provider_selection: Option<String>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub revision: Option<u32>,
    pub origin: Origin,
    pub active: bool,
    pub enabled: bool,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Origin {
    Builtin {
        companion: bool,
    },
    Local {
        index: u32,
        kind: Kind,
        path: String,
    },
    Environment {
        variable: String,
        kind: Kind,
        path: String,
    },
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Change {
    Builtin { id: String, enabled: bool },
    Local { index: u32, enabled: bool },
    Remove { index: u32 },
    Revert,
    BackUpAndReset,
}

pub struct Manager {
    file: PathBuf,
    read_error: Option<String>,
    initial: Selection,
    next: Selection,
}

impl Manager {
    pub fn open(dir: &Path) -> Self {
        let file = dir.join("plugins.json");
        let loaded = match file.try_exists() {
            Ok(false) => Ok(Selection::default()),
            Ok(true) => Selection::load(&file),
            Err(e) => Err(e.to_string()),
        };
        // A damaged preferences file must not strand users outside the UI
        // that can fix it, nor enable a plugin they may have disabled.
        let (initial, read_error) = match loaded {
            Ok(selection) => (selection, None),
            Err(reason) => (
                Selection {
                    disabled: NATIVE.iter().map(|p| p.id.to_owned()).collect(),
                    scripts: vec![],
                },
                Some(reason),
            ),
        };
        Self {
            file,
            read_error,
            next: initial.clone(),
            initial,
        }
    }

    pub fn selection(&self) -> Selection {
        self.initial.clone()
    }

    pub fn inventory(&self) -> Inventory {
        self.describe(validate(&self.next).err())
    }

    fn describe(&self, error: Option<String>) -> Inventory {
        let mut entries: Vec<_> = NATIVE
            .iter()
            .map(|p| Entry {
                id: p.id.into(),
                title: p.title.into(),
                description: Some(p.description.into()),
                revision: Some(p.revision),
                origin: Origin::Builtin {
                    companion: p.companion.is_some(),
                },
                active: !self.initial.disabled.contains(p.id),
                enabled: !self.next.disabled.contains(p.id),
                error: None,
            })
            .collect();
        for (i, s) in self.next.scripts.iter().enumerate() {
            let active = self.initial.paths(s.kind).any(|p| p == s.path);
            entries.push(script(
                &s.path,
                s.kind,
                Origin::Local {
                    index: i as u32,
                    kind: s.kind,
                    path: s.path.display().to_string(),
                },
                active,
                s.enabled,
            ));
        }
        for kind in [Kind::Processes, Kind::Profile, Kind::Inspector] {
            for path in kind.external() {
                entries.push(script(
                    &path,
                    kind,
                    Origin::Environment {
                        variable: kind.variable().into(),
                        kind,
                        path: path.display().to_string(),
                    },
                    true,
                    true,
                ));
            }
        }
        let restart = self.initial.disabled != self.next.disabled
            || !self.initial.scripts.iter().filter(|s| s.enabled).eq(self
                .next
                .scripts
                .iter()
                .filter(|s| s.enabled));
        Inventory {
            file: self.file.display().to_string(),
            entries,
            restart,
            read_error: self.read_error.clone(),
            error,
            supports_lua: cfg!(feature = "factorio-lua") || cfg!(feature = "lua"),
            provider_selection: std::env::var("METATORIO_PROVIDERS")
                .ok()
                .filter(|v| !v.trim().is_empty()),
        }
    }

    /// Only a native file picker supplies this path. Do not evaluate the
    /// script on selection. Enabling it is an explicit, separate action.
    pub fn add(&mut self, path: PathBuf) -> Result<Inventory, String> {
        if !path.is_absolute() || path.to_str().is_none() {
            return Err("清单需要有效的绝对路径".into());
        }
        let (kind, _) = Header::read(&path)?;
        if self.next.scripts.iter().any(|s| s.path == path) || kind.external().contains(&path) {
            return Err("该清单已在列表中".into());
        }
        let mut next = self.next.clone();
        next.scripts.push(Script {
            path,
            kind,
            enabled: false,
        });
        self.save(next, false)
    }

    pub fn change(&mut self, op: Change) -> Result<Inventory, String> {
        let mut next = self.next.clone();
        let require_valid = matches!(
            op,
            Change::Builtin { enabled: true, .. } | Change::Local { enabled: true, .. }
        );
        match op {
            Change::BackUpAndReset => {
                if self.read_error.is_none() {
                    return Err("当前无需修复插件设置".into());
                }
                Selection::backup_invalid(&self.file)?;
                next = Selection::default();
                next.save(&self.file)?;
                self.read_error = None;
                self.next = next;
                return Ok(self.inventory());
            }
            Change::Builtin { id, enabled } => {
                if !NATIVE.iter().any(|p| p.id == id) {
                    return Err("没有此内置插件".into());
                }
                if enabled {
                    next.disabled.remove(&id);
                } else {
                    next.disabled.insert(id);
                }
            }
            Change::Local { index, enabled } => {
                let s = next.scripts.get_mut(index as usize).ok_or("清单已移除")?;
                s.enabled = enabled;
                if enabled {
                    if Header::read(&s.path)?.0 != s.kind {
                        return Err("清单类型已改变，请移除并重新添加".into());
                    }
                }
            }
            Change::Remove { index } => {
                if index as usize >= next.scripts.len() {
                    return Err("清单已移除".into());
                }
                next.scripts.remove(index as usize);
            }
            Change::Revert => next = self.initial.clone(),
        }
        self.save(next, require_valid)
    }

    fn save(&mut self, next: Selection, require_valid: bool) -> Result<Inventory, String> {
        if let Some(error) = &self.read_error {
            return Err(error.clone());
        }
        let error = validate(&next).err();
        if require_valid && let Some(reason) = error {
            return Err(reason);
        }
        next.save(&self.file)?;
        self.next = next;
        Ok(self.describe(error))
    }
}

fn script(path: &Path, kind: Kind, origin: Origin, active: bool, enabled: bool) -> Entry {
    match Header::read(path).and_then(|(found, h)| {
        if found == kind {
            Ok(h)
        } else {
            Err("清单类型不符".into())
        }
    }) {
        Ok(h) => Entry {
            id: h.id,
            title: h.title,
            description: h.description,
            revision: h.revision,
            origin,
            active,
            enabled,
            error: None,
        },
        Err(error) => Entry {
            id: String::new(),
            title: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into(),
            description: None,
            revision: None,
            origin,
            active,
            enabled,
            error: Some(error),
        },
    }
}
