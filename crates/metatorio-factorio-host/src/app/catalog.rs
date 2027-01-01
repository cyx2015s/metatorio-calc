//! Host-only derived data. One hot catalog per host, with no ownership of a runtime store.
//! Readers share the same slot while a load is in flight. Replacing the slot never lets an
//! old worker publish into the new one.
use super::*;
pub mod processes;
use metatorio_runtime::solve::StoreIdentity;
use std::sync::OnceLock;

// A translation can arrive without changing the registration. Conversely,
// a re-created directory can start again at the same locale revision.
struct LocaleSource {
    path: PathBuf,
    registration: Arc<()>,
    revision: u64,
}

pub(super) struct Slot {
    id: String,
    store: StoreIdentity,
    source: Option<LocaleSource>,
    labels: OnceLock<Labels>,
    // The desktop keeps its own index. Only MCP populates this cell.
    #[cfg(any(feature = "mcp", test))]
    index: OnceLock<Arc<CatalogIndex>>,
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
    state: &FactorioEditor,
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
                .store_identity(id)
                .map(|installed| (installed, content));
        }
        Ok(())
    }

    pub(super) fn store_content(&self, id: &str, store: &Arc<PrototypeStore>) -> Option<&str> {
        self.instances
            .get(id)
            .and_then(|i| i.source.as_ref())
            .filter(|(installed, _)| *installed == StoreIdentity::of(store))
            .map(|(_, content)| content.as_str())
    }

    pub(super) fn discard_catalog(&mut self, id: &str) -> Option<Arc<Slot>> {
        self.catalog.take_if(|slot| slot.id == id)
    }
}

pub(super) fn stamps(
    state: &FactorioEditor,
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
                .then(|| registry.instances.get(id).map_or(0, |i| i.locale));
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

fn check_store(runtime: &Runtime, id: &str, store: &StoreIdentity) -> Result<(), String> {
    if runtime.store_identity(id).as_ref() != Some(store) {
        return Err("读取目录期间上下文已被移除或替换".into());
    }
    Ok(())
}

impl Slot {
    /// Capture the disk incarnation together with the installed store. Drop the displaced
    /// index *after* releasing both locks, and do all file IO and prototype walks outside.
    pub(super) fn for_store(
        state: &FactorioEditor,
        id: &str,
        store: &Arc<PrototypeStore>,
    ) -> Result<Arc<Self>, String> {
        let store = StoreIdentity::of(store);
        let (slot, _) = with_runtime(state, |runtime| {
            check_store(runtime, id, &store)?;
            let mut registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
            if let Some(slot) = &registry.catalog
                && slot.id == id
                && slot.store == store
                && slot.current(&registry)
                && !slot.labels.get().is_some_and(|labels| labels.retry)
            {
                return Ok((slot.clone(), None));
            }
            let source = registry.meta.contains_key(id).then(|| {
                let path = registry.locale_path(id);
                let instance = registry.instance(id);
                LocaleSource {
                    path,
                    registration: instance.registration.clone(),
                    revision: instance.locale,
                }
            });
            let slot = Arc::new(Self {
                id: id.to_owned(),
                store,
                source,
                labels: OnceLock::new(),
                #[cfg(any(feature = "mcp", test))]
                index: OnceLock::new(),
            });
            let old = registry.catalog.replace(slot.clone());
            Ok((slot, old))
        })?;
        Ok(slot)
    }

    fn labels(&self) -> &Arc<HashMap<String, String>> {
        let labels = self.labels.get_or_init(|| {
            let Some(source) = &self.source else {
                return Labels::default();
            };
            let names = match std::fs::read(&source.path) {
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
    fn current(&self, registry: &ContextRegistry) -> bool {
        match &self.source {
            Some(source) => {
                registry
                    .current(&self.id, &source.registration)
                    .is_some_and(|now| now.locale == source.revision)
                    && source.path == registry.locale_path(&self.id)
            }
            None => !registry.meta.contains_key(&self.id),
        }
    }

    fn check(&self, state: &FactorioEditor) -> Result<(), String> {
        let registry = state.contexts.lock().map_err(|_| "contexts 锁损坏")?;
        if !self.current(&registry) {
            return Err("读取目录期间上下文已被移除或替换".into());
        }
        Ok(())
    }

    pub(super) fn locale(
        &self,
        state: &FactorioEditor,
    ) -> Result<&HashMap<String, String>, String> {
        let names = self.labels();
        self.check(state)?;
        Ok(names)
    }

    // Validate the exact store used by the worker before attesting to its
    // generation. The same context ID may have been reinstalled during IO.
    fn identity(&self, state: &FactorioEditor) -> Result<(String, CatalogStamp), String> {
        with_runtime(state, |runtime| {
            check_store(runtime, &self.id, &self.store)?;
            self.check(state)?;
            let stamp = CatalogStamp {
                installation: runtime
                    .installation_generation(&self.id)
                    .ok_or("上下文已移除")?,
                locale: self.source.as_ref().map(|source| source.revision),
            };
            Ok((runtime.workspace_id().wire_session(), stamp))
        })
    }

    fn publish(
        &self,
        state: &FactorioEditor,
        index: CatalogIndex,
        process_menu: ProcessDirectory,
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
        let processes = metatorio_core::Processes::active(store);
        CatalogIndex {
            context_id: self.id.clone(),
            qualities: store.quality_order().to_vec(),
            names: auxiliary_names(locale),
            entries: catalog_index_from_store(store, locale),
            locations: metatorio_core::Location::catalog(store).collect(),
            places: processes.places().cloned().collect(),
            relations: processes.relations().cloned().collect(),
            dimensions: processes.dimensions().cloned().collect(),
        }
    }
}

pub(super) async fn desktop(
    state: &FactorioEditor,
    context_id: &str,
) -> Result<PublishedCatalog, String> {
    let store = context_store_arc(state, context_id).await?;
    let slot = Slot::for_store(state, context_id, &store)?;
    let worker = slot.clone();
    let (index, menu) =
        tokio::task::spawn_blocking(move || (worker.build(&store), ProcessDirectory::read(&store)))
            .await
            .map_err(|error| error.to_string())?;
    slot.publish(state, index, menu)
}

#[cfg(any(feature = "mcp", test))]
pub(crate) async fn catalog_index_for(
    state: &FactorioEditor,
    context_id: &str,
) -> Result<Arc<CatalogIndex>, String> {
    if context_id.is_empty() {
        return Ok(Arc::default());
    }
    let store = context_store_arc(state, context_id).await?;
    catalog_for_store(state, context_id, store).await
}

#[cfg(any(feature = "mcp", test))]
pub(crate) async fn catalog_for_store(
    state: &FactorioEditor,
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
