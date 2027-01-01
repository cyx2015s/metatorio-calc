//! Resolve author rules once against the same catalog used by both editors.
//! Only generated points are filtered. Existing rows, including disabled
//! choices, retain their identities and independent exclusion policies.
use crate::RuntimeError;
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::processes::{ProcessCatalog, ProcessFilter, ResolvedFilter};
use std::collections::BTreeMap;

/// The installed providers may have changed since the file was saved.
/// Individual parameters are insufficient without at least one whole point.
pub fn resolve<'s, 'f>(
    store: &'s PrototypeStore,
    filters: impl IntoIterator<Item = &'f ProcessFilter>,
) -> Result<BTreeMap<usize, ResolvedFilter<'s>>, RuntimeError> {
    let mut selected = BTreeMap::new();
    for filter in filters {
        crate::check_solve_cancelled()?;
        let catalog = store.projection::<ProcessCatalog>();
        let resolved = catalog
            .resolve(filter)
            .map_err(RuntimeError::InvalidValue)?;
        if resolved.rows.clone().next().is_none() {
            return Err(RuntimeError::InvalidValue(format!(
                "工作点限制 {}@{} 在当前目录没有符合全部条件的组合 {:?}，请核对扩展或清除该限制",
                filter.provider, filter.revision, filter.facets
            )));
        }
        if selected.insert(resolved.source, resolved).is_some() {
            return Err(RuntimeError::InvalidValue(format!(
                "工作点限制 {} 来源重复",
                filter.provider
            )));
        }
    }
    Ok(selected)
}
