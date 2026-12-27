//! Shell-only display data. One hot catalog per host, with no ownership of a runtime store.
//! Readers share the same slot while a load is in flight. Replacing the slot never lets an
//! old worker publish into the new one.
use super::*;
use std::sync::{OnceLock, Weak};

pub(super) struct Slot {
    id: String,
    store: Weak<PrototypeStore>,
    path: Option<PathBuf>,
    instance: Option<Arc<()>>,
    labels: OnceLock<Labels>,
    // The desktop keeps its own index. Only MCP populates this cell.
    index: OnceLock<Arc<CatalogIndex>>,
}

#[derive(Default)]
struct Labels {
    names: HashMap<String, String>,
    retry: bool,
}

impl ContextRegistry {
    pub(super) fn discard_catalog(&mut self, id: &str) -> Option<Arc<Slot>> {
        self.catalog.take_if(|slot| slot.id == id)
    }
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
            if !runtime
                .context_arc_by_id(id)
                .is_some_and(|now| Arc::ptr_eq(&now, store))
            {
                return Err("读取目录前上下文已被移除或替换".into());
            }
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
                path,
                labels: OnceLock::new(),
                index: OnceLock::new(),
            });
            let old = registry.catalog.replace(slot.clone());
            Ok((slot, old))
        })?;
        Ok(slot)
    }

    fn labels(&self) -> &HashMap<String, String> {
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
                names: names.unwrap_or_default(),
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

    fn build(&self, store: &PrototypeStore) -> CatalogIndex {
        let locale = self.labels();
        CatalogIndex {
            context_id: self.id.clone(),
            qualities: store.quality_order().to_vec(),
            names: auxiliary_names(locale),
            entries: catalog_index_from_store(store, locale),
        }
    }
}

pub(super) async fn desktop(state: &AppState, context_id: &str) -> Result<CatalogIndex, String> {
    if context_id.is_empty() {
        return Ok(CatalogIndex::default());
    }
    let store = context_store_arc(state, context_id).await?;
    let slot = Slot::for_store(state, context_id, &store)?;
    let worker = slot.clone();
    let index = tokio::task::spawn_blocking(move || worker.build(&store))
        .await
        .map_err(|error| error.to_string())?;
    slot.check(state)?;
    Ok(index)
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
