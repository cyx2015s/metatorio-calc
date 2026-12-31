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
        if !mode.addressed_ports().is_empty()
            || mode.required_site().is_some()
            || mode.route().is_some()
        {
            return None;
        }
    }
    Some(())
}

/// An empty binding stays on the scalar, single-site expansion path.
/// Extra ports and evaluated parameters share the same gross ledger.
#[derive(Default)]
struct Bindings<'a> {
    extra: &'a Endpoints,
    parameter: Option<super::items::BoundItem<'a>>,
    handled: f64,
}

impl<'a> Bindings<'a> {
    fn resolve(
        fields: MechanicComponents<'a>,
        ctx: &Context<'a>,
        site: Option<&'a Location>,
    ) -> Result<Self, String> {
        let Some(mode) = installation(ctx.prototype, fields.process, site)? else {
            return Ok(Self::default());
        };
        mode.check_instance(site, fields.machine, fields.item, fields.peer)?;
        let parameter = mode
            .route()
            .map(|rule| super::items::bind(ctx.prototype, fields, site, rule))
            .transpose()?;
        Ok(Self {
            extra: mode.addressed_ports(),
            parameter,
            handled: mode.items_per_second(),
        })
    }

    fn plain(&self) -> bool {
        self.extra.is_empty() && self.parameter.is_none()
    }

    fn physical(
        self,
        fields: MechanicComponents<'_>,
        ctx: &Context<'_>,
        site: Option<&Location>,
        prices: super::HandlingPrices,
        debit: impl FnOnce(f64) -> DualVar,
    ) -> Result<Option<(AddressedFlows, f64)>, String> {
        let Some((local, mut cost)) = expand_row::<PhysicalFlows>(fields, ctx) else {
            return Ok(None);
        };
        let mut ledger = AddressedFlows::bind(local, self.extra, site);
        if let Some(item) = self.parameter {
            cost += item.cost(prices)?;
            ledger.working.extend(item.ports(debit));
        }
        Ok(Some((ledger, cost)))
    }
}

/// Compile the fixed part of a declared process at its actual installation.
/// This is not an activity: a parameterized family must still add its signed
/// variable ports before it can be admitted to a production model.
pub fn fixed_terms_at(
    key: &crate::ProcessKey,
    ctx: &Context<'_>,
    host: &Location,
) -> Result<ExpandedVariable<(), Resource>, String> {
    let mode = key.get(ctx.prototype)?;
    mode.check_site(Some(host))?;
    let fields = MechanicComponents {
        kind: crate::mechanic::MechanicKind::Process,
        process: Some(key),
        machine: mode.machine(),
        ..Default::default()
    };
    let (local, cost) = expand_row::<PhysicalFlows>(fields, ctx)
        .ok_or_else(|| format!("{key} 无法展开固定负荷"))?;
    Ok(ExpandedVariable {
        config: (),
        flow: AddressedFlows::bind(local, mode.addressed_ports(), Some(host)).net(),
        cost,
        items_per_second: mode.items_per_second(),
    })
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
    Ok(Bindings::resolve(fields, ctx, site)?
        .physical(fields, ctx, site, Default::default(), |_| {
            DualVar::rocket_weight()
        })?
        .map(|(ports, _)| ports))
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
    priced_at(config, fields, ctx, site, Default::default(), |_| {
        DualVar::rocket_weight()
    })
}

/// Pass the table's actual fee schedule and the compiled rule for
/// indivisible capacity. Neither changes the inventory of the payload.
pub fn priced_at<C>(
    config: C,
    fields: MechanicComponents<'_>,
    ctx: &Context<'_>,
    site: Option<&Location>,
    prices: super::HandlingPrices,
    debit: impl FnOnce(f64) -> DualVar,
) -> Result<Option<ExpandedVariable<C, Resource>>, String> {
    let bindings = Bindings::resolve(fields, ctx, site)?;
    let (flow, items_per_second, cost) = if bindings.plain() {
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
        let handled = bindings.handled;
        let Some((ports, cost)) = bindings.physical(fields, ctx, site, prices, debit)? else {
            return Ok(None);
        };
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
    let bindings = Bindings::resolve(fields, ctx, site)?;
    if bindings.plain() {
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
        Ok(bindings
            .physical(fields, ctx, site, Default::default(), |_| {
                DualVar::rocket_weight()
            })?
            .map(|(ports, _)| ports.preview()))
    }
}

impl crate::process::FrozenProcess {
    /// A catalog preview at nominal duty. Heating is a site fact, added
    /// when physically expanding a row, not part of the rated process.
    pub fn rated_at(&self, site: Option<&Location>) -> Result<AddressedPreview, String> {
        use crate::temp_flow::ActivityFlow;
        self.check_instance(site, self.machine(), None, None)?;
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
