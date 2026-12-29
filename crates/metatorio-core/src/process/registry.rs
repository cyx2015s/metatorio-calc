//! One typed-to-erased adapter at the import boundary. The default assembly
//! is also used by detached physical readers. No author code in a catalog.
use super::{Mechanism, Processes, offshore};
use metatorio_data::store::PrototypeCatalog;
use std::sync::{Arc, LazyLock};

type Compile = dyn Fn(&PrototypeCatalog, &mut Processes, &dyn Fn() -> Result<(), String>) -> Result<(), String>
    + Send
    + Sync;

pub struct Family {
    id: String,
    revision: u32,
    pub label: String,
    pub description: String,
    compile: Box<Compile>,
}

impl Family {
    pub fn new<M: Mechanism>(
        id: impl Into<String>,
        revision: u32,
        label: impl Into<String>,
        description: impl Into<String>,
        family: M,
    ) -> Self {
        let id = id.into();
        let name = id.clone();
        Self {
            id,
            revision,
            label: label.into(),
            description: description.into(),
            compile: Box::new(move |catalog, output, check| {
                output.bind(catalog, &name, revision, &family, check)
            }),
        }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn revision(&self) -> u32 {
        self.revision
    }
    pub fn bind(
        &self,
        catalog: &PrototypeCatalog,
        output: &mut Processes,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        (self.compile)(catalog, output, &check).map_err(|e| format!("{}：{e}", self.id))
    }
}

/// A raw catalog has the stock composition. Pointer identity proves that
/// these *exact* definitions (in order) were selected. ID, revision and
/// implementation type alone cannot identify an author's configuration.
pub fn standard() -> &'static [Arc<Family>] {
    static VANILLA: LazyLock<[Arc<Family>; 1]> = LazyLock::new(|| {
        [Arc::new(Family::new(
            offshore::ID,
            offshore::REVISION,
            "地格抽取",
            "按实际地格、海上泵和品质计算产量与供能",
            offshore::Pumps,
        ))]
    });
    &*VANILLA
}
