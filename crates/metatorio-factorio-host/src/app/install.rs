use super::*;

/// 导出 → 注册 → 锁外载入 → 激活。
pub(crate) async fn load_game_context_and_activate(
    host: &Arc<FactorioEditor>,
    executable_path: &str,
    mod_dir: Option<&str>,
) -> Result<ContextInfo, String> {
    let worker = host.clone();
    let executable = executable_path.to_string();
    let mods = mod_dir.map(str::to_string);
    tokio::task::spawn_blocking(move || {
        let GameExport {
            name,
            game_version,
            mods,
            raw,
            locale_raw,
            icon,
        } = export_game_context(&executable, mods.as_deref())?;
        register_context_files(
            &worker,
            name,
            game_version,
            mods,
            &raw,
            locale_raw.as_deref(),
            &icon,
        )
        .map(|(info, _)| info)
    })
    .await
    .map_err(|error| error.to_string())?
}

// ── Commands ──────────────────────────────────────────────────────

/// Changes to the installed catalog are independent of document history.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum ContextChange {
    Activate {
        #[serde(deserialize_with = "Option::deserialize")]
        #[schemars(schema_with = "Option::<String>::json_schema")]
        #[cfg_attr(feature="specta",specta(type=Option<String>))]
        id: Option<String>,
    },
    Rename {
        id: String,
        name: String,
    },
    Remove {
        id: String,
    },
}

pub async fn change_context(
    host: &Arc<FactorioEditor>,
    change: ContextChange,
) -> Result<ContextList, String> {
    match change {
        ContextChange::Activate { id } => activate_context(host, id).await,
        ContextChange::Rename { id, name } => rename_registered_context(host, id, name).await,
        ContextChange::Remove { id } => delete_registered_context(host, id).await,
    }
}

/// Activate a registered context and notify every editor.
pub(crate) async fn activate_context(
    host: &Arc<FactorioEditor>,
    id: Option<String>,
) -> Result<ContextList, String> {
    if let Some(id) = &id {
        // 读盘解析在锁外完成，只在最后短暂上锁装入。
        ensure_context_loaded_offlock(host, id).await?;
    }
    let list = with_runtime(host, |runtime| {
        if let Some(id) = &id
            && runtime.context_store_by_id(id).is_none()
        {
            return Err("上下文在激活前已移除".into());
        }
        runtime.set_active_context(id);
        Ok(context_list_with(runtime, host))
    })?;
    host.events.contexts.publish(&list);
    Ok(list)
}

/// 重命名已注册的上下文（只改显示名；写 manifest 在阻塞线程上）。
pub(crate) async fn rename_registered_context(
    host: &Arc<FactorioEditor>,
    id: String,
    name: String,
) -> Result<ContextList, String> {
    let host = host.clone();
    tokio::task::spawn_blocking(move || {
        let state = &host;
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err("名称不能为空".to_string());
        }
        {
            let mut registry = state
                .contexts
                .lock()
                .map_err(|_| "contexts 锁损坏".to_string())?;
            registry.rename(&id, name)?;
        }
        Ok(publish_contexts(state))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 删除已注册的上下文：被任何项目引用时拒绝（提示先解除关联），否则清磁盘
/// 缓存并在有 store 时一并卸载。
pub(crate) async fn delete_registered_context(
    host: &Arc<FactorioEditor>,
    id: String,
) -> Result<ContextList, String> {
    let host = host.clone();
    tokio::task::spawn_blocking(move || {
        let state = &host;
        // Drop any cached catalog outside both the registry and runtime locks.
        let _retired;
        // Same lock order as dispatch. A project cannot bind in the gap
        // between checking references and removing the in-memory store.
        let mut runtime = state.runtime.lock()?;
        if context_referenced(runtime.state(), &id) {
            return Err("有项目正在引用该上下文，请先解除关联".to_string());
        }
        {
            let mut registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
            _retired = registry.remove(&id)?;
        }
        runtime.remove_context(&id);
        let list = context_list_with(&runtime, state);
        drop(runtime);
        host.events.contexts.publish(&list);
        Ok(list)
    })
    .await
    .map_err(|error| error.to_string())?
}

// ── 命令实现（由桌面 Tauri / native 外壳调用）──

pub async fn load_bundled_dump(host: &Arc<FactorioEditor>) -> Result<ContextInfo, String> {
    let worker = host.clone();
    let info = tokio::task::spawn_blocking(move || {
        profiles::import(
            &worker,
            "内置示例".into(),
            DEMO_DUMP.as_bytes(),
            None,
            &IconSource::None,
        )
    })
    .await
    .map_err(|error| error.to_string())??;
    publish_contexts(host);
    Ok(info)
}

pub async fn load_game_context(
    host: &Arc<FactorioEditor>,
    executable_path: String,
    mod_dir: Option<String>,
) -> Result<ContextInfo, String> {
    let info = load_game_context_and_activate(host, &executable_path, mod_dir.as_deref()).await?;
    publish_contexts(host);
    Ok(info)
}

impl FactorioEditor {
    /// Like the file picker, but use the explicitly selected source instead
    /// of also parsing the last default. An explicit profile is valid here;
    /// automatic activation on restart still excludes save-specific rules.
    pub fn start_from_dump(
        self,
        data_dir: &Path,
        path: &Path,
        expected: Option<&str>,
    ) -> Result<Arc<Self>, String> {
        self.scan_contexts(data_dir);
        let editor = Arc::new(self);
        let info = import_dump(&editor, path, expected)
            .map_err(|e| format!("{} · {e}", path.display()))?;
        if info.profile.is_some() {
            editor.runtime.lock()?.set_active_context(Some(info.id));
        }
        Ok(editor)
    }
}

pub async fn load_dump(host: &Arc<FactorioEditor>, path: String) -> Result<ContextInfo, String> {
    let worker = host.clone();
    let info = tokio::task::spawn_blocking(move || import_dump(&worker, Path::new(&path), None))
        .await
        .map_err(|error| error.to_string())??;
    publish_contexts(host);
    Ok(info)
}

fn import_dump(
    editor: &FactorioEditor,
    path: &Path,
    expected: Option<&str>,
) -> Result<ContextInfo, String> {
    let raw = std::fs::read(path).map_err(|error| error.to_string())?;
    if let Some(id) = expected {
        metatorio_data::profile::check_binding(id, &raw)?;
    }
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("dump")
        .to_string();
    // 翻译：dump 旁的游戏导出目录里通常有多个 `{category}-locale.json`。
    let locale_raw = {
        let map = path.parent().map(collect_locale_map).unwrap_or_default();
        if map.is_empty() {
            None
        } else {
            serde_json::to_vec(&map).ok()
        }
    };
    // 图标根：优先 dump 旁的 icons/（旧约定），否则 dump 所在目录本身
    // （导出时类型目录直接位于 script-output 根下）。
    let icon = match path.parent() {
        Some(parent) => {
            let sibling = parent.join("icons");
            if sibling.is_dir() {
                IconSource::Copy(sibling)
            } else if parent.join("item").is_dir() {
                IconSource::Copy(parent.to_path_buf())
            } else {
                IconSource::None
            }
        }
        None => IconSource::None,
    };
    profiles::import(editor, name, &raw, locale_raw.as_deref(), &icon)
}
