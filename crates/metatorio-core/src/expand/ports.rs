//! Placement is a substitution on individual ports. Equal prototype roles
//! are not necessarily equal balance rows. No algorithm downstream has to
//! know whether a coefficient came from a shipment, device or by-product.
use super::{
    Balance, Context, ExpandedVariable, MechanicComponents, PhysicalFlows, PreviewFlows, expand_row,
};
use crate::{DualVar, Location, Resource};
use metatorio_sparse::{AIndexMap, CompensatedSum, Sparse};

type Endpoints = [(Resource, f64, f64)];

pub(super) fn unqualified(fields: MechanicComponents<'_>, ctx: &Context<'_>) -> Option<()> {
    if let Some(key) = fields.process {
        let mode = key.get(ctx.prototype).ok()?;
        if !mode.addressed_ports().is_empty() || mode.required_site().is_some() {
            return None;
        }
    }
    Some(())
}

fn endpoints<'a>(
    fields: MechanicComponents<'_>,
    ctx: &Context<'a>,
    site: Option<&Location>,
) -> Result<&'a Endpoints, String> {
    Ok(installation(ctx.prototype, fields.process, site)?.map_or(&[], |m| m.addressed_ports()))
}

/// This is a physical contract, independent of discovery or research filters.
pub fn installation<'a>(
    store: &'a metatorio_data::store::PrototypeStore,
    process: Option<&crate::ProcessKey>,
    site: Option<&Location>,
) -> Result<Option<&'a crate::process::FrozenProcess>, String> {
    if let Some(key) = process {
        let mode = key.get(store)?;
        mode.check_site(site)?;
        Ok(Some(mode))
    } else if site.is_some_and(|s| s.custom_id().is_some()) {
        Err("该物流地点只接受明确声明该安装位置的工作点".into())
    } else {
        Ok(None)
    }
}

fn placed(site: Option<&Location>, flow: DualVar) -> Resource {
    Resource {
        location: site.cloned(),
        flow,
        dimensions: Default::default(),
    }
}

fn resolved<'a>(
    ports: &'a Endpoints,
    site: Option<&'a Location>,
) -> impl Iterator<Item = (Resource, f64)> + 'a {
    ports.iter().flat_map(move |(key, neg, pos)| {
        [*neg, *pos]
            .into_iter()
            .filter(|v| *v != 0.)
            .map(move |v| (key.at_default(site), v))
    })
}

/// Combine signed occurrences *after* all addresses have been substituted.
/// In particular, do not deduplicate by collecting into a map (last wins).
pub fn post(ports: impl IntoIterator<Item = (Resource, f64)>) -> Sparse<Resource> {
    let mut rates = AIndexMap::<Resource, CompensatedSum>::default();
    for (key, rate) in ports {
        if rate != 0. {
            rates.entry(key).or_default().add(rate);
        }
    }
    rates
        .into_iter()
        .filter_map(|(key, sum)| {
            let rate = sum.value();
            (rate != 0.).then_some((key, rate))
        })
        .collect()
}

pub struct AddressedFlows {
    pub working: Vec<(Resource, f64)>,
    pub fuel: Vec<(Resource, f64)>,
}

impl AddressedFlows {
    fn bind(local: PhysicalFlows, extra: &Endpoints, site: Option<&Location>) -> Self {
        let place = |(k, v)| (placed(site, k), v);
        Self {
            working: local
                .working
                .into_iter()
                .flatten()
                .map(place)
                .chain(resolved(extra, site))
                .collect(),
            fuel: local.fuel.into_iter().map(place).collect(),
        }
    }

    fn rates(&self) -> impl Iterator<Item = &(Resource, f64)> {
        self.working.iter().chain(&self.fuel)
    }

    fn net(self) -> Sparse<Resource> {
        post(self.working.into_iter().chain(self.fuel))
    }
}

pub fn physical_at(
    fields: MechanicComponents<'_>,
    ctx: &Context<'_>,
    site: Option<&Location>,
) -> Result<Option<AddressedFlows>, String> {
    let extra = endpoints(fields, ctx, site)?;
    Ok(expand_row::<PhysicalFlows>(fields, ctx)
        .map(|(local, _)| AddressedFlows::bind(local, extra, site)))
}

/// Keep the common colocated path allocation-free apart from its flow map.
/// A mode with absolute or qualified ports can coincide with a relative
/// leg only after placement. Preserve both signs until that point.
pub fn expand_at<C>(
    config: C,
    fields: MechanicComponents<'_>,
    ctx: &Context<'_>,
    site: Option<&Location>,
) -> Result<Option<ExpandedVariable<C, Resource>>, String> {
    let extra = endpoints(fields, ctx, site)?;
    let (flow, items_per_second, cost) = if extra.is_empty() {
        let Some((local, cost)) = expand_row::<Balance>(fields, ctx) else {
            return Ok(None);
        };
        (
            local
                .net
                .into_iter()
                .map(|(k, v)| (placed(site, k), v))
                .collect(),
            local.items_per_second,
            cost,
        )
    } else {
        let Some((local, cost)) = expand_row::<PhysicalFlows>(fields, ctx) else {
            return Ok(None);
        };
        let ports = AddressedFlows::bind(local, extra, site);
        let handled = fields
            .process
            .expect("addressed mode")
            .get(ctx.prototype)?
            .items_per_second();
        (ports.net(), handled, cost)
    };
    Ok(Some(ExpandedVariable {
        config,
        flow,
        items_per_second,
        cost,
    }))
}

pub struct AddressedPreview {
    pub net: Sparse<Resource>,
    pub returns: Vec<(Resource, f64, f64)>,
}

pub fn preview_at(
    fields: MechanicComponents<'_>,
    ctx: &Context<'_>,
    site: Option<&Location>,
) -> Result<Option<AddressedPreview>, String> {
    let extra = endpoints(fields, ctx, site)?;
    if extra.is_empty() {
        let Some((local, _)) = expand_row::<PreviewFlows>(fields, ctx) else {
            return Ok(None);
        };
        Ok(Some(AddressedPreview {
            net: local
                .net
                .into_iter()
                .map(|(k, v)| (placed(site, k), v))
                .collect(),
            returns: local
                .returns
                .into_iter()
                .map(|(k, [neg, pos])| (placed(site, k), neg, pos))
                .collect(),
        }))
    } else {
        let Some((local, _)) = expand_row::<PhysicalFlows>(fields, ctx) else {
            return Ok(None);
        };
        let ports = AddressedFlows::bind(local, extra, site);
        Ok(Some(ports.preview()))
    }
}

impl crate::process::FrozenProcess {
    /// A catalog preview at nominal duty. Heating is a site fact, added
    /// when physically expanding a row, not part of the rated process.
    pub fn rated_at(&self, site: Option<&Location>) -> Result<AddressedPreview, String> {
        use crate::temp_flow::ActivityFlow;
        self.check_site(site)?;
        Ok(
            AddressedFlows::bind(PhysicalFlows::process(self), self.addressed_ports(), site)
                .preview(),
        )
    }
}

impl AddressedFlows {
    fn preview(self) -> AddressedPreview {
        let mut gross = AIndexMap::<Resource, [CompensatedSum; 2]>::default();
        for (k, v) in self.rates() {
            gross.entry(k.clone()).or_default()[usize::from(*v > 0.)].add(*v);
        }
        let returns = gross
            .into_iter()
            .filter_map(|(k, [neg, pos])| {
                let (i, o) = (neg.value(), pos.value());
                (i < 0. && o > 0.).then_some((k, i, o))
            })
            .collect();
        AddressedPreview {
            net: self.net(),
            returns,
        }
    }
}
