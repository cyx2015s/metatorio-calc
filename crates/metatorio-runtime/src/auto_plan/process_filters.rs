//! A restriction applies to generated operating points only. Its input is the
//! author's exact vocabulary behind ProcessMenu, including constant facets
//! hidden by that presentation. Never persist or infer a catalog row number.
use crate::{ProcessFilter, RuntimeError};
use metatorio_core::{ProcessKey, Processes, process::FrozenProcess};
use metatorio_data::store::PrototypeStore;
use std::{collections::BTreeMap, sync::Arc};

impl ProcessFilter {
    fn matches(&self, mode: &FrozenProcess) -> bool {
        self.facets.iter().all(|(key, value)| {
            mode.facets()
                .iter()
                .any(|f| f.key == *key && f.value == *value)
        })
    }
}

/// Validate once per detached search, before ranking, thermal discovery
/// or any site-specific pruning. Store only references to the restrictions,
/// independent of the number of installed operating points.
#[derive(Clone, Default)]
pub(crate) struct Selection<'a>(Option<Arc<BTreeMap<&'a str, &'a ProcessFilter>>>);

impl<'a> Selection<'a> {
    pub(crate) fn checked(
        store: &PrototypeStore,
        filters: impl IntoIterator<Item = &'a ProcessFilter>,
    ) -> Result<Self, RuntimeError> {
        let mut by_source = BTreeMap::new();
        for filter in filters {
            if filter.facets.is_empty()
                || by_source.insert(filter.provider.as_str(), filter).is_some()
            {
                return Err(RuntimeError::InvalidValue(format!(
                    "工作点限制 {} 的维度为空或来源重复",
                    filter.provider
                )));
            }
        }
        if by_source.is_empty() {
            return Ok(Self::default());
        }
        // A source can disappear, change revision, or cease to publish a
        // particular combination when the prototype catalog changes. A
        // matching label, device or independent match per axis proves nothing.
        let mut missing = by_source.clone();
        for (key, mode) in Processes::modes(store) {
            crate::solve::check_solve_cancelled()?;
            let Some(filter) = by_source.get(key.provider.as_str()) else {
                continue;
            };
            if filter.revision != key.revision {
                return Err(RuntimeError::InvalidValue(format!(
                    "工作点限制 {}@{} 与当前版本 {} 不兼容，请重新选择或清除该限制",
                    filter.provider, filter.revision, key.revision
                )));
            }
            if missing.contains_key(key.provider.as_str()) && filter.matches(mode) {
                missing.remove(key.provider.as_str());
            }
        }
        if let Some(filter) = missing.values().next() {
            return Err(RuntimeError::InvalidValue(format!(
                "工作点限制 {}@{} 在当前目录没有符合全部条件的组合 {:?}，请核对扩展或清除该限制",
                filter.provider, filter.revision, filter.facets
            )));
        }
        Ok(Self(Some(Arc::new(by_source))))
    }

    pub(super) fn allows(&self, key: &ProcessKey, mode: &FrozenProcess) -> bool {
        self.0
            .as_ref()
            .and_then(|rules| rules.get(key.provider.as_str()))
            .is_none_or(|filter| filter.revision == key.revision && filter.matches(mode))
    }
}
