//! One typed-to-erased adapter at the import boundary. The default assembly
//! is also used by detached physical readers. No author code in a catalog.
use super::{
    Facet, Inventory, Mechanism, Physical, Process, ProcessKey, Processes, Support, offshore,
};
use crate::{AIndexMap, DualVar, Flow};
use metatorio_data::store::PrototypeCatalog;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::{Arc, LazyLock};

/// A batch compiler (e.g. Lua) supplies every physical mode in one call.
/// Author data and the interpreter do not become part of a saved key.
pub struct Declaration<P = Process> {
    pub id: String,
    pub title: String,
    pub facets: Vec<Facet>,
    pub process: P,
}

/// One compiler result, frozen atomically. A family can return just its
/// declarations or just its inventory when it has only one of the two.
pub struct Manifest<P = Process> {
    pub inventory: Inventory,
    pub modes: Vec<Declaration<P>>,
}

impl<P> From<Vec<Declaration<P>>> for Manifest<P> {
    fn from(modes: Vec<Declaration<P>>) -> Self {
        Self {
            inventory: Inventory::default(),
            modes,
        }
    }
}

impl From<Inventory> for Manifest {
    fn from(inventory: Inventory) -> Self {
        Self {
            inventory,
            modes: Vec::new(),
        }
    }
}

type Compile = dyn Fn(&mut Import<'_>) -> Result<(), String> + Send + Sync;

struct Vocabulary {
    label: String,
    values: HashMap<String, Arc<Facet>>,
}

const MAX_SHARED_NETS: usize = 1024;

/// Share only the ordered net vector. Gross returns, handling and all
/// eligibility data stay on the individual choice. A collision or a full
/// table can only forgo sharing. IndexMap equality alone ignores order.
fn share_net(cache: &mut AIndexMap<u64, Arc<Flow>>, net: &mut Arc<Flow>) {
    fn entries(flow: &Flow) -> impl Iterator<Item = (&DualVar, u64)> {
        flow.iter().map(|(key, rate)| (key, rate.to_bits()))
    }
    let mut hash = cache.hasher().build_hasher();
    for entry in entries(net) {
        entry.hash(&mut hash);
    }
    let fingerprint = hash.finish();
    if let Some(shared) = cache.get(&fingerprint) {
        if entries(shared).eq(entries(net)) {
            *net = Arc::clone(shared);
        }
    } else if cache.len() < MAX_SHARED_NETS {
        cache.insert(fingerprint, Arc::clone(net));
    }
}

/// Temporary validation state shared by typed and compiled providers.
/// It is scoped to one family import and dropped before solver construction.
struct Import<'a> {
    family: &'a Family,
    catalog: &'a PrototypeCatalog,
    output: &'a mut Processes,
    check: &'a dyn Fn() -> Result<(), String>,
    facets: AIndexMap<String, Vocabulary>,
    nets: AIndexMap<u64, Arc<Flow>>,
}

impl Import<'_> {
    fn inventory(&mut self, inventory: Inventory) -> Result<(), String> {
        for site in inventory.sites {
            (self.check)()?;
            self.output.sites.insert(site);
        }
        for value in inventory.dimensions {
            (self.check)()?;
            value.check()?;
            self.output.dimensions.insert(value);
        }
        Ok(())
    }

    /// The validation table owns the first spelling of each (key, value).
    /// Unsupported choices must agree too, even though they retain no facets.
    fn freeze_facets(
        &mut self,
        key: &ProcessKey,
        facets: Vec<Facet>,
    ) -> Result<Vec<Arc<Facet>>, String> {
        let mut ordered = Vec::with_capacity(facets.len());
        let mut seen = HashSet::with_capacity(facets.len());
        for f in facets {
            for s in [&f.key, &f.label, &f.value, &f.text] {
                if s.is_empty() || s.trim() != s || s.contains(char::is_control) {
                    return Err(format!("生产方式 {key} 的选择项标识或名称无效"));
                }
            }
            // A stable slot tracks duplicate keys without borrowing an
            // author's strings after they have moved into the vocabulary.
            let slot = self.facets.get_index_of(&f.key).unwrap_or_else(|| {
                self.facets
                    .insert_full(
                        f.key.clone(),
                        Vocabulary {
                            label: f.label.clone(),
                            values: HashMap::new(),
                        },
                    )
                    .0
            });
            if !seen.insert(slot) {
                return Err(format!("生产方式 {key} 有重复选择项 {}", f.key));
            }
            let vocab = &mut self.facets[slot];
            let known = vocab.values.get(&f.value);
            if vocab.label != f.label || known.is_some_and(|entry| entry.text != f.text) {
                return Err(format!("生产方式 {key} 的选择项 {} 名称不一致", f.key));
            }
            ordered.push(match known {
                Some(entry) => Arc::clone(entry),
                None => {
                    let entry = Arc::new(f);
                    vocab.values.insert(entry.value.clone(), Arc::clone(&entry));
                    entry
                }
            });
        }
        Ok(ordered)
    }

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
        let facets = self.freeze_facets(&key, facets)?;
        let mut mode = expand(self.catalog)
            .and_then(|declaration| declaration.freeze(self.catalog))
            .map_err(|e| format!("生产方式 {key}：{e}"))?;
        if let Support::Ready(point) = &mut mode {
            share_net(&mut self.nets, &mut point.net);
        }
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
                import.inventory(family.inventory(import.catalog)?)?;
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

    pub fn compiled<P: Physical, Batch: Into<Manifest<P>>>(
        id: impl Into<String>,
        revision: u32,
        label: impl Into<String>,
        description: impl Into<String>,
        compile: impl Fn(&PrototypeCatalog) -> Result<Batch, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            revision,
            label: label.into(),
            description: description.into(),
            compile: Box::new(move |import| {
                let manifest = compile(import.catalog)?.into();
                import.inventory(manifest.inventory)?;
                for Declaration {
                    id,
                    title,
                    facets,
                    process,
                } in manifest.modes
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
            facets: AIndexMap::default(),
            nets: AIndexMap::default(),
        })
        .map_err(|e| format!("{}：{e}", self.id))?;
        Ok(output)
    }
}

/// A raw catalog has the stock composition. Pointer identity proves that
/// these *exact* definitions (in order) were selected. ID, revision and
/// implementation type alone cannot identify an author's configuration.
pub fn standard() -> &'static [Arc<Family>] {
    static VANILLA: LazyLock<[Arc<Family>; 2]> = LazyLock::new(|| {
        [
            Arc::new(Family::new(
                offshore::ID,
                offshore::REVISION,
                "地格抽取",
                "按实际地格、海上泵和品质计算产量与供能",
                offshore::Pumps,
            )),
            Arc::new(super::route::family()),
        ]
    });
    &*VANILLA
}

#[test]
fn shared_nets_preserve_port_order_and_rate_bits_with_bounded_storage() {
    let mut cache = AIndexMap::default();
    let mut freeze = |rate: f64, reverse: bool| {
        let mut flow = Flow::default();
        flow.insert(DualVar::item("plate".into()), rate);
        flow.insert(DualVar::electricity(), -100.);
        if reverse {
            flow.reverse();
        }
        let mut net = Arc::new(flow);
        share_net(&mut cache, &mut net);
        net
    };
    let first = freeze(1., false);
    assert!(Arc::ptr_eq(&first, &freeze(1., false)));
    assert_eq!(freeze(1., true).first().unwrap().0, &DualVar::electricity());
    assert_eq!(freeze(1. + f64::EPSILON, false)[0], 1. + f64::EPSILON);
    for n in 2..MAX_SHARED_NETS + 16 {
        assert_eq!(freeze(n as f64, false)[0], n as f64);
    }
    assert!(cache.len() <= MAX_SHARED_NETS);
}
