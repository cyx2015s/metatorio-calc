//! Bind process parameters on the working table. A point is an opportunity
//! to use a particular inlet, never a supply column. Only the LP can prove
//! that all inputs, including those of upstream equipment, are available.
use super::{
    equipment::Providers,
    existing::Exclusions,
    fluids::{LocalInputs, RemoteGrades},
    *,
};
use crate::FactoryInputs;
use metatorio_core::{
    DualVar, Location, Processes, Resource,
    dimensions::Dimensions,
    dual_var::role::Fluid,
    expand::{AddressedPreview, preview_at},
};
use metatorio_sparse::AIndexSet;
use std::collections::{HashMap, HashSet};

pub(crate) type Instances = HashMap<Option<Location>, Vec<LocalActivity>>;
pub(super) type BoundPoints<'a> =
    dyn FnMut(Option<&Location>, OperatingPoint<'_>, LocalActivity, &AddressedPreview) + 'a;

type Stock<'a> = (Option<&'a Location>, &'a Dimensions, &'a str);

#[derive(Clone, Copy)]
struct Installation<'a> {
    host: Option<&'a Location>,
    peer: Option<&'a Location>,
    point: OperatingPoint<'a>,
}

/// Index the actual edges once, then subscribe each admitted inlet only
/// to its own inventory. No temperatures are copied across unrelated sites.
pub(crate) struct Parameters<'a> {
    inputs: &'a FactoryInputs<'a>,
    connected: HashMap<&'a Location, Vec<Installation<'a>>>,
    blocked: HashMap<Option<&'a Location>, Exclusions<'a>>,
    inlets: HashMap<Stock<'a>, Vec<Installation<'a>>>,
    points: AIndexSet<Resource>,
    games: HashMap<Option<&'a Location>, metatorio_core::GameState>,
    emit: &'a mut BoundPoints<'a>,
}

impl<'a> Parameters<'a> {
    pub(crate) fn new(
        inputs: &'a FactoryInputs<'a>,
        sites: &'a [Option<Location>],
        emit: &'a mut BoundPoints<'a>,
    ) -> Result<Self, String> {
        let store = inputs.store;
        let frame = inputs.frame();
        let modes = Processes::active(store);
        let active: HashSet<_> = sites.iter().flatten().collect();
        let mut connected = HashMap::<_, Vec<_>>::new();
        for edge in inputs.game.connections.iter() {
            metatorio_tasks::check_cancelled()?;
            if !active.contains(&edge.from) || !active.contains(&edge.to) {
                continue;
            }
            for row in modes.connected(&edge.relation) {
                let (key, mode) = modes.at(row).expect("bound connection index");
                if mode.check_site(Some(&edge.from)).is_ok() {
                    connected.entry(&edge.from).or_default().push(Installation {
                        host: Some(&edge.from),
                        peer: Some(&edge.to),
                        point: OperatingPoint {
                            key,
                            mode,
                            tile: None,
                        },
                    });
                }
            }
        }
        let mut this = Self {
            inputs,
            connected,
            blocked: HashMap::new(),
            inlets: HashMap::new(),
            points: Default::default(),
            games: Default::default(),
            emit,
        };
        // Includes signed orders and nonzero expression members. An
        // uncertain interval cannot serve as either of its endpoints.
        for stock in frame.balance_keys() {
            this.offer(stock);
        }
        Ok(this)
    }

    fn offer(&mut self, stock: &Resource) {
        if stock
            .flow
            .get::<Fluid>()
            .is_some_and(|f| f.temperature[0] == f.temperature[1])
        {
            self.points.insert(stock.clone());
        }
    }

    pub(crate) fn observe(&mut self, (stock, rate): (&Resource, f64)) {
        if rate > 0. {
            self.offer(stock);
        }
    }

    fn bind(
        &mut self,
        installation: Installation<'a>,
        input: Option<Temperature>,
        remote: &mut RemoteGrades,
    ) -> Result<(), String> {
        let Installation { host, peer, point } = installation;
        let input = input.map(Some);
        let row = metatorio_core::mechanic::MechanicComponents {
            peer,
            input: input.as_ref(),
            ..point.components()
        }
        .to_activity()
        .expect("bound operating point");
        let ctx = Context::new(self.inputs.store, self.inputs.cached(&mut self.games, host));
        if self
            .blocked
            .get(&host)
            .is_some_and(|excluded| excluded.find(&ctx, &row).is_some())
        {
            return Ok(());
        }
        // The same binding as delivery, including fixed legs and returns
        // which can cancel only after placement and temperature selection.
        let preview = preview_at(row.components(), &ctx, host)?
            .ok_or_else(|| format!("工作点 {} 无法展开", point.key))?;
        for (stock, rate) in &preview.net {
            self.observe((stock, *rate));
            remote.observe_bound((stock, *rate));
        }
        (self.emit)(host, point, row, &preview);
        Ok(())
    }

    fn register(
        &mut self,
        installation: Installation<'a>,
        local: &mut LocalInputs<'a>,
        remote: &mut RemoteGrades,
    ) -> Result<(), String> {
        let Some(inlet) = installation.point.mode.inlet() else {
            return self.bind(installation, None, remote);
        };
        let fluid = inlet.flow.get::<Fluid>().expect("bound fluid inlet");
        if inlet.dimensions.is_empty() {
            local.process_fluids.insert(&fluid.name);
        }
        self.inlets
            .entry((installation.host, &inlet.dimensions, &fluid.name))
            .or_default()
            .push(installation);
        Ok(())
    }

    pub(crate) fn collect(
        &mut self,
        host: Option<&'a Location>,
        options: &EnumerateOptions,
        providers: Providers<'a>,
        measured: &[&DualVar],
        remote: &mut RemoteGrades,
    ) -> Result<(), String> {
        let store = self.inputs.store;
        let project = self.inputs.rules;
        let frame = self.inputs.frame();
        let game = self.inputs.environment(host);
        let ctx = Context::new(store, &game);
        let mut local = LocalInputs::at(
            store,
            frame,
            host,
            project.planning.preserve_existing_mechanics,
        )
        .requesting(measured)
        .with_remote(remote);
        if !local.exclusions.is_empty() {
            self.blocked.insert(host, local.exclusions.clone());
        }
        for row in local.retained() {
            metatorio_tasks::check_cancelled()?;
            if let Some(preview) = preview_at(row.components(), &ctx, host)? {
                for (stock, &rate) in &preview.net {
                    self.observe((stock, rate));
                    remote.observe_bound((stock, rate));
                }
            }
        }
        let mut environment = point_environment(store, options, providers, &local);
        let mut machines = HashMap::new();
        for installation in host
            .and_then(|s| self.connected.remove(s))
            .into_iter()
            .flatten()
        {
            metatorio_tasks::check_cancelled()?;
            let point = installation.point;
            if !environment.processes.allows(point.key) {
                continue;
            }
            for tile in point.mode.tile_choices(store) {
                let point = OperatingPoint { tile, ..point };
                if point.enabled(
                    store,
                    &environment.automatic_qualities,
                    options,
                    &mut machines,
                    || &environment.site,
                ) {
                    self.register(
                        Installation {
                            point,
                            ..installation
                        },
                        &mut local,
                        remote,
                    )?;
                }
            }
        }
        visit_host(store, &ctx, options, &mut environment, |point| {
            let mode = point.mode;
            if mode.inlet().is_some() {
                return self.register(
                    Installation {
                        host,
                        peer: None,
                        point,
                    },
                    &mut local,
                    remote,
                );
            }
            if mode.addressed_ports().is_empty() && point.tile.is_none() {
                local.observe_process(store, point)?;
                for (flow, &rate) in mode.net() {
                    if rate > 0. && flow.is::<Fluid>() {
                        self.offer(&Resource {
                            location: host.cloned(),
                            flow: flow.clone(),
                            dimensions: Default::default(),
                        });
                    }
                }
            } else {
                for (stock, rate) in mode
                    .rated_on(store, host, point.tile.map(String::as_str))?
                    .net
                {
                    local.observe_placed(&stock, rate);
                    self.observe((&stock, rate));
                    remote.observe_bound((&stock, rate));
                }
            }
            Ok(())
        })?;
        if !environment.logistics_only() && !local.process_fluids.is_empty() {
            // Reuse the normal physical witnesses, including boiler limits,
            // recipe productivity and the site's actual equipment filters.
            let mut enumeration = Enumeration::for_solve();
            let mut devices = Vec::new();
            local.observe_retained(&ctx)?;
            enumerate_energy(store, &ctx, options, &environment, &local, &mut devices);
            let fuels = fluids::FuelSites::collect(store, options, &environment);
            fuels.bind(
                &ctx,
                options,
                &mut environment,
                &mut devices,
                &mut local,
                &mut enumeration,
            )?;
            families::visit_families(store, &ctx, options, &environment, |family| {
                enumeration.probe_grades(&ctx, &family, &mut local)
            })?;
            for (name, t) in local.process_grades() {
                self.offer(&Resource {
                    location: host.cloned(),
                    flow: DualVar::fluid(name.to_owned(), t.point()),
                    dimensions: Default::default(),
                });
            }
        }
        Ok(())
    }

    pub(crate) fn finish(mut self, remote: &mut RemoteGrades) -> Result<(), String> {
        // The ordered set is the queue. A cycle without a seed stays dormant;
        // converging paths and cycles reach the same point only once.
        let inlets = std::mem::take(&mut self.inlets);
        let mut cursor = 0;
        while let Some(point) = self.points.get_index(cursor).cloned() {
            cursor += 1;
            metatorio_tasks::check_cancelled()?;
            let fluid = point.flow.get::<Fluid>().expect("point inlet");
            let stock = (
                point.location.as_ref(),
                &point.dimensions,
                fluid.name.as_str(),
            );
            if let Some(installations) = inlets.get(&stock) {
                let t = fluid.temperature[0];
                for installation in installations {
                    if installation.point.mode.accepts(t) {
                        self.bind(*installation, Some(t), remote)?;
                    }
                }
            }
        }
        Ok(())
    }
}
