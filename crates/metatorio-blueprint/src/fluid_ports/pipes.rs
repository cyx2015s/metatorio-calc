//! The dense router can join four-way surface pipes, straight underground
//! pairs and straight electric pumps. Require that actual geometry before
//! offering an entity. A mod name is neither required nor sufficient.
use super::{FluidPortRegistry, flags, footprint, visible, wire_reach};
use metatorio_data::{
    FluidBox, PipeComponent, PipeToGroundComponent, PumpComponent,
    store::{
        PrototypeRecord, PrototypeStore,
        placement::{
            ConnectionType, FlowDirection, FluidContacts, LayoutConstants, PipeConnection,
        },
    },
    types::EnergySource,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq)]
struct Pipe {
    name: String,
    volume: f64,
    reach: Option<f64>,
    limit: i32,
}
#[derive(Debug, Clone, PartialEq)]
struct Tunnel {
    name: String,
    volume: f64,
    span: i32,
    limit: i32,
}
#[derive(Debug, Clone, PartialEq)]
struct Pump {
    name: String,
    capacity: f64,
    reach: Option<f64>,
    limit: i32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PipeFamily {
    pipe: Option<Pipe>,
    underground: Option<Tunnel>,
    pump: Option<Pump>,
}
impl PipeFamily {
    pub fn pipe_name(&self) -> Option<&str> {
        self.pipe.as_ref().map(|p| p.name.as_str())
    }
    pub fn underground_pipe_name(&self) -> Option<&str> {
        self.underground.as_ref().map(|p| p.name.as_str())
    }
    pub fn pump_name(&self) -> Option<&str> {
        self.pump.as_ref().map(|p| p.name.as_str())
    }
    pub fn underground_span(&self) -> Option<i32> {
        self.underground.as_ref().map(|p| p.span)
    }
    /// Full-load units per second, not the per-tick prototype quantity.
    pub fn pump_capacity(&self) -> Option<f64> {
        self.pump.as_ref().map(|p| p.capacity)
    }
    pub fn pipeline_extent(&self) -> Option<i32> {
        self.pipe.as_ref().map(|p| p.limit)
    }

    pub(crate) fn is_pipe(&self, name: &str) -> bool {
        self.pipe_name() == Some(name)
    }
    pub(crate) fn is_pump(&self, name: &str) -> bool {
        self.pump_name() == Some(name)
    }
    pub(crate) fn is_underground(&self, name: &str) -> bool {
        self.underground_pipe_name() == Some(name)
    }
    pub(crate) fn is_conduit(&self, name: &str) -> bool {
        self.is_pipe(name) || self.is_underground(name)
    }
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.is_conduit(name) || self.is_pump(name)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Piping {
    names: BTreeSet<String>,
    pipes: BTreeMap<String, Pipe>,
    tunnels: BTreeMap<String, Tunnel>,
    pumps: BTreeMap<String, Pump>,
    extent: Option<i32>,
}

fn face(c: &PipeConnection, d: u8, y: f64, flow: FlowDirection) -> bool {
    c.direction == Some(d)
        && c.position == Some((0., y))
        && c.flow == flow
        && c.kind == ConnectionType::Normal
        && c.max_underground_distance.unwrap_or(0) == 0
}
fn supports<'a>(
    r: PrototypeRecord<'a>,
    storage: &FluidBox,
    shape: (i32, i32),
    fallback: Option<i32>,
) -> Option<(i32, f64, &'a [PipeConnection])> {
    if !visible(r)
        || footprint(r) != Some(shape)
        || storage.filter.as_ref().is_some_and(|s| !s.is_empty())
    {
        return None;
    }
    let geometry = r.component::<FluidContacts>()?.primary.as_deref()?;
    if geometry
        .connections
        .iter()
        .any(|c| !c.default_category || c.has_alternative || c.positions.is_some())
    {
        return None;
    }
    let limit = match storage.max_pipeline_extent {
        Some(v) => i32::try_from(v).ok()?,
        None => fallback?,
    };
    (limit > 0).then_some((limit, geometry.volume?, geometry.connections.as_slice()))
}

impl Piping {
    pub(super) fn restrict(&mut self, available: impl Fn(&str) -> bool) {
        self.pipes.retain(|name, _| available(name));
        self.tunnels.retain(|name, _| available(name));
        self.pumps.retain(|name, _| available(name));
    }

    pub(crate) fn is_pipe(&self, name: &str) -> bool {
        self.pipes.contains_key(name)
    }
    pub(crate) fn is_underground(&self, name: &str) -> bool {
        self.tunnels.contains_key(name)
    }
    pub(crate) fn is_pump(&self, name: &str) -> bool {
        self.pumps.contains_key(name)
    }
    pub(crate) fn is_conduit(&self, name: &str) -> bool {
        self.is_pipe(name) || self.is_underground(name)
    }
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.is_conduit(name) || self.is_pump(name)
    }
    pub(crate) fn limit(&self, name: &str) -> Option<i32> {
        self.pipes
            .get(name)
            .map(|p| p.limit)
            .or_else(|| self.tunnels.get(name).map(|p| p.limit))
            .or_else(|| self.pumps.get(name).map(|p| p.limit))
    }
    pub(crate) fn volume(&self, name: &str) -> Option<f64> {
        self.pipes
            .get(name)
            .map(|p| p.volume)
            .or_else(|| self.tunnels.get(name).map(|p| p.volume))
    }
    pub(crate) fn span(&self, name: &str) -> Option<i32> {
        self.tunnels.get(name).map(|p| p.span)
    }
    pub(crate) fn capacity(&self, name: &str) -> Option<f64> {
        self.pumps.get(name).map(|p| p.capacity)
    }

    pub(super) fn load(store: &PrototypeStore) -> Self {
        let extent = store
            .resource::<LayoutConstants>()
            .and_then(|c| c.default_pipeline_extent);
        let mut out = Self {
            extent,
            ..Default::default()
        };
        for (r, p) in store.query::<PipeComponent>() {
            out.names.insert(r.name.clone());
            let Some((limit, volume, contacts)) = supports(r, &p.fluid_box, (1, 1), extent) else {
                continue;
            };
            if contacts.len() == 4
                && [0, 4, 8, 12]
                    .into_iter()
                    .all(|d| contacts.iter().any(|c| face(c, d, 0., FlowDirection::Both)))
            {
                out.pipes.insert(
                    r.name.clone(),
                    Pipe {
                        name: r.name.clone(),
                        limit,
                        volume,
                        reach: wire_reach(r, p.circuit_wire_max_distance),
                    },
                );
            }
        }
        for (r, p) in store.query::<PipeToGroundComponent>() {
            out.names.insert(r.name.clone());
            let Some((limit, volume, contacts)) = supports(r, &p.fluid_box, (1, 1), extent) else {
                continue;
            };
            if !flags(r).not_rotatable
                && contacts.len() == 2
                && contacts.iter().any(|c| face(c, 0, 0., FlowDirection::Both))
                && let Some(c) = contacts.iter().find(|c| {
                    c.kind == ConnectionType::Underground
                        && c.direction == Some(8)
                        && c.position == Some((0., 0.))
                        && c.flow == FlowDirection::Both
                })
                && let Some(span) = c.max_underground_distance.filter(|&d| d > 0)
            {
                out.tunnels.insert(
                    r.name.clone(),
                    Tunnel {
                        name: r.name.clone(),
                        limit,
                        volume,
                        span,
                    },
                );
            }
        }
        for (r, p) in store.query::<PumpComponent>() {
            out.names.insert(r.name.clone());
            let Some((limit, _, contacts)) = supports(r, &p.fluid_box, (1, 2), extent) else {
                continue;
            };
            let capacity = p.pumping_speed * 60.;
            if !flags(r).not_rotatable
                && matches!(p.energy_source, EnergySource::Electric(_))
                && capacity.is_finite()
                && capacity > 0.
                && contacts.len() == 2
                && contacts
                    .iter()
                    .any(|c| face(c, 0, -0.5, FlowDirection::Output))
                && contacts
                    .iter()
                    .any(|c| face(c, 8, 0.5, FlowDirection::Input))
            {
                out.pumps.insert(
                    r.name.clone(),
                    Pump {
                        name: r.name.clone(),
                        limit,
                        capacity,
                        reach: wire_reach(r, p.circuit_wire_max_distance),
                    },
                );
            }
        }
        out
    }
}

impl FluidPortRegistry {
    pub(crate) fn pipe_family(&self, available: impl Fn(&str) -> bool) -> PipeFamily {
        let all = &self.piping;
        // Deterministic ties by name. A given arm, pipe or pump is selected
        // once together with its dimensions, reach and physical limits.
        let pipe = all
            .pipes
            .values()
            .filter(|p| available(&p.name))
            .max_by_key(|p| (p.reach.is_some(), p.limit, std::cmp::Reverse(&p.name)))
            .cloned();
        let underground = all
            .tunnels
            .values()
            .filter(|p| available(&p.name))
            .max_by_key(|p| (p.span, p.limit, std::cmp::Reverse(&p.name)))
            .cloned();
        let pump = all
            .pumps
            .values()
            .filter(|p| available(&p.name))
            .max_by(|a, b| {
                a.capacity
                    .total_cmp(&b.capacity)
                    .then_with(|| a.reach.is_some().cmp(&b.reach.is_some()))
                    .then_with(|| b.name.cmp(&a.name))
            })
            .cloned();
        PipeFamily {
            pipe,
            underground,
            pump,
        }
    }
    pub(crate) fn known_pipe(&self, name: &str) -> bool {
        self.piping.names.contains(name)
    }
    pub(crate) fn available_pump_capacity(&self) -> Option<f64> {
        self.pipes.pump_capacity()
    }
    pub(crate) fn pump_capacity(&self) -> f64 {
        self.available_pump_capacity().unwrap_or(0.)
    }
    pub(crate) fn underground_pipe_span(&self) -> i32 {
        self.pipes.underground_span().unwrap_or_default()
    }
    pub(crate) fn pump_wire_reach(&self) -> Option<f64> {
        self.pipes.pump.as_ref()?.reach
    }
    pub(crate) fn pipe_sensor(&self) -> Option<(f64, f64)> {
        let p = self.pipes.pipe.as_ref()?;
        (p.volume > 1.).then_some((p.reach?, p.volume))
    }
    /// Utility defaults apply to a box without an override, independently
    /// of which material router happens to be selected.
    pub(crate) fn default_pipeline_extent(&self) -> Option<i32> {
        self.piping.extent
    }
    pub fn pipeline_extent(&self) -> i32 {
        self.pipes.pipeline_extent().unwrap_or_default()
    }
}
