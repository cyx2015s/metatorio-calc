//! Sparse indexed data used by optional optimization algorithms.
use std::{fmt::Debug, hash::Hash};

use indexmap::{IndexMap, IndexSet};

pub type AIndexMap<K, V> = IndexMap<K, V, ahash::RandomState>;
pub type AIndexSet<K> = IndexSet<K, ahash::RandomState>;

/// Sparse vector in a caller-defined coordinate system.
pub type Sparse<I> = AIndexMap<I, f64>;

pub trait IndexKey: Debug + Clone + Eq + Hash + Send + Sync + 'static {}
impl<T> IndexKey for T where T: Debug + Clone + Eq + Hash + Send + Sync + 'static {}
