//! Dump, translation and icon cache publication. An importer owns just its
//! staging tree. Deleting an entry invalidates every in-flight writer, even
//! if the same content ID is subsequently registered again.
use super::*;
use std::{fs, io};
use tempfile::TempDir;

#[cfg(test)]
mod tests;

pub(super) fn regular(path: &Path, directory: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        } // FILE_ATTRIBUTE_REPARSE_POINT
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

// The parent of a dump may be the user's entire script-output directory,
// or even the parent of our cache. Never recurse or copy sessions, arbitrary
// other PNG folders, symlinks or a previous exporter’s private metadata.
fn copy_icons(src: &Path, dst: &Path, fill_missing: bool) -> io::Result<usize> {
    if !regular(src, true) {
        return Ok(0);
    }
    let mut copied = 0;
    for dir in fs::read_dir(src)? {
        let dir = dir?;
        let name = dir.file_name();
        let Some(kind) = name.to_str() else { continue };
        if !(matches!(
            kind,
            "item" | "entity" | "space-location" | "planet" | "utility" | "tile" | "quality"
        ) || metatorio_data::PROTOTYPES
            .iter()
            .any(|spec| spec.name == kind))
            || !regular(&dir.path(), true)
        {
            continue;
        }
        let out = dst.join(&name);
        let mut created = false;
        for entry in fs::read_dir(dir.path())? {
            let entry = entry?;
            let path = entry.path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                || !regular(&path, false)
            {
                continue;
            }
            let target = out.join(entry.file_name());
            if fill_missing && target.exists() {
                continue;
            }
            if !created {
                fs::create_dir_all(&out)?;
                created = true;
            }
            fs::copy(path, target)?;
            copied += 1;
        }
    }
    if copied != 0 && !fill_missing {
        if regular(&src.join(".incomplete"), false) {
            fs::write(dst.join(".incomplete"), b"retry\n")?;
        }
        if regular(&src.join(".layout"), false)
            && read_layout_marker(src) == Some(ICON_LAYOUT_VERSION)
        {
            fs::write(dst.join(".layout"), format!("{ICON_LAYOUT_VERSION}\n"))?;
        }
    }
    Ok(copied)
}

fn needs_icons(root: &Path, icon: &IconSource) -> bool {
    match icon {
        IconSource::None => false,
        IconSource::Copy(src) if src == root => false,
        _ => {
            !root.is_dir()
                || root.join(".incomplete").is_file()
                || (matches!(icon, IconSource::Render { .. })
                    && read_layout_marker(root) != Some(ICON_LAYOUT_VERSION))
        }
    }
}

/// A reservation spans parsing, staging, validation and installation.
/// Multiple jobs for the same incarnation can use the same reservation.
pub(super) struct Registration {
    id: String,
    root: PathBuf,
    instance: Arc<()>,
}

impl Registration {
    pub fn begin(state: &FactorioEditor, id: String) -> Result<Self, String> {
        let mut r = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
        if r.dir.as_os_str().is_empty() {
            return Err("上下文缓存目录尚未初始化".into());
        }
        let instance = r.instance(&id).registration.clone();
        Ok(Self {
            id,
            instance,
            root: r.dir.clone(),
        })
    }

    fn check(&self, r: &ContextRegistry) -> Result<(), String> {
        if r.dir != self.root || r.current(&self.id, &self.instance).is_none() {
            return Err("上下文已在导入期间被移除或替换".into());
        }
        Ok(())
    }

    pub fn prepare(
        &self,
        meta: &ContextMeta,
        raw: &[u8],
        locale: Option<&[u8]>,
        icon: &IconSource,
        render: impl FnOnce(&Path) -> Result<bool, String>,
    ) -> Result<Staged, String> {
        let dir = self.root.join(&self.id);
        let new = !dir.try_exists().map_err(|e| e.to_string())?;
        let existing = dir.join("icons");
        let refresh = needs_icons(&existing, icon);
        let locale = locale.filter(|_| !dir.join("locale.json").is_file());
        if !new && !refresh && locale.is_none() {
            return Ok(Staged {
                files: None,
                new,
                refresh,
            });
        }
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let stage = tempfile::Builder::new()
            .prefix("staging-")
            .tempdir_in(&self.root)
            .map_err(|e| e.to_string())?;
        let path = stage.path();
        if new {
            fs::write(path.join("data-raw-dump.json"), raw).map_err(|e| e.to_string())?;
            write_manifest(&path.join("context.json"), meta)?;
        }
        if let Some(locale) = locale {
            fs::write(path.join("locale.json"), locale).map_err(|e| e.to_string())?;
        }
        if refresh {
            let dest = path.join("pending");
            let result = match icon {
                IconSource::None => Ok(false),
                IconSource::Copy(src) => copy_icons(src, &dest, false)
                    .map(|n| n != 0)
                    .map_err(|e| e.to_string()),
                IconSource::Render { .. } => render(&dest),
            };
            match result {
                Ok(true) => {
                    // A partial retry must not erase useful previously cached icons.
                    if dest.join(".incomplete").is_file() && existing.join(".incomplete").is_file()
                    {
                        copy_icons(&existing, &dest, true).map_err(|e| e.to_string())?;
                    }
                    fs::rename(&dest, path.join("icons")).map_err(|e| e.to_string())?;
                }
                Ok(false) => {}
                Err(e) => eprintln!("图标未更新，保留原缓存，{e}"),
            }
            if dest.exists() {
                // Only the private, unpublished tree belongs to this worker.
                fs::remove_dir_all(&dest).map_err(|e| e.to_string())?;
            }
        }
        Ok(Staged {
            files: Some(stage),
            new,
            refresh,
        })
    }

    // Never read a large dump while holding the registry. A losing concurrent
    // publisher adopts the winner only after checking its actual bytes.
    pub fn publish(
        &self,
        state: &FactorioEditor,
        meta: &ContextMeta,
        raw: &[u8],
        icon: &IconSource,
        mut stage: Staged,
    ) -> Result<(), String> {
        let dir = self.root.join(&self.id);
        if stage.new {
            let mut registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
            self.check(&registry)?;
            if !dir.exists() {
                let temp = stage.files.as_ref().expect("new context has staging tree");
                match fs::rename(temp.path(), &dir) {
                    Ok(()) => {
                        let _ = stage.files.take().unwrap().keep();
                        registry.meta.insert(self.id.clone(), meta.clone());
                        return Ok(());
                    }
                    Err(e) if !dir.exists() => return Err(e.to_string()),
                    Err(_) => {}
                }
            }
        }
        if !regular(&dir, true) || !regular(&dir.join("data-raw-dump.json"), false) {
            return Err(format!("上下文 {} 数据不完整", self.id));
        }
        let cached = fs::read(dir.join("data-raw-dump.json"))
            .map_err(|e| format!("上下文 {} 数据不完整，{e}", self.id))?;
        if cached != raw {
            return Err(format!(
                "上下文 {} 的缓存与待注册数据不同，未覆盖原文件",
                self.id
            ));
        }
        drop(cached);
        let _retired;
        let mut r = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
        self.check(&r)?;
        let existing = read_manifest(&dir.join("context.json"))
            .filter(|m| m.id == self.id && m.profile == meta.profile)
            .ok_or_else(|| format!("上下文 {} 缓存清单不匹配", self.id))?;
        if let Some(files) = &stage.files {
            let source = files.path().join("locale.json");
            let locale = dir.join("locale.json");
            if source.is_file() && !locale.exists() {
                fs::rename(&source, &locale).map_err(|e| e.to_string())?;
                r.instance(&self.id).locale += 1;
                _retired = r.discard_catalog(&self.id);
            }
            let icons = dir.join("icons");
            let ready = files.path().join("icons");
            if ready.is_dir() && needs_icons(&icons, icon) {
                let old = files.path().join("previous");
                let replacing = icons.try_exists().map_err(|e| e.to_string())?;
                if replacing {
                    fs::rename(&icons, &old).map_err(|e| format!("无法移出旧图标，{e}"))?;
                }
                if let Err(e) = fs::rename(&ready, &icons) {
                    if replacing && let Err(rollback) = fs::rename(&old, &icons) {
                        let _ = stage.files.take().unwrap().keep();
                        return Err(format!(
                            "图标发布失败，{e}，恢复失败，{rollback}，旧图标保留在 {}",
                            old.display()
                        ));
                    }
                    return Err(format!("图标更新失败，{e}"));
                }
            }
        }
        r.meta.entry(self.id.clone()).or_insert(existing);
        // Any old icons in stage are cleaned up after releasing the lock.
        Ok(())
    }

    pub fn install(
        self,
        state: &FactorioEditor,
        store: PrototypeStore,
        activate: bool,
    ) -> Result<ContextInfo, String> {
        with_runtime(state, |runtime| {
            let mut registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
            self.check(&registry)?;
            if !registry.meta.contains_key(&self.id) {
                return Err("该上下文已在导入期间被移除".into());
            }
            // Newly registered contexts are always addressed by their raw content ID.
            registry.install_store(runtime, &self.id, store, self.id.clone())?;
            if activate {
                runtime.set_active_context(Some(self.id.clone()));
            }
            context_info_from(&registry, runtime, &self.id).ok_or_else(|| "上下文信息缺失".into())
        })
    }
}

pub(super) struct Staged {
    files: Option<TempDir>,
    new: bool,
    pub refresh: bool,
}
