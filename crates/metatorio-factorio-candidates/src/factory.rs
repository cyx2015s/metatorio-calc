//! Bind placement and inventory once for previews, searches and pricing.
//! Domain decisions happen here before any sparse balance or LP is built.
use crate::{
    EnumerateOptions, Enumeration, equipment,
    families::SelectionPool,
    fluids::{LocalInputs, RemoteGrades},
    lifts::Lifts,
    parameters::{Instances, Parameters},
    routes::RouteIndex,
};
use metatorio_core::{
    Accessibility, Context, DualVar, GameState, Location, PlanColumn, Resource,
    dual_var::role as port,
};
use metatorio_data::store::{PrototypeGroup, PrototypeStore};
use metatorio_factorio_model::{
    FactoryEnvironment, FactoryFrame, MechanicId, ProjectId, RuntimeError,
    budget::{Budget, Indicator, Measure},
    check_solve_cancelled,
};
use metatorio_games::Games;
use std::{borrow::Cow, cell::OnceCell, collections::HashMap};

/// temperature. Index the referenced keys once, even for many planets. A
/// supply measurement prices existing sources and never requests a step.
#[derive(Default)]
pub struct MeasuredGrades<'a>(metatorio_sparse::AIndexMap<Option<&'a Location>, Vec<&'a DualVar>>);

impl<'a> MeasuredGrades<'a> {
    fn locations(&self) -> impl Iterator<Item = &'a Location> + '_ {
        self.0.keys().filter_map(|k| *k)
    }
    fn includes_local(&self) -> bool {
        self.0.contains_key(&None)
    }
    pub fn saved(limits: &'a [Budget]) -> Self {
        Self::new(limits.iter().map(|b| &b.metric))
    }

    pub fn new(metrics: impl Iterator<Item = &'a Indicator>) -> Self {
        let mut flows = Self::default();
        for metric in metrics {
            for site in metric.locations() {
                flows.0.entry(Some(site)).or_default();
            }
            let Indicator::Linear(definition) = metric else {
                continue;
            };
            for term in &definition.terms {
                flows.0.entry(term.location.as_ref()).or_default();
                if !term.dimensions.is_empty() {
                    continue;
                }
                let key = match &term.measure {
                    Measure::NetInput(key) if key.is::<port::HeatAt>() => key,
                    Measure::NetInput(key) | Measure::NetOutput(key)
                        if key
                            .get::<port::Fluid>()
                            .is_some_and(|f| f.temperature[0] == f.temperature[1]) =>
                    {
                        key
                    }
                    _ => continue,
                };
                flows.0.entry(term.location.as_ref()).or_default().push(key);
            }
        }
        flows
    }

    fn at<'s>(&'s self, site: Option<&'s Location>) -> &'s [&'s DualVar] {
        self.0.get(&site).map(Vec::as_slice).unwrap_or_default()
    }
}

/// Shared catalogue, resolved policy and physical rows for one factory.
/// No reference to the live editor, a solver session or a solution.
pub struct FactoryInputs<'a> {
    pub project: ProjectId,
    pub store: &'a PrototypeStore,
    pub rules: metatorio_factorio_model::FactoryRules<'a>,
    pub access: &'a Accessibility,
    pub game: GameState,
    games: &'a Games,
    source: &'a FactoryFrame,
    bound: Cow<'a, FactoryFrame>,
    lifts: OnceCell<Lifts>,
}

impl<'a> FactoryInputs<'a> {
    pub fn bind(
        project: ProjectId,
        games: &'a Games,
        store: &'a PrototypeStore,
        rules: metatorio_factorio_model::FactoryRules<'a>,
        frame: &'a FactoryFrame,
        access: &'a Accessibility,
        game: GameState,
    ) -> Self {
        Self {
            project,
            games,
            store,
            rules,
            access,
            game,
            source: frame,
            bound: frame.bound(),
            lifts: OnceCell::new(),
        }
    }

    pub fn games(&self) -> &'a Games {
        self.games
    }

    /// Original placements, including any rows inheriting their factory's home.
    pub fn source(&self) -> &'a FactoryFrame {
        self.source
    }

    /// Physical placements used by enumeration, balances and pricing.
    pub fn frame(&self) -> &FactoryFrame {
        &self.bound
    }

    pub fn lifts(&self) -> &Lifts {
        self.lifts
            .get_or_init(|| Lifts::compile(self.store, self.frame()))
    }
    pub fn plan_frame(
        &self,
        rows: metatorio_factorio_model::MechanicRows<metatorio_factorio_model::ProductionEntry>,
    ) -> FactoryFrame {
        self.frame()
            .planned(rows, self.rules.planning.preserve_existing_mechanics)
    }

    /// Prepare exactly the same site set, grades and product domains for
    /// physical enumeration and delayed pricing. A recipe-only quote never
    /// creates the transport product.
    pub fn search<'s>(&'s self, measured: MeasuredGrades<'s>) -> Result<Search<'s>, RuntimeError> {
        self.prepare(measured, false)
    }

    fn prepare<'s>(
        &'s self,
        measured: MeasuredGrades<'s>,
        recipes_only: bool,
    ) -> Result<Search<'s>, RuntimeError> {
        let mut rows = Instances::default();
        let mut search = self.discover(measured, recipes_only, &mut |host, point, _| {
            rows.entry(host.cloned()).or_default().push(point);
        })?;
        search.sites.instances = rows;
        Ok(search)
    }

    fn discover<'s>(
        &'s self,
        measured: MeasuredGrades<'s>,
        recipes_only: bool,
        emit: &mut crate::parameters::BoundPoints<'_, 's>,
    ) -> Result<Search<'s>, RuntimeError> {
        let providers =
            equipment::selected(self.games, self.store, &self.rules.planning.process_filters)?;
        if let Some(links) = &self.rules.planning.orbital_links {
            let store = self.store;
            for link in links {
                metatorio_factorio_model::validate::validate_location(Some(store), &link.ground)?;
                metatorio_factorio_model::validate::validate_location(Some(store), &link.platform)?;
                link.view()
                    .check()
                    .map_err(metatorio_factorio_model::RuntimeError::InvalidValue)?;
            }
        }

        let mut sites = CandidateSites {
            inputs: self,
            providers,
            measured,
            options: self.options(),
            selections: SelectionPool::default(),
            remote: RemoteGrades::default(),
            instances: Instances::default(),
        };
        let locations = sites.locations()?;
        let routes = if recipes_only {
            RouteIndex::default()
        } else {
            sites.routes(&locations)?
        };
        sites.prepare_parameters(&locations, routes.fixed_materials(), emit)?;
        Ok(Search {
            locations,
            routes,
            sites,
        })
    }

    fn options(&self) -> EnumerateOptions {
        let effective = self.rules;
        let game = &self.game;
        EnumerateOptions {
            ignore_surface_conditions: effective.planning.ignore_surface_conditions,
            alternative_count: effective.planning.alternative_count,
            machine_preferences: effective.planning.machine_preferences.clone(),
            enumerate_modules: effective.planning.enumerate_modules.clone(),
            enumerate_beacons: effective.planning.enumerate_beacons.clone(),
            quality_limit: game.max_quality,
            major_quality: game.quality_level(effective.major_quality),
            planet: None,
            surface: None,
            accessibility: Some(self.access.clone()),
        }
    }

    pub fn environment(&self, site: Option<&Location>) -> GameState {
        match site {
            Some(location) => self.game.at(self.store, location),
            None => {
                with_factory_environment(self.store, &self.frame().environment, self.game.clone())
            }
        }
    }

    pub fn cached<'g, 'loc>(
        &self,
        games: &'g mut HashMap<Option<&'loc Location>, GameState>,
        location: Option<&'loc Location>,
    ) -> &'g GameState {
        games
            .entry(location)
            .or_insert_with(|| self.environment(location))
    }
}

pub struct Search<'a> {
    pub locations: Vec<Option<Location>>,
    pub routes: RouteIndex,
    pub sites: CandidateSites<'a>,
}

/// Full enumeration and pricing walk identical sites in catalog order.
/// The potentially large machine and module lists are copied once per search.
pub struct CandidateSites<'a> {
    inputs: &'a FactoryInputs<'a>,
    providers: equipment::Providers<'a>,
    options: EnumerateOptions,
    measured: MeasuredGrades<'a>,
    selections: SelectionPool,
    remote: RemoteGrades,
    instances: Instances<'a>,
}

impl<'s> CandidateSites<'s> {
    /// The same host/peer bindings feed full enumeration, the pricing
    /// index and any thermal controls on the fixed ports. Observe fixed
    /// flows once per declared installation, not per parcel.
    fn routes(
        &mut self,
        locations: &[Option<Location>],
    ) -> Result<RouteIndex, metatorio_factorio_model::RuntimeError> {
        let index = RouteIndex::for_sites(self.inputs, locations, &self.options, |key| {
            self.providers.allows(key)
        })
        .map_err(metatorio_factorio_model::RuntimeError::InvalidValue)?;
        for term in index.fixed_materials() {
            self.remote.observe_bound(term);
        }
        Ok(index)
    }

    fn prepare_parameters<'a>(
        &mut self,
        locations: &[Option<Location>],
        fixed: impl Iterator<Item = (&'a Resource, f64)>,
        emit: &mut crate::parameters::BoundPoints<'_, 's>,
    ) -> Result<(), metatorio_factorio_model::RuntimeError> {
        use metatorio_factorio_model::RuntimeError::InvalidValue;
        if !metatorio_core::Processes::active(self.inputs.store)
            .needs_bindings(&self.inputs.game.connections)
        {
            return Ok(());
        }
        let mut parameters = Parameters::new(self.inputs, locations, emit).map_err(InvalidValue)?;
        for term in fixed {
            parameters.observe(term);
        }
        for site in locations {
            metatorio_factorio_model::check_solve_cancelled()?;
            let location = site.as_ref();
            self.select_environment(location);
            parameters
                .collect(
                    location,
                    &self.options,
                    self.providers.clone(),
                    self.measured.at(location),
                    &mut self.remote,
                )
                .map_err(InvalidValue)?;
        }
        parameters.finish(&mut self.remote).map_err(InvalidValue)
    }

    fn locations(
        &mut self,
    ) -> Result<Vec<Option<Location>>, metatorio_factorio_model::RuntimeError> {
        let store = self.inputs.store;
        let effective = self.inputs.rules;
        let scope = self.inputs.frame();
        let access = self.inputs.access;
        let mut locations = metatorio_sparse::AIndexSet::default();
        let home = scope.environment.default_location();
        if !scope.discover_sites
            || home.is_some()
            || scope
                .mechanics
                .iter()
                .any(|m| m.mechanic.location().is_none())
            || scope.balance_keys().any(|k| k.location.is_none())
            || self.measured.includes_local()
        {
            // The user's own environment exists even in a partial catalog.
            locations.insert(home);
        }
        if scope.discover_sites {
            locations.extend(
                store
                    .group(PrototypeGroup::Planet)
                    .filter(|record| access.contains_entity(record.id()))
                    .map(|record| Some(Location::planet(record.name.clone()))),
            );
            locations.insert(Some(Location::space()));
        }
        let links = effective.planning.orbital_links.iter().flatten();
        let declared = scope
            .discover_sites
            .then(|| metatorio_core::Processes::modes(store))
            .into_iter()
            .flatten()
            .filter(|(_, mode)| mode.discovered(store, access))
            .flat_map(|(_, mode)| mode.declared_sites());
        for site in scope
            .inventory_sites(store)
            .chain(self.measured.locations())
            .chain(links.flat_map(|l| [&l.ground, &l.platform]))
            .chain(
                self.inputs
                    .game
                    .connections
                    .iter()
                    .flat_map(|edge| [&edge.from, &edge.to]),
            )
            .chain(metatorio_core::Processes::active(store).project_sites())
            .chain(declared)
        {
            if site.accessible(store, access) {
                locations.insert(Some(site.clone()));
            }
        }
        if metatorio_core::Processes::active(store).has_remote_fluids() {
            let mut remote = RemoteGrades::default();
            for site in &locations {
                metatorio_factorio_model::check_solve_cancelled()?;
                let (game, options, source) = self.at(site.as_ref());
                remote
                    .collect(store, &Context::new(store, &game), options, source)
                    .map_err(metatorio_factorio_model::RuntimeError::InvalidValue)?;
            }
            self.remote = remote;
        }
        Ok(locations.into_iter().collect())
    }

    fn select_environment(&mut self, location: Option<&Location>) {
        let universe = self.inputs.frame();
        let (planet, surface) = location.map(Location::environment).unwrap_or_else(|| {
            (
                universe.environment.planet.as_deref(),
                universe.environment.surface.as_deref(),
            )
        });
        self.options.planet = planet.map(str::to_owned);
        self.options.surface = surface.map(str::to_owned);
    }

    pub fn at(
        &mut self,
        location: Option<&Location>,
    ) -> (GameState, &EnumerateOptions, equipment::Source<'_, 's>) {
        self.select_environment(location);
        let store = self.inputs.store;
        let project = self.inputs.rules;
        let universe = self.inputs.frame();
        let local = LocalInputs::at(
            store,
            universe,
            location,
            project.planning.preserve_existing_mechanics,
        )
        .requesting(self.measured.at(location))
        .with_remote(&self.remote);
        let bound = self
            .instances
            .get(&local.placement)
            .map(Vec::as_slice)
            .unwrap_or_default();
        (
            self.inputs.environment(location),
            &self.options,
            equipment::Source {
                bound,
                providers: self.providers.clone(),
                inputs: local,
                selections: Some(&mut self.selections),
            },
        )
    }
}

pub fn with_factory_environment(
    store: &PrototypeStore,
    environment: &FactoryEnvironment,
    mut game: GameState,
) -> GameState {
    game.bind_environment(
        store,
        environment.planet.as_deref(),
        environment.surface.as_deref(),
    );
    game
}

impl FactoryInputs<'_> {
    /// The same pass computes the grade closure and feeds a consumer.
    /// The recommendation path needs neither a second physical expansion
    /// nor a retained list of all concrete activities.
    pub fn visit_process_bindings(
        &self,
        request: &Resource,
        visit: &mut dyn FnMut(
            &metatorio_core::ProcessKey,
            metatorio_core::process::PortBinding<'_>,
        ),
    ) -> Result<(), RuntimeError> {
        use metatorio_core::process::PortBinding;
        self.discover(
            MeasuredGrades::saved(&self.frame().budgets),
            false,
            &mut |host, point, preview| {
                visit(
                    point.key,
                    PortBinding::placed(request, point.mode, host, point.components(), preview),
                )
            },
        )
        .map(drop)
    }

    pub fn enumerate_frame(
        &self,
        measured: MeasuredGrades<'_>,
        enumeration: &mut Enumeration,
    ) -> Result<(FactoryFrame, Vec<String>), RuntimeError> {
        let (entries, notes) = self.enumerate(measured, enumeration)?;
        Ok((self.plan_frame(entries.into()), notes))
    }
    /// Index-only searches retain physical order without preparing LP rows.
    pub fn enumerate(
        &self,
        measured: MeasuredGrades<'_>,
        enumeration: &mut Enumeration,
    ) -> Result<(Vec<metatorio_factorio_model::ProductionEntry>, Vec<String>), RuntimeError> {
        let store = self.store;
        let effective = self.rules;
        let universe_doc = self.frame();
        let recipes_only = enumeration.recipes_only();
        use metatorio_factorio_model::ProductionEntry;
        metatorio_factorio_model::validate::profile::frame_profile(
            store,
            self.source(),
            !recipes_only && effective.planning.preserve_existing_mechanics,
        )?;

        let Search {
            locations,
            routes,
            mut sites,
        } = self.prepare(measured, recipes_only)?;
        routes
            .check_prices(|_| Ok(()))
            .map_err(RuntimeError::InvalidValue)?;
        let mut entries = Vec::new();
        let mut coverage = crate::CandidateCoverage::default();
        let mut next_mechanic = 1u64;
        for location in &locations {
            check_solve_cancelled()?;
            let (game, options, local) = sites.at(location.as_ref());
            let context = Context::new(store, &game);
            let candidates = crate::enumerate_with_inputs(
                store,
                &context,
                options,
                enumeration,
                local,
                location.as_ref(),
            )
            .map_err(RuntimeError::InvalidValue)?;
            coverage.merge(candidates.coverage);
            for mechanic in candidates.mechanics {
                let id = MechanicId(next_mechanic);
                next_mechanic += 1;
                let located = PlanColumn::placed(mechanic, location.clone());
                entries.push(ProductionEntry {
                    id,
                    enabled: true,
                    mechanic: located,
                });
            }
            if let Some(location) = location.as_ref() {
                for cargo in routes.at(location) {
                    if next_mechanic % 1024 == 0 {
                        check_solve_cancelled()?;
                    }
                    entries.push(ProductionEntry {
                        id: MechanicId(next_mechanic),
                        enabled: true,
                        mechanic: cargo,
                    });
                    next_mechanic += 1;
                }
            }
            if let Some(index) = enumeration.prices_mut() {
                index.align_direct(next_mechanic as usize)?;
            }
        }
        if !recipes_only && effective.planning.preserve_existing_mechanics {
            let ctx = Context::new(store, &self.game);
            for mechanic in metatorio_factorio_model::plan::existing::additional_located(
                &ctx,
                universe_doc,
                &entries,
            ) {
                if let Some(index) = enumeration.prices_mut() {
                    index.record_manual(Some((mechanic.location(), &mechanic.activity)))?;
                }
                let id = MechanicId(next_mechanic);
                next_mechanic += 1;
                entries.push(ProductionEntry {
                    id,
                    enabled: true,
                    mechanic,
                });
            }
        }
        enumeration.append(next_mechanic, |id, location, mechanic| {
            entries.push(ProductionEntry {
                id,
                enabled: true,
                mechanic: PlanColumn::placed(mechanic, location.cloned()),
            });
        })?;
        check_solve_cancelled()?;
        let notes = coverage.plan_notices(!entries.is_empty());
        Ok((entries, notes))
    }
}
