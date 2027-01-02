//! Trusted native import passes. They share application ordering, not the
//! solve loop. A pass only receives a builder for the unpublished catalog.
pub mod processes;
pub mod prototype;
pub const ID: &str = "factorio";

use ecs_app::{Slot, Slots, order::Node};
use metatorio_data::store::{Annotation, CatalogBuilder, PrototypeCatalog, PrototypeStore};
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
struct Installed(Weak<Pipeline>);
impl Annotation for Installed {}

#[derive(Default)]
struct Pipeline {
    passes: Vec<NamedPass>,
    // Workspaces also host other games. Fail on import or reuse, not at startup.
    load_error: Option<String>,
    // None is exactly the native composition, shared with detached core
    // readers. Some([]) is an explicit installation without these modes.
    processes: Option<Vec<processes::Registration>>,
}

#[derive(Clone, Default)]
pub struct CatalogPasses(Arc<Pipeline>);

impl std::fmt::Debug for CatalogPasses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.passes.iter().map(|(id, _)| id))
            .entries(self.0.processes.iter().flatten().map(|p| p.0.id()))
            .finish()
    }
}

impl CatalogPasses {
    pub fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Forward only catalog contributions while a host combines plugin slots.
    /// Family registrations stay private to the catalog that consumes them.
    pub fn transfer(from: &mut Slots<'_>, to: &mut Slots<'_>) -> Result<(), String> {
        for pass in from.take::<dyn CatalogPass>() {
            to.provide::<dyn CatalogPass>(pass)?;
        }
        for producer in from.take::<processes::Registration>() {
            to.provide::<processes::Registration>(producer)?;
        }
        Ok(())
    }

    pub fn assemble(games: &metatorio_games::Games, slots: &mut Slots<'_>) -> Result<Self, String> {
        let passes = slots
            .take_ordered_with_ids::<dyn CatalogPass>()
            .map_err(|e| e.to_string())?;
        let selected = slots.take::<processes::Registration>();
        let standard = processes::is_standard(&selected, None);
        Ok(Self(Arc::new(Pipeline {
            passes,
            processes: (!standard).then_some(selected),
            load_error: processes::load_error(games),
        })))
    }

    fn check_installation(&self) -> Result<(), String> {
        match &self.0.load_error {
            Some(reason) => Err(reason.clone()),
            None => Ok(()),
        }
    }

    /// Supply this callback to PrototypeStore::load_with or
    /// profile::prepare_with. A failed pass discards the whole draft.
    pub fn attach(&self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
        self.check_installation()?;
        for (id, pass) in &self.0.passes {
            pass.attach(builder).map_err(|e| format!("{id}: {e}"))?;
        }
        processes::freeze(self.0.processes.as_deref(), builder)?;
        if !self.0.passes.is_empty() || self.0.processes.is_some() {
            builder.attach_resource(Installed(Arc::downgrade(&self.0)))?;
        }
        Ok(())
    }

    pub fn check_context(&self, id: &str, catalog: &PrototypeStore) -> Result<(), String> {
        self.check(catalog).map_err(|e| format!("上下文 {id}：{e}"))
    }

    /// Validate an already loaded catalog at the installation boundary.
    /// Detached analysis runs can also check a store without mounting it.
    pub fn check(&self, catalog: &PrototypeStore) -> Result<(), String> {
        self.check_installation()?;
        if catalog
            .resource::<Installed>()
            .is_some_and(|r| r.0.ptr_eq(&Arc::downgrade(&self.0)))
        {
            return Ok(());
        }
        // A disabled provider must not leave behind inventory coordinates,
        // even when it contributes no production modes.
        let changed = match (
            &self.0.processes,
            catalog.resource::<metatorio_core::Processes>(),
        ) {
            (None, None) => false,
            (Some(providers), None) if processes::is_standard(providers, Some(catalog)) => false,
            (Some(providers), _) if providers.is_empty() => {
                !metatorio_core::Processes::active(catalog).is_empty()
            }
            _ => true,
        };
        if changed {
            return Err(
                "生产方式与当前插件组不匹配，请用同一组 CatalogPasses::attach 重新加载".into(),
            );
        }
        for (id, pass) in &self.0.passes {
            if !pass.accepts_preloaded(catalog) {
                return Err(format!(
                    "原型目录缺少当前插件组的 {id}，请用同一组 CatalogPasses::attach 重新加载"
                ));
            }
        }
        Ok(())
    }
}

pub mod preset;
