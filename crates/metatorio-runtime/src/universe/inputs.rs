//! One universe calculation owns a single production and reachability basis.
//! Drafts resolve their own overrides. Snapshots have already resolved them
//! against the World, including siblings that share a quality limit.
//! Neither candidate rows nor temporary LP documents are settings sources.
use super::*;
use crate::analysis::metrics::MeasuredGrades;
use crate::auto_plan::{
    EnumerateOptions, candidates, families::SelectionPool, fluids::LocalInputs,
};
use metatorio_core::{Accessibility, Accessible, GameState};
use std::cell::OnceCell;

pub(crate) struct UniverseInputs<'a> {
    pub(super) snapshot: &'a crate::ProjectSnapshot,
    universe: &'a UniverseFrame,
    base: OnceCell<GameState>,
    lifts: OnceCell<crate::solve::rockets::Lifts>,
}

impl crate::solve::UniverseSnapshot {
    pub(crate) fn universe_inputs(&self) -> UniverseInputs<'_> {
        UniverseInputs::new(self, self.frame())
    }

    /// Expand exactly the captured rows and effective research used by solve().
    pub fn preview(&self) -> UniversePreview {
        super::preview_selected(&self.universe_inputs())
    }
}

impl<'a> UniverseInputs<'a> {
    pub(crate) fn new(snapshot: &'a crate::ProjectSnapshot, universe: &'a UniverseFrame) -> Self {
        Self {
            snapshot,
            universe,
            base: OnceCell::new(),
            lifts: OnceCell::new(),
        }
    }

    pub(crate) fn parts(
        &self,
    ) -> (
        &'a PrototypeStore,
        &'a crate::ResolvedSettings,
        &'a UniverseFrame,
        &'a Accessibility,
    ) {
        (
            &self.snapshot.store,
            &self.snapshot.selected,
            self.universe,
            self.snapshot.resolve_accessibility(),
        )
    }

    pub(crate) fn plan_frame(
        &self,
        rows: crate::document::MechanicRows<crate::UniverseMechanicEntry>,
    ) -> UniverseFrame {
        self.universe.planned(
            rows,
            self.snapshot.selected.planning.preserve_existing_mechanics,
        )
    }

    pub(crate) fn lifts(&self) -> &crate::solve::rockets::Lifts {
        self.lifts.get_or_init(|| {
            crate::solve::rockets::Lifts::compile(&self.snapshot.store, self.universe)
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

    pub(crate) fn qualities(&self) -> &[String] {
        let base = self.base();
        &base.qualities[..=base.max_quality]
    }

    pub(crate) fn sites<'s>(
        &'s self,
        measured: MeasuredGrades<'s>,
    ) -> Result<CandidateSites<'s>, crate::RuntimeError> {
        let providers = candidates::selected(&self.snapshot.games)?;
        Ok(CandidateSites {
            providers,
            inputs: self,
            measured,
            options: crate::solve::planning_options(self.snapshot, self.base()),
            selections: SelectionPool::default(),
        })
    }

    pub(super) fn cached<'g, 'loc>(
        &self,
        games: &'g mut HashMap<&'loc Location, GameState>,
        location: &'loc Location,
    ) -> &'g GameState {
        games
            .entry(location)
            .or_insert_with(|| game_at(&self.snapshot.store, self.base(), location))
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
    providers: candidates::Providers<'a>,
    options: EnumerateOptions,
    measured: MeasuredGrades<'a>,
    selections: SelectionPool,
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
            store,
            universe,
            location,
            project.planning.preserve_existing_mechanics,
        )
        .requesting(self.measured.at(Some(location)));
        (
            game_at(store, self.inputs.base(), location),
            &self.options,
            candidates::Source {
                providers: self.providers.clone(),
                inputs: local,
                selections: Some(&mut self.selections),
            },
        )
    }
}
