use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// A fuel port has one key for the full set of category IDs. Order and
/// repetition carry no meaning. IDs themselves remain opaque, including
/// spelling and case. Cloned flow keys share the immutable names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, schemars::JsonSchema)]
#[schemars(transparent)]
pub struct FuelCategories(Arc<[String]>);

impl From<Vec<String>> for FuelCategories {
    fn from(mut names: Vec<String>) -> Self {
        names.sort_unstable();
        names.dedup();
        Self(names.into())
    }
}

impl From<&[String]> for FuelCategories {
    fn from(names: &[String]) -> Self {
        // Most prototype lists are singletons. Copy them directly into the
        // shared slice without allocating a temporary vector per expansion.
        if names.windows(2).all(|p| p[0] < p[1]) {
            Self(names.into())
        } else {
            names.to_vec().into()
        }
    }
}

impl<const N: usize> From<[&str; N]> for FuelCategories {
    fn from(names: [&str; N]) -> Self {
        names
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
            .into()
    }
}

impl std::ops::Deref for FuelCategories {
    type Target = [String];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<'a> IntoIterator for &'a FuelCategories {
    type Item = &'a String;
    type IntoIter = std::slice::Iter<'a, String>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl Serialize for FuelCategories {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FuelCategories {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        Vec::<String>::deserialize(de).map(Self::from)
    }
}

#[cfg(feature = "specta")]
impl specta::Type for FuelCategories {
    fn definition(types: &mut specta::Types) -> specta::datatype::DataType {
        Vec::<String>::definition(types)
    }
}

impl FuelCategories {
    /// Explicit selections borrow the raw prototype lists. Automatic
    /// conversion borrows the normalized keys. Neither needs a new set.
    pub(crate) fn check_burner<T: PartialEq>(
        fuels: &[T],
        spent: bool,
        accepts: &[T],
        slot: bool,
    ) -> Result<(), &'static str> {
        if !fuels.iter().any(|name| accepts.contains(name)) {
            return Err("燃料类别与燃烧室不匹配");
        }
        if spent && !slot {
            return Err("设备没有燃尽产物槽");
        }
        Ok(())
    }
}
