use super::*;

/// 缓存在 `<app_data>/contexts/<id>/` 下的游戏上下文磁盘索引。
///
/// 注册表只保存清单元数据；已加载的原型仓库在 [`Runtime::contexts`] 中保持单份内存副本。
/// `id` 是原始 dump 的内容哈希，因此相同导出自动去重且 ID 跨机器稳定。
#[derive(Default)]
pub(crate) struct ContextRegistry {
    pub(super) dir: PathBuf,
    pub(super) meta: HashMap<String, ContextMeta>,
    pub(super) instances: HashMap<String, ContextInstance>,
    pub(super) catalog: Option<Arc<catalog::Slot>>,
}

// Supplying a missing language file invalidates readers, not in-flight imports.
#[derive(Default)]
pub(super) struct ContextInstance {
    pub(super) registration: Arc<()>,
    pub(super) locale: u64,
    // Content identity of the installed store, even for older, non-hash aliases.
    pub(super) source: Option<(metatorio_runtime::solve::StoreIdentity, String)>,
}

/// 导出时启用的一个 mod（名字 + 版本）。
///
/// 只记「启用了哪些 mod、什么版本」——**不记 mod 目录与可执行文件路径**：那些只在导出那一刻
/// 有意义（导出时就用它们渲染图标），存进上下文只会在换机器/改 mod 目录后变成误导。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModEntry {
    pub name: String,
    /// 版本号；拿不到时是空串（不猜）。
    pub version: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ContextMeta {
    pub(super) id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) profile: Option<ProfileSummary>,
    pub(super) name: String,
    pub(super) created_at: u64,
    /// 导出时的游戏版本；内嵌 dump / 用户自备 dump 拿不到 → `None`。
    #[serde(default)]
    pub(super) game_version: Option<String>,
    /// 导出时**启用**的 mod（不含 `base`）。老缓存没有这个字段 → 空表。
    #[serde(default)]
    pub(super) mods: Vec<ModEntry>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ContextInfo {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileSummary>,
    pub name: String,
    pub created_at: u64,
    /// 导出时的游戏版本（拿不到 → `null`）。
    pub game_version: Option<String>,
    /// 导出时启用的 mod（不含 `base`）。
    pub mods: Vec<ModEntry>,
    pub loaded: bool,
    pub groups: Vec<GroupCount>,
    pub icon_root: Option<String>,
    pub active: bool,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ContextList {
    pub active: Option<String>,
    pub contexts: Vec<ContextInfo>,
    /// (provider mod ID, title) in stable order. None denotes an invalid installation.
    pub profile_compilers: Option<Vec<(String, String)>>,
}
// ── Registry helpers ──────────────────────────────────────────────

impl ContextRegistry {
    pub(super) fn instance(&mut self, id: &str) -> &mut ContextInstance {
        // Failed imports leave at most one unused token behind. Active jobs
        // keep the token alive even before the first publication.
        if !self.instances.contains_key(id) {
            self.instances.retain(|key, instance| {
                self.meta.contains_key(key) || Arc::strong_count(&instance.registration) > 1
            });
        }
        self.instances.entry(id.to_owned()).or_default()
    }

    pub(super) fn current(&self, id: &str, token: &Arc<()>) -> Option<&ContextInstance> {
        self.instances
            .get(id)
            .filter(|now| Arc::ptr_eq(&now.registration, token))
    }

    pub(super) fn store_dir(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    pub(super) fn dump_path(&self, id: &str) -> PathBuf {
        self.store_dir(id).join("data-raw-dump.json")
    }

    pub(super) fn manifest_path(&self, id: &str) -> PathBuf {
        self.store_dir(id).join("context.json")
    }

    pub(super) fn locale_path(&self, id: &str) -> PathBuf {
        self.store_dir(id).join("locale.json")
    }

    pub(super) fn icon_root(&self, id: &str) -> PathBuf {
        self.store_dir(id).join("icons")
    }

    // A save-specific projection must never become a default by recency.
    pub(super) fn newest_default(&self) -> Option<String> {
        self.meta
            .values()
            .filter(|m| m.profile.is_none())
            .max_by_key(|m| (m.created_at, &m.id))
            .map(|m| m.id.clone())
    }

    /// 从磁盘清单重建索引。只回收明确属于缓存的临时目录。
    pub(super) fn scan(&mut self) {
        if self.dir.as_os_str().is_empty() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !cache::regular(&path, true) {
                continue;
            }
            let Some(name) = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if name.starts_with(".trash-") {
                spawn_delete(path);
                continue;
            }
            if name.starts_with('.') || name.starts_with("staging-") {
                continue;
            }
            if let Some(meta) = read_manifest(&path.join("context.json"))
                && meta.id == name
                && self.dump_path(&name).is_file()
            {
                self.meta.insert(name, meta);
            }
        }
    }

    pub(super) fn rename(&mut self, id: &str, name: String) -> Result<(), String> {
        let path = self.manifest_path(id);
        let meta = self
            .meta
            .get_mut(id)
            .ok_or_else(|| format!("上下文 {id} 不存在"))?;
        let updated = ContextMeta {
            name,
            ..meta.clone()
        };
        write_manifest(&path, &updated)?;
        *meta = updated;
        Ok(())
    }

    /// 锁内只移动目录。失败时保留原索引和运行时，不在持锁期间递归删除。
    pub(super) fn remove(&mut self, id: &str) -> Result<Option<Arc<catalog::Slot>>, String> {
        if !self.meta.contains_key(id) {
            return Err(format!("上下文 {id} 不存在"));
        }
        let store = self.store_dir(id);
        if store.try_exists().map_err(|e| e.to_string())? {
            let trash = tempfile::Builder::new()
                .prefix(".trash-")
                .tempdir_in(&self.dir)
                .map_err(|e| e.to_string())?;
            std::fs::rename(&store, trash.path().join("cache"))
                .map_err(|e| format!("无法移除上下文 {id}，{e}"))?;
            spawn_delete(trash.keep());
        }
        self.meta.remove(id);
        self.instances.remove(id);
        Ok(self.discard_catalog(id))
    }
}

/// 在 UI 线程之外异步清理整个目录树。
pub(crate) fn spawn_delete(dir: PathBuf) {
    std::thread::spawn(move || {
        if let Err(error) = std::fs::remove_dir_all(&dir) {
            eprintln!("failed to purge {dir:?}: {error}");
        }
    });
}

pub(crate) fn read_manifest(path: &Path) -> Option<ContextMeta> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub(super) fn write_manifest(path: &Path, meta: &ContextMeta) -> Result<(), String> {
    let parent = path.parent().ok_or("上下文清单路径无效")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(&mut file, meta).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(crate) use metatorio_data::profile::context_id as context_id_of;

// ── Context loading / registration ────────────────────────────────

/// 上下文的 dump 文件路径（短暂持有 registry 锁）。
pub(crate) fn context_dump_path(state: &FactorioEditor, id: &str) -> Result<PathBuf, String> {
    let registry = state
        .contexts
        .lock()
        .map_err(|_| "contexts 锁损坏".to_string())?;
    if !registry.meta.contains_key(id) {
        return Err(format!("上下文 {id} 不存在于缓存"));
    }
    Ok(registry.dump_path(id))
}

/// 读 dump 并构建原型仓库。**不碰 runtime / runtime 锁**，可在锁外或阻塞
/// 线程池上执行（大 dump 解析可达数秒）。
pub fn load_store_from_dump(dump_path: &Path) -> Result<PrototypeStore, String> {
    load_context_dump(dump_path, None).map(|(_, store)| store)
}

/// Detached load without product-specific catalog passes. Return the
/// content ID when the caller has no binding.
pub fn load_context_dump(
    dump_path: &Path,
    expected: Option<&str>,
) -> Result<(String, PrototypeStore), String> {
    load_context_dump_with(
        dump_path,
        expected,
        &metatorio_factorio_catalog::CatalogPasses::default(),
    )
}

/// Load a detached catalog for a caller-owned native plugin group. Pass the
/// same group to the eventual host. No global catalog registry is involved.
pub fn load_context_dump_with(
    dump_path: &Path,
    expected: Option<&str>,
    passes: &metatorio_factorio_catalog::CatalogPasses,
) -> Result<(String, PrototypeStore), String> {
    let loaded = profiles::Loaded::read(dump_path, expected, passes)?;
    Ok((loaded.id, loaded.store))
}

// Synchronous callers must also release the runtime before reading files
// and invoking third-party passes. Installation rechecks the manifest.
pub(super) fn with_loaded_context<R>(
    state: &FactorioEditor,
    id: &str,
    read: impl FnOnce(&mut Runtime) -> Result<R, String>,
) -> Result<R, String> {
    {
        let mut runtime = state.runtime.lock()?;
        if runtime.context_store_by_id(id).is_some() {
            return read(&mut runtime);
        }
    }
    let dump_path = context_dump_path(state, id)?;
    let loaded = profiles::Loaded::read(&dump_path, Some(id), &state.catalog_passes())?;
    with_runtime(state, |runtime| {
        loaded.install(state, runtime)?;
        read(runtime)
    })
}

/// 锁外版：读盘/解析在阻塞线程池上完成，只在最后短暂上锁装入 store。
///
/// 同一上下文并发请求会串行（`context_loads`），避免大 dump 被解析多次。
pub async fn ensure_context_loaded_offlock(state: &FactorioEditor, id: &str) -> Result<(), String> {
    if with_runtime(state, |runtime| {
        Ok(runtime.context_store_by_id(id).is_some())
    })? {
        return Ok(());
    }
    let _guard = state.context_loads.lock(id.to_string()).await;
    // 等锁期间别人可能已经装好。
    if with_runtime(state, |runtime| {
        Ok(runtime.context_store_by_id(id).is_some())
    })? {
        return Ok(());
    }
    let dump_path = context_dump_path(state, id)?;
    let expected = id.to_owned();
    let passes = state.catalog_passes();
    let loaded = tokio::task::spawn_blocking(move || {
        profiles::Loaded::read(&dump_path, Some(&expected), &passes)
    })
    .await
    .map_err(|error| error.to_string())??;
    with_runtime(state, |runtime| loaded.install(state, runtime))
}
pub(crate) fn context_info_from(
    registry: &ContextRegistry,
    runtime: &Runtime,
    id: &str,
) -> Option<ContextInfo> {
    let meta = registry.meta.get(id)?.clone();
    let store = runtime.context_store_by_id(id);
    let icon_root = registry.icon_root(id);
    Some(ContextInfo {
        id: meta.id,
        profile: meta.profile,
        name: meta.name,
        created_at: meta.created_at,
        game_version: meta.game_version,
        mods: meta.mods,
        loaded: store.is_some(),
        groups: store
            .map(|store| {
                store
                    .groups()
                    .map(|(group, count)| GroupCount {
                        name: format!("{group:?}"),
                        count,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        icon_root: icon_root
            .is_dir()
            .then(|| icon_root.to_string_lossy().to_string()),
        active: runtime.active_context() == Some(id),
    })
}

/// 构建上下文列表。调用方若已持有 runtime 锁，请用
/// [`context_list_with`]（避免 std Mutex 不可重入导致死锁）。
pub fn list_contexts(state: &FactorioEditor) -> ContextList {
    let runtime = state.runtime.lock().ok();
    let Some(runtime) = runtime.as_ref() else {
        return ContextList {
            active: None,
            contexts: Vec::new(),
            profile_compilers: None,
        };
    };
    context_list_with(runtime, state)
}

/// 是否有项目绑定到该上下文（删除前的引用检查）。
///
/// 抽成纯函数是为了可单测：GUI 命令与消息层共用同一条守卫，避免 agent 走
/// dispatch 时绕过「先解除关联」的限制。
pub(crate) fn context_referenced(
    state: &metatorio_factorio_project::RuntimeState,
    id: &str,
) -> bool {
    state
        .project_bindings()
        .any(|(_, binding)| binding == Some(id))
}

pub(crate) fn context_list_with(runtime: &Runtime, state: &FactorioEditor) -> ContextList {
    let registry = state.contexts.lock().ok();
    let Some(registry) = registry.as_ref() else {
        return ContextList {
            active: None,
            contexts: Vec::new(),
            profile_compilers: None,
        };
    };
    let active = runtime.active_context().map(str::to_string);
    let mut contexts: Vec<ContextInfo> = registry
        .meta
        .keys()
        .filter_map(|id| context_info_from(registry, runtime, id))
        .collect();
    contexts.sort_by_key(|x| std::cmp::Reverse(x.created_at));
    ContextList {
        active,
        contexts,
        profile_compilers: state
            .compilers
            .as_ref()
            .ok()
            .map(metatorio_extensions::profiles::Compilers::catalog),
    }
}

pub(super) fn publish_contexts(state: &FactorioEditor) -> ContextList {
    let list = list_contexts(state);
    state.events.contexts.publish(&list);
    list
}

/// 取上下文 store 的 `Arc`（必要时先锁外载入）。之后的重计算可锁外进行。
pub(crate) async fn context_store_arc(
    state: &FactorioEditor,
    context_id: &str,
) -> Result<Arc<PrototypeStore>, String> {
    if context_id.is_empty() {
        return Err("上下文为空".to_string());
    }
    ensure_context_loaded_offlock(state, context_id).await?;
    with_runtime(state, |runtime| {
        runtime
            .context_arc_by_id(context_id)
            .ok_or_else(|| "上下文未载入".to_string())
    })
}
/// 确保项目上下文已载入：读盘解析在锁外完成。
pub async fn ensure_context_for_project_offlock(
    state: &FactorioEditor,
    project: ProjectId,
) -> Result<(), String> {
    let context_id = with_runtime(state, |runtime| {
        Ok(runtime
            .state()
            .project_context(project)
            .map_err(|error| error.to_string())?
            .or_else(|| runtime.active_context())
            .map(str::to_owned))
    })?;
    if let Some(id) = context_id {
        ensure_context_loaded_offlock(state, &id).await?;
    }
    Ok(())
}
/// 启动时只恢复缓存清单和默认选择。
impl FactorioEditor {
    pub(super) fn scan_contexts(&self, data_dir: &Path) {
        let mut registry = self.contexts.lock().expect("unpublished context registry");
        registry.dir = data_dir.join("contexts");
        registry.scan();
    }

    /// Registration only discovers the cache. A manifest is not proof that
    /// the dump is valid, and is never published as an active context.
    pub fn start(mut self, data_dir: &Path) -> Arc<Self> {
        self.scan_contexts(data_dir);
        self.startup = self
            .contexts
            .lock()
            .expect("context registry")
            .newest_default()
            .map(|id| (id, tokio::sync::OnceCell::new()));
        Arc::new(self)
    }

    /// The first Factorio client (desktop or tools) restores the default
    /// once. Explicit dump requests bypass this, as do all other games.
    pub async fn resume(self: &Arc<Self>) {
        let Some((id, once)) = &self.startup else {
            return;
        };
        once.get_or_init(|| async {
            if self
                .read(|rt| rt.active_context().is_none())
                .unwrap_or(false)
                && let Err(error) = activate_context(self, Some(id.clone())).await
            {
                eprintln!("载入缓存上下文失败：{error}");
            }
        })
        .await;
    }
}
