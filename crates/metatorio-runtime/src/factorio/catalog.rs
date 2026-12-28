//! Trusted native import passes. They share application ordering, not the
//! solve loop. A pass only receives a builder for the unpublished catalog.
use ecs_app::{Slot, Slots, order::Node};
use metatorio_data::store::{Annotation, CatalogBuilder, PrototypeCatalog};
use std::sync::{Arc, Weak};

pub trait CatalogPass: Send + Sync + 'static {
    fn attach(&self, catalog: &mut CatalogBuilder<'_>) -> Result<(), String>;

    /// May a *different installation* reuse this finished catalog? Default
    /// to no. A stateless pass can check its own typed, versioned receipt.
    /// A configured pass must also account for its settings and inputs.
    fn accepts_preloaded(&self, _catalog: &PrototypeCatalog) -> bool {
        false
    }
}

impl Slot for dyn CatalogPass {
    type Item = Node<Box<Self>>;
}

type NamedPass = (&'static str, Box<dyn CatalogPass>);

// A weak identity survives address reuse without keeping plugins or
// captured host services alive. An ID or even a Rust type can be shared
// by installations with different configuration.
struct Installed(Weak<[NamedPass]>);
impl Annotation for Installed {}

#[derive(Clone, Default)]
pub struct CatalogPasses(Arc<[NamedPass]>);

impl CatalogPasses {
    /// A workspace may also install its own passes. Forward the declarations
    /// without sorting yet so ordering constraints work across plugins. Only
    /// the native catalog slot belongs to a Factorio document import.
    pub fn contribute(games: &metatorio_games::Games, host: &mut Slots<'_>) -> Result<(), String> {
        games.prepare::<super::Project>(|imports| {
            for node in imports.take::<dyn CatalogPass>() {
                host.provide::<dyn CatalogPass>(node)?;
            }
            Ok(())
        })
    }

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
        if !self.0.is_empty() {
            builder.attach_resource(Installed(Arc::downgrade(&self.0)))?;
        }
        Ok(())
    }

    /// Verify the pass group once at the embedding boundary. A detached
    /// analysis run can arrive without ever passing through that boundary.
    pub fn check(&self, catalog: &PrototypeCatalog) -> Result<(), String> {
        if catalog
            .resource::<Installed>()
            .is_some_and(|r| r.0.ptr_eq(&Arc::downgrade(&self.0)))
        {
            return Ok(());
        }
        for (id, pass) in self.0.iter() {
            if !pass.accepts_preloaded(catalog) {
                return Err(format!(
                    "原型目录缺少当前插件组的 {id}，请用同一组 CatalogPasses::attach 重新加载"
                ));
            }
        }
        Ok(())
    }
}
