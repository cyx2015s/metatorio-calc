//! Resolve author rules once against the same catalog used by both editors.
//! Only generated points are filtered. Existing rows, including disabled
//! choices, retain their identities and independent exclusion policies.
use crate::{
    ProcessFilter, RuntimeError,
    factorio::processes::{ProcessCatalog, ResolvedFilter},
};
use bit_set::BitSet;
use metatorio_core::{ProcessKey, Processes, process::FrozenProcess};
use metatorio_data::store::PrototypeStore;
use std::{collections::BTreeMap, sync::Arc};

/// The installed providers may have changed since the file was saved.
/// Individual parameters are insufficient without at least one whole point.
pub(crate) fn resolve<'s, 'f>(
    store: &'s PrototypeStore,
    filters: impl IntoIterator<Item = &'f ProcessFilter>,
) -> Result<BTreeMap<usize, ResolvedFilter<'s>>, RuntimeError> {
    let mut selected = BTreeMap::new();
    for filter in filters {
        crate::solve::check_solve_cancelled()?;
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

/// No index or mask in the unrestricted case. Otherwise all sites and
/// thermal passes borrow one bit per installed point in original order.
#[derive(Clone, Default)]
pub(crate) struct Selection<'a>(Option<(&'a Processes, Arc<BitSet>)>);

impl<'a> Selection<'a> {
    pub(crate) fn checked(
        store: &'a PrototypeStore,
        filters: &[ProcessFilter],
    ) -> Result<Self, RuntimeError> {
        if filters.is_empty() {
            return Ok(Self::default());
        }
        let mut selected = resolve(store, filters)?;
        let mut keep = BitSet::with_capacity(Processes::modes(store).len());
        for (index, source) in store
            .projection::<ProcessCatalog>()
            .sources
            .iter()
            .enumerate()
        {
            let mut include = |i| -> Result<(), RuntimeError> {
                crate::solve::check_solve_cancelled()?;
                keep.insert(i);
                Ok(())
            };
            if let Some(mut rule) = selected.remove(&index) {
                rule.rows.try_for_each(&mut include)?;
            } else {
                source.rows.iter().copied().try_for_each(&mut include)?;
            }
        }
        Ok(Self(Some((Processes::active(store), Arc::new(keep)))))
    }

    /// Deferred pricing borrows modes for the life of the store, beyond the
    /// temporary selection. Offsets can only be rebound to their exact index.
    fn bind_mask<'s>(
        &self,
        store: &'s PrototypeStore,
    ) -> Result<Option<(&'s Processes, &BitSet)>, String> {
        let Some((installation, mask)) = &self.0 else {
            return Ok(None);
        };
        let modes = Processes::active(store);
        if !std::ptr::eq(*installation, modes) {
            return Err("工作点限制与当前原型目录不匹配".into());
        }
        Ok(Some((modes, mask)))
    }

    pub(super) fn modes<'b, 's: 'b>(
        &'b self,
        store: &'s PrototypeStore,
    ) -> Result<impl Iterator<Item = (&'s ProcessKey, &'s FrozenProcess)> + 'b, String> {
        let bound = self.bind_mask(store)?;
        let all = bound.is_none().then(|| Processes::modes(store));
        let selected = bound.into_iter().flat_map(|(modes, mask)| {
            mask.iter()
                .map(move |i| modes.at(i).expect("bound process index"))
        });
        Ok(all.into_iter().flatten().chain(selected))
    }

    /// A ranked intake family can probe individual devices in any order.
    pub(super) fn allows(&self, key: &ProcessKey) -> bool {
        self.0
            .as_ref()
            .is_none_or(|(modes, set)| modes.position(key).is_some_and(|i| set.contains(i)))
    }
}
