//! Shell-only derived data. One hot catalog per host, with no ownership of a runtime store.
//! Readers share the same slot while a load is in flight. Replacing the slot never lets an
//! old worker publish into the new one.
use super::*;
use std::sync::{OnceLock, Weak};

pub(super) struct Slot {
    id: String,
    store: Weak<PrototypeStore>,
    path: Option<PathBuf>,
    #[cfg(feature = "blueprint")]
    source: Option<String>,
    instance: Option<Arc<u64>>,
    labels: OnceLock<Labels>,
    // The desktop keeps its own index. Only MCP populates this cell.
    index: OnceLock<Arc<CatalogIndex>>,
    // Raw geometry only. Callers apply logistics, research and speed to their own view.
    #[cfg(feature = "blueprint")]
    ports: OnceLock<metatorio_blueprint::plugin::CachedPorts>,
}

/// A native view needs only the translation table. Holding this handle
/// neither keeps old prototypes alive nor builds the desktop catalog.
#[derive(Clone)]
pub struct CatalogLabels {
    pub stamp: CatalogStamp,
    pub names: Arc<HashMap<String, String>>,
}

/// May read locale.json on first use. Call from a worker without the
/// runtime lock and discard a late result if the selected catalog changed.
pub fn catalog_labels(
    state: &AppState,
    id: &str,
    store: &Arc<PrototypeStore>,
) -> Result<CatalogLabels, String> {
    let slot = Slot::for_store(state, id, store)?;
    let names = slot.labels().clone();
    let (_, stamp) = slot.identity(state)?;
    Ok(CatalogLabels { stamp, names })
}

#[derive(Default)]
struct Labels {
    names: Arc<HashMap<String, String>>,
    retry: bool,
}

impl ContextRegistry {
    pub(super) fn install_store(
        &mut self,
        runtime: &mut Runtime,
        id: &str,
        store: PrototypeStore,
        content: String,
    ) -> Result<(), String> {
        // A concurrent install may have won. Never attest to the losing store's bytes.
        if runtime.context_store_by_id(id).is_none() {
            runtime
                .install_context(id.to_owned(), store)
                .map_err(|e| e.to_string())?;
            self.instance(id).source = runtime
                .context_arc_by_id(id)
                .map(|installed| (Arc::downgrade(&installed), content));
        }
        Ok(())
    }

    pub(super) fn store_content(&self, id: &str, store: &Arc<PrototypeStore>) -> Option<&str> {
        self.instances
            .get(id)
            .and_then(|i| i.source.as_ref())
            .filter(|(installed, _)| installed.ptr_eq(&Arc::downgrade(store)))
            .map(|(_, content)| content.as_str())
    }

    pub(super) fn discard_catalog(&mut self, id: &str) -> Option<Arc<Slot>> {
        self.catalog.take_if(|slot| slot.id == id)
    }
}

pub(super) fn stamps(
    state: &AppState,
    runtime: &Runtime,
) -> Result<Vec<(String, CatalogStamp)>, String> {
    let registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
    let mut stamps: Vec<_> = runtime
        .context_ids()
        .filter_map(|id| {
            let installation = runtime.installation_generation(id)?;
            let locale = registry
                .meta
                .contains_key(id)
                .then(|| registry.instances.get(id).map_or(0, |i| *i.locale));
            Some((
                id.to_owned(),
                CatalogStamp {
                    installation,
                    locale,
                },
            ))
        })
        .collect();
    stamps.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(stamps)
}

fn check_store(runtime: &Runtime, id: &str, store: &Arc<PrototypeStore>) -> Result<(), String> {
    if !runtime
        .context_arc_by_id(id)
        .is_some_and(|now| Arc::ptr_eq(&now, store))
    {
        return Err("读取目录期间上下文已被移除或替换".into());
    }
    Ok(())
}

impl Slot {
    /// Capture the disk incarnation together with the installed store. Drop the displaced
    /// index *after* releasing both locks, and do all file IO and prototype walks outside.
    pub(super) fn for_store(
        state: &AppState,
        id: &str,
        store: &Arc<PrototypeStore>,
    ) -> Result<Arc<Self>, String> {
        let (slot, _) = with_runtime(state, |runtime| {
            check_store(runtime, id, store)?;
            let mut registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
            let path = registry
                .meta
                .contains_key(id)
                .then(|| registry.locale_path(id));
            if let Some(slot) = &registry.catalog
                && slot.id == id
                && slot.store.ptr_eq(&Arc::downgrade(store))
                && slot.path == path
                && !slot.labels.get().is_some_and(|labels| labels.retry)
            {
                return Ok((slot.clone(), None));
            }
            let slot = Arc::new(Self {
                id: id.to_owned(),
                store: Arc::downgrade(store),
                instance: path.as_ref().map(|_| registry.instance(id).locale.clone()),
                #[cfg(feature = "blueprint")]
                source: registry.store_content(id, store).map(str::to_owned),
                path,
                labels: OnceLock::new(),
                index: OnceLock::new(),
                #[cfg(feature = "blueprint")]
                ports: OnceLock::new(),
            });
            let old = registry.catalog.replace(slot.clone());
            Ok((slot, old))
        })?;
        Ok(slot)
    }

    fn labels(&self) -> &Arc<HashMap<String, String>> {
        let labels = self.labels.get_or_init(|| {
            let Some(path) = &self.path else {
                return Labels::default();
            };
            let names = match std::fs::read(path) {
                Ok(raw) => parse_flat_locale_map(&raw),
                // A later import supplying locale.json explicitly invalidates the slot.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Labels::default(),
                Err(_) => None,
            };
            Labels {
                retry: names.is_none(),
                names: Arc::new(names.unwrap_or_default()),
            }
        });
        &labels.names
    }

    // A directory may be deleted and re-created with a different language during IO.
    // Switching to a different active catalog alone does not invalidate this snapshot.
    fn check(&self, state: &AppState) -> Result<(), String> {
        if let Some(instance) = &self.instance {
            let r = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
            if !r
                .instances
                .get(&self.id)
                .is_some_and(|now| Arc::ptr_eq(&now.locale, instance))
                || self
                    .path
                    .as_deref()
                    .and_then(Path::parent)
                    .and_then(Path::parent)
                    != Some(r.dir.as_path())
            {
                return Err("读取目录期间上下文已被移除或替换".into());
            }
        }
        Ok(())
    }

    pub(super) fn locale(&self, state: &AppState) -> Result<&HashMap<String, String>, String> {
        let names = self.labels();
        self.check(state)?;
        Ok(names)
    }

    // Validate the exact store used by the worker before attesting to its
    // generation. The same context ID may have been reinstalled during IO.
    fn identity(&self, state: &AppState) -> Result<(String, CatalogStamp), String> {
        with_runtime(state, |runtime| {
            let store = self
                .store
                .upgrade()
                .ok_or("读取目录期间上下文已被移除或替换")?;
            check_store(runtime, &self.id, &store)?;
            self.check(state)?;
            let stamp = CatalogStamp {
                installation: runtime
                    .installation_generation(&self.id)
                    .ok_or("上下文已移除")?,
                locale: self.instance.as_deref().copied(),
            };
            Ok((runtime.workspace_id().wire_session(), stamp))
        })
    }

    fn publish(
        &self,
        state: &AppState,
        index: CatalogIndex,
        process_menu: metatorio_runtime::editor::ProcessMenu,
    ) -> Result<PublishedCatalog, String> {
        // Leave the large index outside the validation closure. On
        // failure it must be dropped after releasing the runtime lock.
        let (session, stamp) = self.identity(state)?;
        Ok(PublishedCatalog {
            session,
            stamp,
            process_menu,
            index,
        })
    }

    fn build(&self, store: &PrototypeStore) -> CatalogIndex {
        let locale = self.labels();
        CatalogIndex {
            context_id: self.id.clone(),
            qualities: store.quality_order().to_vec(),
            names: auxiliary_names(locale),
            entries: catalog_index_from_store(store, locale),
            processes: metatorio_core::Processes::options(store).collect(),
        }
    }
}

// Read from the directory captured for this solve, never the new global default.
// A matching ID alone is insufficient for stores attached by an external host.
#[cfg(feature = "blueprint")]
pub(super) fn blueprint_ports(
    state: &AppState,
    id: &str,
    store: &Arc<PrototypeStore>,
) -> Result<metatorio_blueprint::FluidPortRegistry, String> {
    use metatorio_blueprint::plugin::{Layout, PortSource, resolve_ports};
    // A disabled service must not recreate its import pass through the
    // preloaded-catalog fallback, or touch a stale backing file first.
    state.games()?.alternatives::<Layout>()?;
    let slot = Slot::for_store(state, id, store)?;
    let raw;
    let source = if slot.path.is_some() || slot.source.is_some() {
        raw = std::fs::read(context_dump_path(state, id)?)
            .map_err(|e| format!("读取上下文数据失败: {e}"))?;
        Some(PortSource {
            context: id,
            bytes: &raw,
            installed: slot.source.as_deref().map(|content| (content, &slot.ports)),
        })
    } else {
        // A detached workspace can mount a catalog without a cache directory.
        // It has the same typed port attachment as a game document.
        None
    };
    let ports = resolve_ports(store, source)?;
    with_runtime(state, |runtime| check_store(runtime, id, store))?;
    Ok(ports)
}

pub(super) async fn desktop(
    state: &AppState,
    context_id: &str,
) -> Result<PublishedCatalog, String> {
    let store = context_store_arc(state, context_id).await?;
    let slot = Slot::for_store(state, context_id, &store)?;
    let worker = slot.clone();
    let (index, menu) = tokio::task::spawn_blocking(move || {
        (
            worker.build(&store),
            metatorio_runtime::editor::ProcessMenu::build(&store),
        )
    })
    .await
    .map_err(|error| error.to_string())?;
    slot.publish(state, index, menu)
}

pub(crate) async fn catalog_index_for(
    state: &AppState,
    context_id: &str,
) -> Result<Arc<CatalogIndex>, String> {
    if context_id.is_empty() {
        return Ok(Arc::default());
    }
    let store = context_store_arc(state, context_id).await?;
    catalog_for_store(state, context_id, store).await
}

pub(crate) async fn catalog_for_store(
    state: &AppState,
    context_id: &str,
    store: Arc<PrototypeStore>,
) -> Result<Arc<CatalogIndex>, String> {
    let slot = Slot::for_store(state, context_id, &store)?;
    if let Some(index) = slot.index.get() {
        return Ok(index.clone());
    }
    let worker = slot.clone();
    let index = tokio::task::spawn_blocking(move || {
        worker
            .index
            .get_or_init(|| Arc::new(worker.build(&store)))
            .clone()
    })
    .await
    .map_err(|error| error.to_string())?;
    slot.check(state)?;
    Ok(index)
}

#[cfg(test)]
mod tests;
