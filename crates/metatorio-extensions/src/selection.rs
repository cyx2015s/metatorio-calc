//! A user's choice of locally installed providers. Never loaded from a
//! document, dump, companion export or game save. A command-line process
//! may explicitly select the same file as a desktop installation.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const CONFIG: &str = "METATORIO_PLUGINS_FILE";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Processes,
    Profile,
    Inspector,
}

impl Kind {
    pub fn variable(self) -> &'static str {
        match self {
            Self::Processes => "METATORIO_LUA_PROCESSES",
            Self::Profile => super::LUA_PROFILES,
            Self::Inspector => super::LUA_INSPECTORS,
        }
    }

    pub fn external(self) -> Vec<PathBuf> {
        std::env::var_os(self.variable())
            .filter(|v| !v.is_empty())
            .map(|v| std::env::split_paths(&v).collect())
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Script {
    pub path: PathBuf,
    pub kind: Kind,
    pub enabled: bool,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    #[serde(default)]
    pub disabled: BTreeSet<String>,
    #[serde(default)]
    pub scripts: Vec<Script>,
}

impl Selection {
    /// Standalone tools remain independent of the desktop user's choices
    /// unless explicitly pointed at the same settings.
    pub fn configured() -> Result<Self, String> {
        let Some(path) = std::env::var_os(CONFIG).filter(|x| !x.is_empty()) else {
            return Ok(Self::default());
        };
        let path = Path::new(&path);
        if !path.is_absolute() {
            return Err(format!("{CONFIG} 需要绝对路径"));
        }
        Self::load(path)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let read = || -> Result<Self, String> {
            let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
            let config: Self =
                serde_json::from_value(metatorio_json::parse(&raw).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            let mut paths = BTreeSet::new();
            for entry in &config.scripts {
                if !entry.path.is_absolute() || !paths.insert(&entry.path) {
                    return Err(format!(
                        "插件路径重复或不是绝对路径 {}",
                        entry.path.display()
                    ));
                }
            }
            Ok(config)
        };
        read().map_err(|e| format!("无法读取插件设置 {} · {e}", path.display()))
    }

    /// Only called on explicit desktop recovery. Preserve the original bytes
    /// in the same directory before allowing a replacement to be published.
    pub fn backup_invalid(path: &Path) -> Result<PathBuf, String> {
        if Self::load(path).is_ok() {
            return Err("插件设置已修复，请重启以加载磁盘上的选择".into());
        }
        let parent = path.parent().ok_or("无效的插件设置路径")?;
        let mut src = fs::File::open(path).map_err(|e| e.to_string())?;
        let mut backup = tempfile::Builder::new()
            .prefix("plugins-")
            .suffix(".json.bak")
            .tempfile_in(parent)
            .map_err(|e| e.to_string())?;
        std::io::copy(&mut src, &mut backup).map_err(|e| e.to_string())?;
        backup.as_file().sync_all().map_err(|e| e.to_string())?;
        backup
            .keep()
            .map(|(_, path)| path)
            .map_err(|e| e.to_string())
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let parent = path.parent().ok_or("无效的插件设置路径")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        serde_json::to_writer_pretty(&mut temp, self).map_err(|e| e.to_string())?;
        temp.flush().map_err(|e| e.to_string())?;
        temp.persist(path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn paths(&self, kind: Kind) -> impl Iterator<Item = PathBuf> + '_ {
        kind.external().into_iter().chain(
            self.scripts
                .iter()
                .filter(move |s| s.enabled && s.kind == kind)
                .map(|s| s.path.clone()),
        )
    }
}

/// Only classify a local selection. The real, strict format readers check
/// script paths, API versions, syntax and the selected group's dependencies.
#[derive(Deserialize)]
pub struct Header {
    #[serde(default)]
    kind: Option<String>,
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub revision: Option<u32>,
}
impl Header {
    pub fn read(path: &Path) -> Result<(Kind, Self), String> {
        let mut text = String::new();
        fs::File::open(path)
            .and_then(|f| f.take((1 << 20) + 1).read_to_string(&mut text))
            .map_err(|e| e.to_string())?;
        if text.len() > 1 << 20 {
            return Err("清单大于 1 MiB".into());
        }
        let data = metatorio_json::parse(&text).map_err(|e| e.to_string())?;
        let header: Self = serde_json::from_value(data)
            .map_err(|e| format!("请选择计算器插件的 JSON 清单 · {e}"))?;
        let kind = match header.kind.as_deref() {
            Some("factorio-processes") => Kind::Processes,
            Some("factorio-profile") => Kind::Profile,
            None => Kind::Inspector,
            Some(other) => return Err(format!("未知的计算器插件类型 {other}")),
        };
        Ok((kind, header))
    }
}
