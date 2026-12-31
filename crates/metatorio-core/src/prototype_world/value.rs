//! Structural equality for typed component values across independently
//! compiled families. Type and value both participate. No pointers, registry
//! slots or process type IDs are serialized.
use std::{
    any::Any,
    fmt::Debug,
    hash::{Hash, Hasher},
    sync::Arc,
};

pub(crate) trait Structural: Any + Debug + Send + Sync {
    fn as_any(&self) -> &dyn Any;
    fn same_value(&self, other: &dyn Any) -> bool;
    fn hash_value(&self, state: &mut dyn Hasher);
}

impl<T: Any + Debug + Eq + Hash + Send + Sync> Structural for T {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn same_value(&self, other: &dyn Any) -> bool {
        other.downcast_ref() == Some(self)
    }
    fn hash_value(&self, mut state: &mut dyn Hasher) {
        self.type_id().hash(&mut state);
        self.hash(&mut state);
    }
}

#[derive(Debug)]
pub(crate) struct Value<T: Structural + ?Sized = dyn Structural>(pub Arc<T>);
impl<T: Structural + ?Sized> Clone for Value<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T: Structural + ?Sized> PartialEq for Value<T> {
    fn eq(&self, rhs: &Self) -> bool {
        self.0.as_ref().same_value(rhs.0.as_ref().as_any())
    }
}
impl<T: Structural + ?Sized> Eq for Value<T> {}
impl<T: Structural + ?Sized> Hash for Value<T> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.0.as_ref().hash_value(h)
    }
}
impl<T: Structural + ?Sized> Value<T> {
    pub fn get_ref(&self) -> &T {
        self.0.as_ref()
    }
    pub fn get<C: 'static>(&self) -> Option<&C> {
        self.0.as_ref().as_any().downcast_ref()
    }
}
