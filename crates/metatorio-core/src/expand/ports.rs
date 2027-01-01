//! Placement is a substitution on individual ports. Equal prototype roles
//! are not necessarily equal balance rows. No algorithm downstream has to
//! know whether a coefficient came from a shipment, device or by-product.
use super::{
    Balance, Context, ExpandedVariable, MechanicComponents, PhysicalFlows, PreviewFlows, expand_row,
};
use crate::{DualVar, Location, Resource};
use metatorio_data::store::PrototypeStore;
use metatorio_sparse::{AIndexMap, CompensatedSum, Sparse};

type Endpoints = [(Resource, f64, f64)];

pub(super) fn unqualified(fields: MechanicComponents<'_>, ctx: &Context<'_>) -> Option<()> {
    if let Some(key) = fields.process {
        let mode = key.get(ctx.prototype).ok()?;
        if !mode.addressed_ports().is_empty()
            || mode.required_site().is_some()
            || mode.route().is_some()
            || mode.has_project_ports()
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
    variable: Option<&'a crate::process::FrozenProcess>,
    handled: f64,
}

impl<'a> Bindings<'a> {
    fn resolve(
        fields: MechanicComponents<'a>,
        store: &'a PrototypeStore,
        site: Option<&'a Location>,
    ) -> Result<Self, String> {
        let Some(key) = fields.process else {
            installation(store, None, site)?;
            return Ok(Self::default());
        };
        Self::process(key.get(store)?, store, fields, site)
    }

    fn process(
        mode: &'a crate::process::FrozenProcess,
        store: &'a PrototypeStore,
        fields: MechanicComponents<'a>,
        site: Option<&'a Location>,
    ) -> Result<Self, String> {
        let MechanicComponents {
            machine,
            item,
            peer,
            ..
        } = fields;
        mode.check_instance(site, machine, item, peer)?;
        mode.check_input(fields.input)?;
        mode.bind_tile(store, fields.tile.map(String::as_str))?;
        if let Some(id) = mode.connection() {
            let catalog = crate::Processes::active(store);
            let relation = catalog
                .relation(id)
                .ok_or("当前原型库未安装所需的连接类型")?;
            let (Some(from), Some(to)) = (site, peer) else {
                return Err("未指定连接两端".into());
            };
            from.access_node(store)?;
            to.access_node(store)?;
            if !relation.matches(catalog, from, to) {
                return Err(format!("{} 不支持从 {from} 到 {to} 的连接", relation.title));
            }
        }
        let parameter = mode
            .route()
            .map(|rule| super::items::bind(store, item, peer, site, rule))
            .transpose()?;
        Ok(Self {
            extra: mode.addressed_ports(),
            variable: mode.has_project_ports().then_some(mode),
            parameter,
            handled: mode.items_per_second(),
        })
    }

    fn plain(&self) -> bool {
        self.extra.is_empty() && self.parameter.is_none() && self.variable.is_none()
    }

    fn physical(
        self,
        fields: MechanicComponents<'_>,
        ctx: &Context<'_>,
        site: Option<&Location>,
        prices: super::HandlingPrices,
        debit: impl FnOnce(f64) -> DualVar,
    ) -> Result<Option<(AddressedFlows, f64)>, String> {
        let Some((local, cost)) = expand_row::<PhysicalFlows>(fields, ctx) else {
            return Ok(None);
        };
        let variable = self.variable;
        let (mut ledger, charges) = self.apply(local, site, prices, debit)?;
        if let Some(mode) = variable {
            // The row remains editable after disconnecting a pipe, but it
            // cannot execute, be previewed or enter a model until reconnected.
            if let Some(relation) = mode.connection() {
                let from = site.expect("validated host");
                let to = fields.peer.expect("validated peer");
                if !ctx.game.connections.contains(relation, from, to) {
                    return Err(format!("{} 缺少从 {from} 到 {to} 的有效连接", mode.title()));
                }
            }
            ledger.working.extend(mode.bound_ports(
                site,
                fields.peer,
                fields.input.copied().flatten(),
            ));
        }
        Ok(Some((ledger, cost + charges)))
    }

    fn apply(
        self,
        local: PhysicalFlows,
        site: Option<&Location>,
        prices: super::HandlingPrices,
        debit: impl FnOnce(f64) -> DualVar,
    ) -> Result<(AddressedFlows, f64), String> {
        let mut ledger = AddressedFlows::bind(local, self.extra, site);
        let charges = if let Some(item) = self.parameter {
            let charges = item.cost(prices)?;
            ledger.working.extend(item.ports(debit));
            charges
        } else {
            0.
        };
        Ok((ledger, charges))
    }
}

/// Validate the same concrete arguments as expansion without evaluating a
/// machine or building a flow vector. The unit prices belong to the table.
pub fn validate_instance(
    store: &PrototypeStore,
    fields: MechanicComponents<'_>,
    site: Option<&Location>,
) -> Result<(), String> {
    if let Some(parameter) = Bindings::resolve(fields, store, site)?.parameter {
        parameter.cost(Default::default())?;
    }
    Ok(())
}

impl crate::ProcessKey {
    fn fixed_fields<'a>(
        &'a self,
        store: &'a PrototypeStore,
        host: Option<&Location>,
    ) -> Result<(&'a crate::process::FrozenProcess, MechanicComponents<'a>), String> {
        let mode = self.get(store)?;
        if mode.needs_tile() || mode.has_project_ports() {
            return Err("按工程绑定的工作点不能作为固定负荷展开".into());
        }
        mode.check_site(host)?;
        let fields = MechanicComponents {
            kind: crate::mechanic::MechanicKind::Process,
            process: Some(self),
            machine: mode.machine(),
            ..Default::default()
        };
        Ok((mode, fields))
    }

    /// Borrow the installed fixed balance when placement only supplies a
    /// common address. The frozen flow already includes rated electricity.
    /// An extra heating load or any other address requires `fixed_terms_at`.
    pub fn borrowed_fixed_terms_at<'a>(
        &'a self,
        ctx: &Context<'a>,
        host: Option<&Location>,
    ) -> Result<Option<(&'a crate::Flow, f64)>, String> {
        let (mode, fields) = self.fixed_fields(ctx.prototype, host)?;
        if !mode.addressed_ports().is_empty() || super::heating_load(ctx, &fields, 0.) > 0. {
            return Ok(None);
        }
        Ok(Some((
            mode.net(),
            super::unit_cost(ctx.prototype, &fields, 0.),
        )))
    }
}

/// Compile the fixed part of a declared process at its actual installation.
/// This is not an activity: a parameterized family must still add its signed
/// variable ports before it can be admitted to a production model.
pub fn fixed_terms_at(
    key: &crate::ProcessKey,
    ctx: &Context<'_>,
    host: Option<&Location>,
) -> Result<ExpandedVariable<(), Resource>, String> {
    let (mode, fields) = key.fixed_fields(ctx.prototype, host)?;
    let (local, cost) = expand_row::<PhysicalFlows>(fields, ctx)
        .ok_or_else(|| format!("{key} 无法展开固定负荷"))?;
    Ok(ExpandedVariable {
        config: (),
        flow: AddressedFlows::bind(local, mode.addressed_ports(), host).net(),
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

/// Gross physical rates after binding the complete address of every port.
/// Equal and opposite rates remain distinct for delivery and network analysis.
#[derive(Debug, Default)]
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

    pub fn iter(&self) -> impl Iterator<Item = (&Resource, f64)> {
        self.working
            .iter()
            .chain(&self.fuel)
            .map(|(key, rate)| (key, *rate))
    }

    pub fn scaled(mut self, amount: f64) -> Self {
        for (_, rate) in self.working.iter_mut().chain(&mut self.fuel) {
            *rate *= amount;
        }
        self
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
    Ok(Bindings::resolve(fields, ctx.prototype, site)?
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
    let bindings = Bindings::resolve(fields, ctx.prototype, site)?;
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
    let bindings = Bindings::resolve(fields, ctx.prototype, site)?;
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
        if self.needs_tile() {
            return Err("请选择提供流体的地格".into());
        }
        self.rated(site, None)
    }

    pub fn rated_on(
        &self,
        store: &PrototypeStore,
        site: Option<&Location>,
        tile: Option<&str>,
    ) -> Result<AddressedPreview, String> {
        self.rated(site, self.bind_tile(store, tile)?)
    }
    fn rated(
        &self,
        site: Option<&Location>,
        leg: Option<(&DualVar, f64)>,
    ) -> Result<AddressedPreview, String> {
        use crate::temp_flow::ActivityFlow;
        self.check_instance(site, self.machine(), None, None)?;
        self.check_input(None)?;
        Ok(AddressedFlows::bind(
            PhysicalFlows::operating_point(self, leg),
            self.addressed_ports(),
            site,
        )
        .preview())
    }

    /// Evaluate a fully specified parameter choice at nominal duty, using
    /// the same substitutions and gross ledger as a priced row.
    pub fn rated_with(
        &self,
        store: &PrototypeStore,
        site: Option<&Location>,
        item: Option<&crate::IdWithQuality>,
        peer: Option<&Location>,
    ) -> Result<AddressedPreview, String> {
        use crate::temp_flow::ActivityFlow;
        if self.has_project_ports() {
            return Err("须在当前工程中绑定工作点参数".into());
        }
        let fields = MechanicComponents {
            machine: self.machine(),
            item,
            peer,
            ..Default::default()
        };
        let bound = Bindings::process(self, store, fields, site)?;
        let (ledger, _) = bound.apply(
            PhysicalFlows::process(self),
            site,
            Default::default(),
            |_| DualVar::rocket_weight(),
        )?;
        Ok(ledger.preview())
    }
}

impl AddressedFlows {
    fn preview(self) -> AddressedPreview {
        let mut gross = AIndexMap::<Resource, [CompensatedSum; 2]>::default();
        for (k, v) in self.iter() {
            gross.entry(k.clone()).or_default()[usize::from(v > 0.)].add(v);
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
