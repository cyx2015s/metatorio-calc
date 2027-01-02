//! Terrain can constrain placement, bind a port, or both. The catalog
//! keeps operating modes and the tile → fluid relation independently.
use super::{FrozenProcess, ProcessKey, Processes};
use crate::{AIndexMap, DualVar, Temperature, dual_var::role};
use metatorio_data::{
    TileComponent,
    store::{Projection, PrototypeCatalog, PrototypeGroup, PrototypeRecord, PrototypeStore},
};

/// Coefficient sources, resolved at catalog import. A machine with a
/// native pump load pays for the whole operating point, including drain.
#[derive(Clone, Copy, Debug)]
pub enum TileOutput {
    /// Absolute fluid units per second.
    Rate(f64),
    /// Yield per unit of achievable pump throughput.
    Pumping(f64),
}

fn product(store: &PrototypeCatalog, tile: &TileComponent) -> Option<DualVar> {
    let (name, fluid) = crate::planet::tile_fluid(store, tile)?;
    Some(DualVar::fluid(
        name.into(),
        Temperature::range([fluid.default_temperature; 2])?,
    ))
}
pub(super) fn fluid_at(store: &PrototypeCatalog, name: &str) -> Option<DualVar> {
    product(
        store,
        store
            .get(PrototypeGroup::Tile, name)?
            .component::<TileComponent>()?,
    )
}
pub(super) fn has_products(store: &PrototypeCatalog) -> bool {
    store
        .group(PrototypeGroup::Tile)
        .any(|r| r.component().and_then(|t| product(store, t)).is_some())
}

/// One sparse relation for forward binding and reverse suggestions.
/// Device, quality, provider and mode are deliberately absent.
#[derive(Default)]
pub struct TileProducts {
    tiles: AIndexMap<String, DualVar>,
    by_fluid: AIndexMap<String, Vec<usize>>,
}
impl Projection for TileProducts {
    fn build(store: &PrototypeStore) -> Self {
        let mut out = Self::default();
        for row in store.group(PrototypeGroup::Tile) {
            let Some(flow) = row.component().and_then(|t| product(store, t)) else {
                continue;
            };
            let fluid = &flow.get::<role::Fluid>().expect("terrain fluid").name;
            out.by_fluid
                .entry(fluid.clone())
                .or_default()
                .push(out.tiles.len());
            out.tiles.insert(row.name.clone(), flow);
        }
        out
    }
}
impl TileProducts {
    pub fn all(&self) -> impl ExactSizeIterator<Item = (&str, &DualVar)> {
        self.tiles.iter().map(|(s, f)| (s.as_str(), f))
    }
    pub fn matching(&self, fluid: &str) -> impl Iterator<Item = (&str, &DualVar)> {
        self.by_fluid.get(fluid).into_iter().flatten().map(|&i| {
            let (tile, flow) = self.tiles.get_index(i).expect("indexed fluid tile");
            (tile.as_str(), flow)
        })
    }
    pub fn get(&self, tile: &str) -> Option<&DualVar> {
        self.tiles.get(tile)
    }
}

impl TileOutput {
    pub(super) fn resolve(self, pump: Option<crate::energy::PumpLoad<'_>>) -> Result<f64, String> {
        let rate = match self {
            Self::Rate(rate) => rate,
            Self::Pumping(factor) => pump.ok_or("设备不提供原生抽取速率")?.rate * factor,
        };
        if !rate.is_finite() || rate <= 0. {
            return Err("地格输出速率必须为有限正数".into());
        }
        Ok(rate)
    }
}

impl FrozenProcess {
    /// A fixed point has exactly one empty substitution. An open
    /// port is joined with the terrain only when a consumer asks for it.
    pub fn tile_choices<'s>(
        &self,
        store: &'s PrototypeStore,
    ) -> impl Iterator<Item = Option<&'s String>> + use<'s> {
        // A plain process has one instance even if the catalog contains no terrain.
        let domain = self
            .needs_tile()
            .then(|| store.projection::<TileProducts>());
        (!self.needs_tile())
            .then_some(None)
            .into_iter()
            .chain(domain.into_iter().flat_map(|d| d.tiles.keys().map(Some)))
    }
    /// A fixed terrain requirement is never an implicit output.
    pub fn needs_tile(&self) -> bool {
        self.tile_output.is_some()
    }

    pub fn bind_tile<'s>(
        &self,
        store: &'s PrototypeStore,
        tile: Option<&str>,
    ) -> Result<Option<(&'s DualVar, f64)>, String> {
        match (self.tile_output, tile) {
            (None, None) => Ok(None),
            (Some(rate), Some(name)) => {
                let flow = store
                    .projection::<TileProducts>()
                    .get(name)
                    .ok_or_else(|| format!("地格 {name:?} 没有可抽取的流体"))?;
                Ok(Some((flow, rate)))
            }
            (Some(_), None) => Err("请选择提供流体的地格".into()),
            (None, Some(_)) => Err("该工作点不接受地格参数".into()),
        }
    }
    pub fn placement_tile<'a>(&'a self, tile: Option<&'a String>) -> Option<&'a str> {
        self.required_tile().or_else(|| tile.map(String::as_str))
    }
    // A machine shortlist may compare only contributions it can attribute
    // to this shore. Imports can also settle at the host. Do not count
    // re-exported fluid as production, or a remote co-product as local.
    fn supply(&self, product: &DualVar) -> f64 {
        let local = self.net().get(product).copied().unwrap_or_default()
            + self.tile_output.unwrap_or_default();
        self.addressed_ports()
            .iter()
            .filter(|(key, ..)| key.flow == *product)
            .fold(local, |n, (_, i, o)| n + (i + o).min(0.))
    }

    fn fixed_source(&self, store: &PrototypeCatalog) -> Option<&str> {
        let tile = self.required_tile()?;
        (self.supply(&fluid_at(store, tile)?) > 0.).then_some(tile)
    }
}

/// A shortlist scores names, never deduplicates operating points.
#[derive(Default, Clone)]
pub(super) struct Sources {
    pinned: AIndexMap<String, Families>,
    open: Families,
}
type Families = AIndexMap<String, Equipment>;
#[derive(Default, Clone)]
struct Equipment(AIndexMap<String, AIndexMap<String, Vec<usize>>>);

impl Sources {
    pub(super) fn index(
        &mut self,
        store: &PrototypeCatalog,
        key: &ProcessKey,
        mode: &FrozenProcess,
        row: usize,
    ) -> bool {
        if mode.has_project_ports() {
            return false;
        }
        let Some(machine) = mode.machine() else {
            return false;
        };
        let groups = if mode.needs_tile() {
            // If a particular fluid could turn a source into a processor,
            // leave the whole template in the ordinary binding pass. No
            // expansion over tiles and no loss of modes to a machine cap.
            if mode
                .port_keys()
                .any(|key| key.is::<role::Fluid>() && mode.supply(key) <= 0.)
            {
                return false;
            }
            &mut self.open
        } else if let Some(tile) = mode.fixed_source(store) {
            self.pinned.entry(tile.into()).or_default()
        } else {
            return false;
        };
        groups
            .entry(key.provider.clone())
            .or_default()
            .0
            .entry(machine.id.clone())
            .or_default()
            .entry(machine.quality.clone())
            .or_default()
            .push(row);
        true
    }
}

/// One provider on one physical terrain. The resource used for scoring
/// comes from that tile, never from the requested goal or the display name.
pub struct Alternatives<'a> {
    pub tile: PrototypeRecord<'a>,
    product: &'a DualVar,
    owner: &'a Processes,
    devices: &'a Equipment,
    extra: Option<&'a Equipment>,
}
impl Processes {
    /// Installed, rankable variants. A device can be listed in several
    /// sources, but unsupported devices and non-ranked modes have no vote.
    pub fn ranked_variants(&self) -> impl Iterator<Item = &crate::IdWithQuality> {
        self.sources
            .open
            .values()
            .chain(
                self.sources
                    .pinned
                    .values()
                    .flat_map(|group| group.values()),
            )
            .flat_map(|by_machine| by_machine.0.values())
            .flat_map(|by_grade| by_grade.values())
            .map(|rows| {
                self.at(rows[0])
                    .expect("indexed process")
                    .1
                    .machine()
                    .expect("indexed device")
            })
    }
    pub fn alternatives(store: &PrototypeStore) -> impl Iterator<Item = Alternatives<'_>> {
        let processes = Self::active(store);
        store
            .projection::<TileProducts>()
            .all()
            .flat_map(move |(name, product)| {
                let tile = store
                    .get(PrototypeGroup::Tile, name)
                    .expect("installed terrain");
                processes.on_tile(tile, product)
            })
    }
    fn on_tile<'a>(
        &'a self,
        tile: PrototypeRecord<'a>,
        product: &'a DualVar,
    ) -> impl Iterator<Item = Alternatives<'a>> {
        let pinned = self.sources.pinned.get(tile.name.as_str());
        let open = &self.sources.open;
        open.iter()
            .map(move |(provider, devices)| Alternatives {
                owner: self,
                tile,
                product,
                devices,
                extra: pinned.and_then(|p| p.get(provider)),
            })
            .chain(
                pinned
                    .into_iter()
                    .flatten()
                    .filter(|(k, _)| !open.contains_key(*k))
                    .map(move |(_, devices)| Alternatives {
                        owner: self,
                        tile,
                        product,
                        devices,
                        extra: None,
                    }),
            )
    }
}
impl<'a> Alternatives<'a> {
    pub fn machines(&self) -> impl Iterator<Item = &'a str> {
        let first = self.devices;
        first
            .0
            .keys()
            .chain(
                self.extra
                    .into_iter()
                    .flat_map(|m| m.0.keys())
                    .filter(move |id| !first.0.contains_key(*id)),
            )
            .map(String::as_str)
    }
    pub fn modes(
        &self,
        name: &str,
        quality: &str,
    ) -> impl Iterator<Item = (&'a ProcessKey, &'a FrozenProcess, f64)> {
        let owner = self.owner;
        let product = self.product;
        [Some(self.devices), self.extra]
            .into_iter()
            .flatten()
            .filter_map(move |d| d.0.get(name)?.get(quality))
            .flatten()
            .map(move |&i| {
                let (key, mode) = owner.at(i).expect("indexed production mode");
                (key, mode, mode.supply(product))
            })
    }
}
