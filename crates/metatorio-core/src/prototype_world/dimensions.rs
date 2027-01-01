//! Physical state and independent accounting dimensions.
//!
//! A flow already identifies a role on a subject at an exact state. A
//! dimension tells us *where* to settle that state. We only compile tuples
//! actually requested by an expansion. There is no per-role list of axes.
mod declared;
use super::PrototypeWorld;
use crate::{AIndexMap, DualVar, FlowId};
pub use declared::{DimensionValue, Dimensions};
use metatorio_ecs::Entity;
use metatorio_sparse::AIndexSet;
use std::{
    any::TypeId,
    hash::Hash,
    num::NonZeroU32,
    sync::atomic::{AtomicU32, Ordering},
};

/// The value lives on an entity in the prototype branch. Different
/// component types define independent dimensions, even with identical keys.
/// Implement on an extension's own small, immutable identifier type.
pub trait Dimension: Clone + Eq + Hash + Send + Sync + 'static {}

#[derive(Clone)]
struct Members<D>(AIndexMap<D, Entity>);

/// A typed relation to one value, for use in a sparse coordinate tuple.
/// Its subject must still exist in the branch compiling that tuple.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Axis {
    kind: TypeId,
    declaration: Option<Entity>,
    subject: Entity,
}
impl Axis {
    pub(crate) fn of<T: 'static>(subject: Entity) -> Self {
        Self {
            kind: TypeId::of::<T>(),
            declaration: None,
            subject,
        }
    }
    pub fn subject(self) -> Entity {
        self.subject
    }
}

impl PrototypeWorld {
    pub fn axis<D: Dimension>(&mut self, value: D) -> Axis {
        let (id, _) = self.member(&value);
        Axis::of::<D>(id)
    }

    /// Only the typed registry may install immutable member values.
    /// Factorio sites additionally attach environment relationships.
    pub(crate) fn member<D: Clone + Eq + Hash + Send + Sync + 'static>(
        &mut self,
        value: &D,
    ) -> (Entity, bool) {
        let owner = self.services();
        let w = self.world_mut();
        if let Some(reg) = w.get::<Members<D>>(owner) {
            if let Some(&id) = reg.0.get(value) {
                return (id, false);
            }
        } else {
            w.insert(owner, Members::<D>(Default::default()));
        }
        let id = w.spawn();
        w.insert(id, value.clone());
        w.get_mut::<Members<D>>(owner)
            .unwrap()
            .0
            .insert(value.clone(), id);
        (id, true)
    }
}

/// An opaque identifier local to one compilation. Even two expansions
/// built on the same World snapshot can assign different meanings to row 0.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
struct Compilation(NonZeroU32);
impl Compilation {
    fn fresh() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("exhausted balance compilation identifiers");
        Self(NonZeroU32::new(n + 1).unwrap())
    }
}

/// A compact key for sparse coefficients. Never persist it or confuse
/// it with a live World entity. Read the attributes via `Balances::get`.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub struct Stock {
    owner: Compilation,
    slot: u32,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
struct Coordinate {
    state: u32,
    domain: u32,
}

/// Intern physical states and observed dimension sets independently. One
/// grade in 100 networks costs one port and 100 contexts. A second grade
/// used in one network adds one port and only one pair of integers.
#[derive(Debug)]
pub struct Balances {
    compilation: Compilation,
    world: PrototypeWorld,
    states: AIndexMap<DualVar, FlowId>,
    domains: AIndexMap<Box<[Axis]>, Dimensions>,
    coordinates: AIndexSet<Coordinate>,
}

impl Balances {
    pub fn new(world: PrototypeWorld) -> Self {
        Self {
            compilation: Compilation::fresh(),
            coordinates: Default::default(),
            world,
            states: Default::default(),
            domains: Default::default(),
        }
    }
    pub fn world(&self) -> &PrototypeWorld {
        &self.world
    }
    pub fn site(&mut self, location: &crate::Location) -> Result<Domain, String> {
        let site = self.world.bind_site(location)?;
        self.domain([site.axis()])
    }

    fn state(&mut self, flow: &DualVar) -> Result<u32, String> {
        let i = match self.states.get_index_of(flow) {
            Some(i) => i,
            None => {
                let key = self.world.bind(flow)?;
                self.states.insert_full(flow.clone(), key).0
            }
        };
        u32::try_from(i).map_err(|_| "物理状态超过索引上限".into())
    }
    pub fn bind(&mut self, flow: &DualVar) -> Result<FlowId, String> {
        let i = self.state(flow)?;
        Ok(self.states[i as usize])
    }

    /// Resolve the domain once per activity (or per end of a transfer).
    /// Axis order never carries meaning. Supplying two assignments on
    /// the same dimension is an error, even if they contain equal values.
    pub fn domain<const N: usize>(&mut self, mut axes: [Axis; N]) -> Result<Domain, String> {
        self.intern(&mut axes, Dimensions::empty())
    }

    /// Script-defined axes share a Rust value type. Their versioned
    /// declarations, interned once in the World, differentiate the axes.
    pub fn address(
        &mut self,
        site: Option<&crate::Location>,
        values: &Dimensions,
    ) -> Result<Domain, String> {
        if values.is_empty() {
            return match site {
                Some(loc) => self.site(loc),
                None => self.domain([]),
            };
        }
        #[derive(Debug, Clone, Eq, PartialEq, Hash)]
        struct AxisName(crate::ResourceId);
        let mut axes = Vec::with_capacity(values.iter().len() + usize::from(site.is_some()));
        if let Some(site) = site {
            axes.push(self.world.bind_site(site)?.axis());
        }
        for value in values.iter() {
            let (definition, _) = self.world.member(&AxisName(value.axis.clone()));
            let (subject, _) = self.world.member(value);
            axes.push(Axis {
                kind: TypeId::of::<DimensionValue>(),
                declaration: Some(definition),
                subject,
            });
        }
        self.intern(&mut axes, values)
    }

    fn intern(&mut self, axes: &mut [Axis], values: &Dimensions) -> Result<Domain, String> {
        axes.sort_unstable_by_key(|a| (a.kind, a.declaration));
        if axes
            .windows(2)
            .any(|w| w[0].kind == w[1].kind && w[0].declaration == w[1].declaration)
        {
            return Err("同一个结算维度出现多次".into());
        }
        let i = if let Some(i) = self.domains.get_index_of(&*axes) {
            i
        } else {
            if axes.iter().any(|a| !self.world.world().contains(a.subject)) {
                return Err("结算维度不属于当前原型世界".into());
            }
            self.domains
                .insert_full(Box::from(&*axes), values.clone())
                .0
        };
        Ok(Domain {
            slot: u32::try_from(i).map_err(|_| "结算维度组合超过索引上限")?,
            owner: self.compilation,
        })
    }

    /// Bind the declared physical state and the complete set of axes together.
    /// A compiler can share this identity across successively admitted columns.
    pub fn bind_resource(&mut self, key: &crate::Resource) -> Result<Stock, String> {
        let domain = self.address(key.location.as_ref(), &key.dimensions)?;
        self.stock(&key.flow, domain)
    }

    pub fn stock(&mut self, flow: &DualVar, domain: Domain) -> Result<Stock, String> {
        if domain.owner != self.compilation {
            return Err("结算维度超出范围".into());
        }
        let coordinate = Coordinate {
            state: self.state(flow)?,
            domain: domain.slot,
        };
        let i = self.coordinates.insert_full(coordinate).0;
        Ok(Stock {
            owner: self.compilation,
            slot: u32::try_from(i).map_err(|_| "结算行超过索引上限")?,
        })
    }

    /// Labels and ECS identities are read only on demand, never carried
    /// by solver coefficients. Return no value for a foreign matrix key.
    pub fn get(&self, stock: Stock) -> Option<Balance<'_>> {
        if stock.owner != self.compilation {
            return None;
        }
        let pair = self.coordinates[stock.slot as usize];
        let (flow, port) = self.states.get_index(pair.state as usize).unwrap();
        let (axes, dimensions) = self.domains.get_index(pair.domain as usize).unwrap();
        Some(Balance {
            world: &self.world,
            flow,
            port: *port,
            domain: Domain {
                owner: self.compilation,
                slot: pair.domain,
            },
            axes,
            dimensions,
        })
    }

    pub fn len(&self) -> usize {
        self.coordinates.len()
    }
    pub fn is_empty(&self) -> bool {
        self.coordinates.is_empty()
    }
}

#[derive(Clone, Copy)]
pub struct Balance<'a> {
    world: &'a PrototypeWorld,
    pub flow: &'a DualVar,
    pub port: FlowId,
    pub domain: Domain,
    axes: &'a [Axis],
    pub dimensions: &'a Dimensions,
}
impl<'a> Balance<'a> {
    pub fn subject<D: 'static>(&self) -> Option<Entity> {
        let axes = self.axes;
        let i = axes
            .binary_search_by_key(&TypeId::of::<D>(), |a| a.kind)
            .ok()?;
        Some(axes[i].subject)
    }
    pub fn dimension<D: Send + Sync + 'static>(&self) -> Option<&'a D> {
        self.world.world().get(self.subject::<D>()?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Domain {
    slot: u32,
    owner: Compilation,
}
