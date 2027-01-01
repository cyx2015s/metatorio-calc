//! One universe calculation owns a single production and reachability basis.
//! Drafts resolve their own overrides. Snapshots have already resolved them
//! against the World, including siblings that share a quality limit.
//! Neither candidate rows nor temporary LP documents are settings sources.
use super::*;
use crate::analysis::metrics::MeasuredGrades;
use crate::auto_plan::{
    EnumerateOptions, candidates,
    families::SelectionPool,
    fluids::{LocalInputs, RemoteGrades},
    parameters::{Instances, Parameters},
};
use metatorio_core::{Accessibility, GameState};
use std::cell::OnceCell;

pub(crate) struct UniverseInputs<'a> {
    pub(super) snapshot: &'a crate::ProjectSnapshot,
    universe: std::borrow::Cow<'a, FactoryFrame>,
    base: OnceCell<GameState>,
    lifts: OnceCell<crate::solve::rockets::Lifts>,
}

impl crate::FactorySnapshot {
    pub(crate) fn universe_inputs(&self) -> UniverseInputs<'_> {
        UniverseInputs::new(self, self.frame())
    }

    /// Expand exactly the captured rows and effective research used by solve().
    pub fn preview(&self) -> UniversePreview {
        super::preview_selected(&self.universe_inputs())
    }

    /// Visit the same concrete connection and temperature choices used by
    /// planning. The callback can stop early without constructing an LP.
    pub fn visit_process_instances(
        &self,
        mut visit: impl FnMut(Option<&Location>, &metatorio_core::LocalActivity) -> bool,
    ) -> Result<(), crate::RuntimeError> {
        if !metatorio_core::Processes::active(&self.store).has_parameters() {
            return Ok(());
        }
        let inputs = self.universe_inputs();
        let mut sites = inputs.sites(MeasuredGrades::saved(&inputs.parts().2.budgets))?;
        let locations = sites.locations()?;
        sites.routes(&locations)?;
        for site in locations {
            if let Some(rows) = sites.instances.get(&site) {
                for row in rows {
                    if !visit(site.as_ref(), row) {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
}

impl<'a> UniverseInputs<'a> {
    pub(crate) fn new(snapshot: &'a crate::ProjectSnapshot, universe: &'a FactoryFrame) -> Self {
        Self {
            snapshot,
            universe: universe.bound(),
            base: OnceCell::new(),
            lifts: OnceCell::new(),
        }
    }

    pub(crate) fn parts(
        &self,
    ) -> (
        &'a PrototypeStore,
        &'a crate::ResolvedSettings,
        &FactoryFrame,
        &'a Accessibility,
    ) {
        (
            &self.snapshot.store,
            &self.snapshot.selected,
            &self.universe,
            self.snapshot.resolve_accessibility(),
        )
    }

    pub(crate) fn plan_frame(
        &self,
        rows: crate::document::MechanicRows<crate::ProductionEntry>,
    ) -> FactoryFrame {
        self.universe.planned(
            rows,
            self.snapshot.selected.planning.preserve_existing_mechanics,
        )
    }

    pub(crate) fn lifts(&self) -> &crate::solve::rockets::Lifts {
        self.lifts.get_or_init(|| {
            crate::solve::rockets::Lifts::compile(&self.snapshot.store, &self.universe)
        })
    }

    pub(crate) fn base(&self) -> &GameState {
        self.base.get_or_init(|| self.snapshot.base_game_state())
    }

    /// Transfer the cold solve's production basis to a numeric template.
    /// A universe with only transfers or prices may not have needed it yet.
    pub(crate) fn into_game(self) -> GameState {
        self.base
            .into_inner()
            .unwrap_or_else(|| self.snapshot.base_game_state())
    }

    pub(crate) fn sites<'s>(
        &'s self,
        measured: MeasuredGrades<'s>,
    ) -> Result<CandidateSites<'s>, crate::RuntimeError> {
        let providers = candidates::selected(self.snapshot)?;
        if let Some(links) = &self.snapshot.selected.planning.orbital_links {
            let store = &self.snapshot.store;
            for link in links {
                crate::validate::validate_location(Some(store), &link.ground)?;
                crate::validate::validate_location(Some(store), &link.platform)?;
                link.view()
                    .check()
                    .map_err(crate::RuntimeError::InvalidValue)?;
            }
        }
        Ok(CandidateSites {
            providers,
            inputs: self,
            measured,
            options: crate::solve::planning_options(self.snapshot, self.base()),
            selections: SelectionPool::default(),
            remote: RemoteGrades::default(),
            instances: Instances::default(),
        })
    }

    pub(crate) fn environment(&self, site: Option<&Location>) -> GameState {
        match site {
            Some(location) => game_at(&self.snapshot.store, self.base(), location),
            None => crate::solve::with_factory_environment(
                &self.snapshot.store,
                &self.universe.environment,
                self.base().clone(),
            ),
        }
    }

    pub(crate) fn cached<'g, 'loc>(
        &self,
        games: &'g mut HashMap<Option<&'loc Location>, GameState>,
        location: Option<&'loc Location>,
    ) -> &'g GameState {
        games
            .entry(location)
            .or_insert_with(|| self.environment(location))
    }
}

pub(crate) fn game_at(store: &PrototypeStore, base: &GameState, location: &Location) -> GameState {
    let (planet, surface) = location.environment();
    let mut game = base.clone();
    apply_environment_to_game_state(store, &mut game, planet, surface);
    game
}

/// Full enumeration and pricing walk identical sites in catalog order.
/// The potentially large machine and module lists are copied once per search.
pub(crate) struct CandidateSites<'a> {
    inputs: &'a UniverseInputs<'a>,
    providers: candidates::Providers<'a>,
    options: EnumerateOptions,
    measured: MeasuredGrades<'a>,
    selections: SelectionPool,
    remote: RemoteGrades,
    instances: Instances,
}

impl CandidateSites<'_> {
    /// The same host/peer bindings feed full enumeration, the pricing
    /// index and any thermal controls on the fixed ports. Observe fixed
    /// flows once per declared installation, not per parcel.
    pub(crate) fn routes(
        &mut self,
        locations: &[Option<Location>],
    ) -> Result<routes::RouteIndex, crate::RuntimeError> {
        let index = routes::RouteIndex::for_sites(self.inputs, locations, &self.options, |key| {
            self.providers.allows(key)
        })
        .map_err(crate::RuntimeError::InvalidValue)?;
        for term in index.fixed_materials() {
            self.remote.observe_bound(term);
        }
        self.prepare_parameters(locations, index.fixed_materials())?;
        Ok(index)
    }

    pub(crate) fn prepare_parameters<'a>(
        &mut self,
        locations: &[Option<Location>],
        fixed: impl Iterator<Item = (&'a Resource, f64)>,
    ) -> Result<(), crate::RuntimeError> {
        use crate::RuntimeError::InvalidValue;
        if !metatorio_core::Processes::active(&self.inputs.snapshot.store).has_parameters() {
            return Ok(());
        }
        let mut parameters = Parameters::new(self.inputs, locations).map_err(InvalidValue)?;
        for term in fixed {
            parameters.observe(term);
        }
        for site in locations {
            crate::solve::check_solve_cancelled()?;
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
        self.instances = parameters.finish(&mut self.remote).map_err(InvalidValue)?;
        Ok(())
    }

    pub(crate) fn locations(&mut self) -> Result<Vec<Option<Location>>, crate::RuntimeError> {
        let (store, effective, scope, access) = self.inputs.parts();
        let mut locations = metatorio_solver::AIndexSet::default();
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
            .mechanics
            .iter()
            .flat_map(|m| m.mechanic.inventory_sites(store))
            .chain(&scope.retained)
            .chain(scope.balance_keys().filter_map(|k| k.location.as_ref()))
            .chain(self.measured.locations())
            .chain(links.flat_map(|l| [&l.ground, &l.platform]))
            .chain(
                self.inputs
                    .base()
                    .connections
                    .iter()
                    .flat_map(|edge| [&edge.from, &edge.to]),
            )
            .chain(declared)
        {
            if site.accessible(store, access) {
                locations.insert(Some(site.clone()));
            }
        }
        if metatorio_core::Processes::active(store).has_remote_fluids() {
            let mut remote = RemoteGrades::default();
            for site in &locations {
                crate::solve::check_solve_cancelled()?;
                let (_, options, source) = self.at(site.as_ref());
                remote
                    .collect(store, options, access, source)
                    .map_err(crate::RuntimeError::InvalidValue)?;
            }
            self.remote = remote;
        }
        Ok(locations.into_iter().collect())
    }

    fn select_environment(&mut self, location: Option<&Location>) {
        let universe = self.inputs.parts().2;
        let (planet, surface) = location.map(Location::environment).unwrap_or_else(|| {
            (
                universe.environment.planet.as_deref(),
                universe.environment.surface.as_deref(),
            )
        });
        self.options.planet = planet.map(str::to_owned);
        self.options.surface = surface.map(str::to_owned);
    }

    pub(crate) fn at(
        &mut self,
        location: Option<&Location>,
    ) -> (GameState, &EnumerateOptions, candidates::Source<'_>) {
        self.select_environment(location);
        let (store, project, universe, _) = self.inputs.parts();
        let mut local = LocalInputs::at(
            store,
            universe,
            location,
            project.planning.preserve_existing_mechanics,
        )
        .requesting(self.measured.at(location))
        .with_remote(&self.remote);
        if let Some(rows) = self.instances.get(&local.placement) {
            local.instances = rows;
        }
        (
            self.inputs.environment(location),
            &self.options,
            candidates::Source {
                providers: self.providers.clone(),
                inputs: local,
                selections: Some(&mut self.selections),
            },
        )
    }
}
