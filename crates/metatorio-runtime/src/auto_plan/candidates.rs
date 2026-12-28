//! Candidate generation at the legal machine-family boundary.
//!
//! A provider chooses which of the eligible *new* machine families fill
//! the user's remaining alternatives. The host keeps explicit preferences,
//! quality variants, slots, fuel choices and physical expansion in one place.
//! This same choice feeds full planning, delayed columns and recipe quotes.

use crate::auto_plan::EnumerateOptions;
use metatorio_core::{Context, IdWithQuality};
use metatorio_data::store::PrototypeRecord;
use metatorio_games::Capability;

/// Register a provider with `Provider::new::<Candidates>(...)`.
pub struct Candidates;

impl Capability for Candidates {
    const GAME: &'static str = crate::factorio::ID;
    const ID: &'static str = "candidates";
    type Provider = dyn Generator;
}

/// One craft, mining or tile extraction job at a particular site.
/// The selected preferences are already guaranteed admission.
pub struct Request<'a> {
    pub context: &'a Context<'a>,
    pub operation: PrototypeRecord<'a>,
    pub options: &'a EnumerateOptions,
    pub preferred: &'a [IdWithQuality],
    pub remaining: usize,
}

/// A feasible machine of the unpinned quality. A generator can permute
/// these tokens but cannot duplicate them or relabel another prototype.
pub struct Machine<'a> {
    pub(super) record: PrototypeRecord<'a>,
    pub(super) score: f64,
}

impl<'a> Machine<'a> {
    pub fn record(&self) -> PrototypeRecord<'a> {
        self.record
    }
    /// Original throughput / footprint heuristic for this job.
    pub fn score(&self) -> f64 {
        self.score
    }
}

/// Place the requested families in the first `request.remaining` positions.
/// Only this prefix is expanded, except for separately pinned preferences.
/// A provider must be deterministic for identical input: a thermal closure
/// and a later physical catalog can visit the same operation more than once.
pub trait Generator: Send + Sync {
    fn generate(&self, request: Request<'_>, machines: &mut [Machine<'_>]);
}

/// The standard selection preserves the historical throughput/area score.
pub struct Ranked;

/// Pair the site-specific inputs and the selected provider once for all
/// rounds of thermal closure and for its final candidate pass.
pub(crate) struct Source<'a> {
    pub(crate) inputs: super::fluids::LocalInputs<'a>,
    pub(crate) generator: &'a dyn Generator,
}

impl<'a> Source<'a> {
    pub(crate) fn standalone(inputs: super::fluids::LocalInputs<'a>) -> Self {
        Self {
            inputs,
            generator: &Ranked,
        }
    }

    pub(crate) fn factory(
        snapshot: &'a crate::solve::SolveSnapshot,
        measured: crate::analysis::metrics::MeasuredGrades<'_>,
    ) -> Result<Self, crate::RuntimeError> {
        let inputs = super::fluids::LocalInputs::factory(
            &snapshot.factory_doc,
            snapshot.selected.planning.preserve_existing_mechanics,
        )
        .requesting(measured.at(None));
        Ok(Self {
            inputs,
            generator: selected(&snapshot.games)?,
        })
    }
}

impl Default for Source<'_> {
    fn default() -> Self {
        Self::standalone(Default::default())
    }
}

pub(crate) fn selected(
    games: &metatorio_games::Games,
) -> Result<&dyn Generator, crate::RuntimeError> {
    games
        .select::<Candidates>(None)
        .map(|s| s.provider)
        .map_err(crate::RuntimeError::InvalidValue)
}

impl Generator for Ranked {
    fn generate(&self, _: Request<'_>, machines: &mut [Machine<'_>]) {
        machines.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.record.name.cmp(&b.record.name))
        });
    }
}
