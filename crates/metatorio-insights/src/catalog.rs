//! Trusted native import passes. They share application ordering, not the
//! solve loop. A pass only receives a builder for the unpublished catalog.
use ecs_app::{Slot, Slots, order::Node};
use metatorio_data::store::CatalogBuilder;
use std::sync::Arc;

pub trait CatalogPass: Send + Sync + 'static {
    fn attach(&self, catalog: &mut CatalogBuilder<'_>) -> Result<(), String>;
}

impl Slot for dyn CatalogPass {
    type Item = Node<Box<Self>>;
}

type NamedPass = (&'static str, Box<dyn CatalogPass>);

#[derive(Clone, Default)]
pub struct CatalogPasses(Arc<[NamedPass]>);

impl CatalogPasses {
    pub fn assemble(slots: &mut Slots<'_>) -> Result<Self, String> {
        let passes = slots
            .take_ordered_with_ids::<dyn CatalogPass>()
            .map_err(|e| e.to_string())?;
        Ok(Self(passes.into()))
    }

    /// Supply this callback to PrototypeStore::load_with or
    /// profile::prepare_with. A failed pass discards the whole draft.
    pub fn attach(&self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
        for (id, pass) in self.0.iter() {
            pass.attach(builder).map_err(|e| format!("{id}: {e}"))?;
        }
        Ok(())
    }
}
