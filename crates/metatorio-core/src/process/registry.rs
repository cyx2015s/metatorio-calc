//! One typed-to-erased adapter at the import boundary. The default assembly
//! is also used by detached physical readers. No author code in a catalog.
use super::{Facet, Mechanism, Physical, Process, ProcessKey, Processes, offshore};
use metatorio_data::store::PrototypeCatalog;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

/// A batch compiler (e.g. Lua) supplies every physical mode in one call.
/// Author data and the interpreter do not become part of a saved key.
pub struct Declaration<P = Process> {
    pub id: String,
    pub title: String,
    pub facets: Vec<Facet>,
    pub process: P,
}

type Compile = dyn Fn(&mut Import<'_>) -> Result<(), String> + Send + Sync;

struct Vocabulary {
    label: String,
    names: HashMap<String, String>,
}

/// Temporary validation state shared by typed and compiled providers.
/// It is scoped to one family import and dropped before solver construction.
struct Import<'a> {
    family: &'a Family,
    catalog: &'a PrototypeCatalog,
    output: &'a mut Processes,
    check: &'a dyn Fn() -> Result<(), String>,
    facets: HashMap<String, Vocabulary>,
}

impl Import<'_> {
    fn record<C, P>(
        &mut self,
        choice: &C,
        title: Option<String>,
        facets: Vec<Facet>,
        expand: impl FnOnce(&PrototypeCatalog) -> Result<P, String>,
    ) -> Result<(), String>
    where
        C: serde::Serialize + serde::de::DeserializeOwned + PartialEq,
        P: Physical,
    {
        (self.check)()?;
        let key = ProcessKey::new(&self.family.id, self.family.revision, choice)?;
        let title = title.unwrap_or_else(|| key.id.clone());
        if title.trim().is_empty() {
            return Err(format!("生产方式 {key} 缺少名称"));
        }
        let mut seen = HashSet::new();
        for f in &facets {
            for s in [&f.key, &f.label, &f.value, &f.text] {
                if s.is_empty() || s.trim() != s || s.contains(char::is_control) {
                    return Err(format!("生产方式 {key} 的选择项标识或名称无效"));
                }
            }
            if !seen.insert(f.key.as_str()) {
                return Err(format!("生产方式 {key} 有重复选择项 {}", f.key));
            }
            let entries = self
                .facets
                .entry(f.key.clone())
                .or_insert_with(|| Vocabulary {
                    label: f.label.clone(),
                    names: HashMap::new(),
                });
            if entries.label != f.label
                || entries
                    .names
                    .entry(f.value.clone())
                    .or_insert_with(|| f.text.clone())
                    != &f.text
            {
                return Err(format!("生产方式 {key} 的选择项 {} 名称不一致", f.key));
            }
        }
        let mode = expand(self.catalog)
            .and_then(|declaration| declaration.freeze(self.catalog))
            .map_err(|e| format!("生产方式 {key}：{e}"))?;
        self.output.insert(key, title, facets, mode)
    }
}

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
        Self {
            id: id.into(),
            revision,
            label: label.into(),
            description: description.into(),
            compile: Box::new(move |import| {
                for choice in family.generate(import.catalog)? {
                    import.record(
                        &choice,
                        family.title(&choice),
                        family.facets(&choice),
                        |catalog| family.expand(catalog, &choice),
                    )?;
                }
                Ok(())
            }),
        }
    }

    pub fn compiled<P: Physical>(
        id: impl Into<String>,
        revision: u32,
        label: impl Into<String>,
        description: impl Into<String>,
        compile: impl Fn(&PrototypeCatalog) -> Result<Vec<Declaration<P>>, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            revision,
            label: label.into(),
            description: description.into(),
            compile: Box::new(move |import| {
                for Declaration {
                    id,
                    title,
                    facets,
                    process,
                } in compile(import.catalog)?
                {
                    import.record(&id, Some(title), facets, |_| Ok(process))?;
                }
                Ok(())
            }),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn revision(&self) -> u32 {
        self.revision
    }
    /// Keep the unfinished catalog private if even one choice fails.
    pub fn bind(
        &self,
        catalog: &PrototypeCatalog,
        mut output: Processes,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<Processes, String> {
        check()?;
        (self.compile)(&mut Import {
            catalog,
            output: &mut output,
            family: self,
            check: &check,
            facets: HashMap::new(),
        })
        .map_err(|e| format!("{}：{e}", self.id))?;
        Ok(output)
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
