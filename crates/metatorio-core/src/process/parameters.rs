//! Parameterized ports live in the installed catalogue. The selected values live
//! on the production row. Neither topology nor a new supply temperature changes
//! the identity of a template.

use super::{FrozenProcess, ProcessKey, ProcessMechanic, RouteEnd, check_port, check_site};
use crate::{DualVar, LocalActivity, Location, Resource, ResourceId, Temperature, dual_var::role};
use metatorio_data::store::PrototypeCatalog;

/// A port relative to the work site, a connected peer, or an absolute address.
/// Its signed rate can be proportional to a temperature difference. A tracked
/// fluid port uses the exact inlet grade, never the top of its declared interval.
#[derive(Clone, Debug)]
pub struct ProcessPort {
    pub resource: Resource,
    pub end: RouteEnd,
    pub track_temperature: bool,
    pub per_degree_from: Option<Temperature>,
}

impl From<Resource> for ProcessPort {
    fn from(resource: Resource) -> Self {
        Self {
            resource,
            end: RouteEnd::Host,
            track_temperature: false,
            per_degree_from: None,
        }
    }
}

impl From<DualVar> for ProcessPort {
    fn from(flow: DualVar) -> Self {
        Self::from(Resource::from(flow))
    }
}

impl ProcessPort {
    pub(super) fn fixed(&self) -> bool {
        self.end == RouteEnd::Host && !self.track_temperature && self.per_degree_from.is_none()
    }

    fn fluid(&self) -> Result<&role::Fluid, String> {
        self.resource
            .flow
            .get::<role::Fluid>()
            .ok_or_else(|| "只有流体端口可以跟随入口温度".into())
    }
}

#[derive(Debug, Default)]
pub(super) struct Parameters {
    pub connection: Option<ResourceId>,
    inlet: Option<usize>,
    ports: Vec<(ProcessPort, f64)>,
}

impl Parameters {
    pub(super) fn new(connection: Option<ResourceId>) -> Self {
        Self {
            connection,
            ..Default::default()
        }
    }

    pub(super) fn push(
        &mut self,
        store: &PrototypeCatalog,
        port: ProcessPort,
        rate: f64,
    ) -> Result<(), String> {
        if port.end == RouteEnd::Peer {
            if self.connection.is_none() || port.resource.location.is_some() {
                return Err("对端端口需要有向连接，且不能另指定绝对地点".into());
            }
        } else if let Some(site) = &port.resource.location {
            check_site(store, site)?;
        }
        if port.track_temperature {
            let f = port.fluid()?;
            if port.per_degree_from.is_some() {
                return Err("跟温端口的流量必须固定".into());
            }
            if rate < 0. {
                if port.end != RouteEnd::Host
                    || port.resource.location.is_some()
                    || self.inlet.is_some()
                {
                    return Err("跟温活动须有且仅有一个位于工作地点的跟温入口".into());
                }
                self.inlet = Some(self.ports.len());
            }
            // A tracked output is a point, not a promise to emit an interval.
            // Check both extrema against the ordinary point-port contract.
            let [lo, hi] = f.temperature;
            if lo > hi {
                return Err("跟温端口温区倒置".into());
            }
            for t in [lo, hi] {
                check_port(store, &DualVar::fluid(f.name.clone(), t.point()), rate)?;
            }
        } else {
            check_port(store, &port.resource.flow, rate)?;
            if port.per_degree_from.is_some()
                && (port.resource.flow.item_id().is_some()
                    || port.resource.flow.is::<role::Fluid>())
            {
                return Err("温差系数仅适用于独立资源或排放，物料周转量须固定".into());
            }
        }
        if self.ports.iter().any(|(p, r)| {
            p.end == port.end
                && p.resource == port.resource
                && p.track_temperature == port.track_temperature
                && r.is_sign_positive() == rate.is_sign_positive()
        }) {
            return Err("同向参数端口重复".into());
        }
        self.ports.push((port, rate));
        Ok(())
    }

    pub(super) fn items_per_second(&self) -> f64 {
        self.ports
            .iter()
            .filter(|(p, _)| p.resource.flow.item_id().is_some())
            .map(|(_, rate)| rate.abs())
            .sum()
    }

    pub(super) fn has_ports(&self) -> bool {
        !self.ports.is_empty()
    }

    fn inlet(&self) -> Option<&Resource> {
        self.inlet.map(|n| &self.ports[n].0.resource)
    }

    pub(super) fn finish(self) -> Result<Option<Box<Self>>, String> {
        if self.ports.is_empty() && self.connection.is_none() {
            return Ok(None);
        }
        let range = self
            .inlet()
            .and_then(|p| p.flow.get::<role::Fluid>())
            .map(|f| f.temperature);
        for (p, rate) in &self.ports {
            if p.track_temperature {
                let [lo, hi] = range.ok_or("缺少跟温入口")?;
                let [a, b] = p.fluid()?.temperature;
                if lo < a || hi > b {
                    return Err("跟温输出不能覆盖全部入口温度".into());
                }
            }
            if let Some(reference) = p.per_degree_from {
                let [lo, hi] = range.ok_or("温差速率缺少跟温入口")?;
                let max = rate * (hi.degrees() - reference.degrees());
                if reference > lo || !max.is_finite() || max == 0. {
                    return Err("温差系数在入口区间内改变方向、溢出或恒为零".into());
                }
            }
        }
        Ok(Some(Box::new(self)))
    }
}

impl FrozenProcess {
    pub fn parameterized(&self) -> bool {
        self.parameters.is_some()
    }

    pub fn connection(&self) -> Option<&ResourceId> {
        self.parameters.as_ref()?.connection.as_ref()
    }

    /// The domain before selecting an exact grade. Dimensions are part of the
    /// address. Only the work site's own material can bind this input.
    pub fn inlet(&self) -> Option<&Resource> {
        self.parameters.as_ref()?.inlet()
    }

    pub fn accepts(&self, temperature: Temperature) -> bool {
        self.inlet()
            .and_then(|r| r.flow.get::<role::Fluid>())
            .is_some_and(|f| {
                let [lo, hi] = f.temperature;
                (lo..=hi).contains(&temperature)
            })
    }

    pub fn forwarded(&self) -> impl Iterator<Item = (&Resource, RouteEnd)> {
        self.parameter_ports()
            .filter(|(p, r)| p.track_temperature && *r > 0.)
            .map(|(p, _)| (&p.resource, p.end))
    }

    pub(crate) fn parameter_ports(&self) -> impl Iterator<Item = (&ProcessPort, f64)> {
        self.parameters
            .iter()
            .flat_map(|m| &m.ports)
            .map(|(p, r)| (p, *r))
    }

    /// Use the same components for generated candidates, user edits and reloads.
    pub fn instantiate(
        &self,
        key: &ProcessKey,
        peer: Option<&Location>,
        input: Option<Temperature>,
    ) -> LocalActivity {
        LocalActivity::process(ProcessMechanic {
            process: key.clone(),
            machine: self.machine().cloned(),
            peer: peer.cloned(),
            input: input.map(Some),
            ..Default::default()
        })
    }

    pub fn check_input(&self, input: Option<&Option<Temperature>>) -> Result<(), String> {
        match (self.inlet(), input) {
            (None, None) => Ok(()),
            (Some(_), Some(Some(t))) if self.accepts(*t) => Ok(()),
            (Some(_), Some(Some(t))) => Err(format!("入口温度 {t} ℃ 超出所选生产方式允许的温区")),
            (Some(_), _) => Err("请选择入口流体的精确温度".into()),
            (None, Some(_)) => Err("所选生产方式不接受入口温度".into()),
        }
    }

    /// Only called after validating the row. Addresses and grades are filled in
    /// before the ledger groups like resources, including zero-net return pairs.
    pub(crate) fn bound_ports<'a>(
        &'a self,
        host: Option<&'a Location>,
        peer: Option<&'a Location>,
        input: Option<Temperature>,
    ) -> impl Iterator<Item = (Resource, f64)> + 'a {
        self.parameter_ports().filter_map(move |(port, mut rate)| {
            if let Some(reference) = port.per_degree_from {
                rate *= input.expect("checked inlet").degrees() - reference.degrees();
                if rate == 0. {
                    return None;
                }
            }
            let mut resource = port.resource.at_default(port.end.select(host, peer));
            if port.track_temperature {
                let fluid = port.fluid().expect("checked fluid port");
                resource.flow =
                    DualVar::fluid(fluid.name.clone(), input.expect("checked inlet").point());
            }
            Some((resource, rate))
        })
    }
}
