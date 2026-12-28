//! One universe calculation owns a single production and reachability basis.
//! Drafts resolve their own overrides. Snapshots have already resolved them
//! against the World, including siblings that share a quality limit.
//! Neither candidate rows nor temporary LP documents are settings sources.
use super::*;
use crate::analysis::metrics::MeasuredGrades;
use crate::auto_plan::{EnumerateOptions, candidates, fluids::LocalInputs};
use metatorio_core::{Accessibility, Accessible, GameState};
use std::cell::OnceCell;

pub(crate) struct UniverseInputs<'a> {
    store: &'a PrototypeStore,
    pub(super) project_id: ProjectId,
    project: &'a crate::ResolvedSettings,
    universe: &'a UniverseDocument,
    accessibility: &'a Accessibility,
    base: OnceCell<GameState>,
    games: Option<&'a metatorio_games::Games>,
}

impl crate::solve::UniverseSnapshot {
    pub(crate) fn universe_inputs<'a>(&'a self, access: &'a Accessibility) -> UniverseInputs<'a> {
        let mut inputs = UniverseInputs::selected(
            &self.store,
            self.project,
            &self.selected,
            &self.universe_doc,
            access,
        );
        inputs.games = Some(&self.games);
        inputs
    }

    /// Expand the captured rows with the same effective settings as solve_with.
    pub fn preview(&self) -> UniversePreview {
        self.preview_with(&self.resolve_accessibility())
    }

    /// Use this snapshot's resolved reachability. A host can return a cold
    /// computation to its guarded cache after the preview worker completes.
    pub fn preview_with(&self, accessibility: &Accessibility) -> UniversePreview {
        super::preview_selected(&self.universe_inputs(accessibility))
    }
}

impl<'a> UniverseInputs<'a> {
    pub(crate) fn selected(
        store: &'a PrototypeStore,
        project_id: ProjectId,
        project: &'a crate::ResolvedSettings,
        universe: &'a UniverseDocument,
        accessibility: &'a Accessibility,
    ) -> Self {
        Self {
            store,
            project_id,
            project,
            universe,
            accessibility,
            base: OnceCell::new(),
            games: None,
        }
    }

    pub(crate) fn parts(
        &self,
    ) -> (
        &'a PrototypeStore,
        &'a crate::ResolvedSettings,
        &'a UniverseDocument,
        &'a Accessibility,
    ) {
        (self.store, self.project, self.universe, self.accessibility)
    }

    pub(crate) fn base(&self) -> &GameState {
        self.base
            .get_or_init(|| self.project.game_state(self.store, self.accessibility))
    }

    /// Transfer the cold solve's production basis to a numeric template.
    /// A universe with only transfers or prices may not have needed it yet.
    pub(crate) fn into_game(self) -> GameState {
        self.base
            .into_inner()
            .unwrap_or_else(|| self.project.game_state(self.store, self.accessibility))
    }

    pub(crate) fn qualities(&self) -> &[String] {
        let base = self.base();
        &base.qualities[..=base.max_quality]
    }

    pub(crate) fn sites<'s>(
        &'s self,
        measured: MeasuredGrades<'s>,
    ) -> Result<CandidateSites<'s>, crate::RuntimeError> {
        // Public low-level calls with a standalone DTO have no host.
        // A bound snapshot must always use its own captured registry.
        let generator = match self.games {
            Some(games) => candidates::selected(games)?,
            None => &candidates::Ranked,
        };
        Ok(CandidateSites {
            generator,
            inputs: self,
            measured,
            options: crate::solve::planning_options(self.base(), self.project, self.accessibility),
        })
    }

    pub(super) fn cached<'g, 'loc>(
        &self,
        games: &'g mut HashMap<&'loc Location, GameState>,
        location: &'loc Location,
    ) -> &'g GameState {
        games
            .entry(location)
            .or_insert_with(|| game_at(self.store, self.base(), location))
    }
}

pub(super) fn game_at(store: &PrototypeStore, base: &GameState, location: &Location) -> GameState {
    let (planet, surface) = environment_for(location);
    let mut game = base.clone();
    apply_environment_to_game_state(store, &mut game, planet, surface);
    game
}

/// Full enumeration and pricing walk identical sites in catalog order.
/// The potentially large machine and module lists are copied once per search.
pub(crate) struct CandidateSites<'a> {
    inputs: &'a UniverseInputs<'a>,
    generator: &'a dyn candidates::Generator,
    options: EnumerateOptions,
    measured: MeasuredGrades<'a>,
}

impl CandidateSites<'_> {
    pub(crate) fn locations(&self) -> Vec<Location> {
        let (store, _, _, access) = self.inputs.parts();
        store
            .group(PrototypeGroup::Planet)
            .filter(|record| access.is_accessible(&Accessible::Planet(record.name.clone())))
            .map(|record| Location::planet(record.name.clone()))
            .chain(std::iter::once(Location::Space))
            .collect()
    }

    pub(crate) fn at(
        &mut self,
        location: &Location,
    ) -> (GameState, &EnumerateOptions, candidates::Source<'_>) {
        let (store, project, universe, _) = self.inputs.parts();
        let (planet, surface) = environment_for(location);
        self.options.planet = planet.map(str::to_owned);
        self.options.surface = surface.map(str::to_owned);
        let local = LocalInputs::universe(
            universe,
            location,
            project.planning.preserve_existing_mechanics,
        )
        .requesting(self.measured.at(Some(location)));
        (
            game_at(store, self.inputs.base(), location),
            &self.options,
            candidates::Source {
                generator: self.generator,
                inputs: local,
            },
        )
    }
}
