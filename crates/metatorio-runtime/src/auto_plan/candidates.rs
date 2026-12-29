//! Candidate generation at the legal machine-family boundary.
//!
//! [Candidates] selects device types within the user's shortlist. [Variants]
//! contributes physical equipment families for them. The host expands slots,
//! fuel grades and other loadouts identically for full planning, delayed
//! columns and recipe quotes.

use crate::auto_plan::EnumerateOptions;
use metatorio_core::{Context, IdWithQuality};
use metatorio_data::store::PrototypeRecord;
use metatorio_games::Capability;

mod variants;
pub(super) use variants::AtSite;
pub use variants::{Equipment, Variants};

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
    pub(super) major: &'a str,
}

impl Request<'_> {
    /// Grades that would actually be expanded if this device type were
    /// selected, including contributions. A blocked default may be absent.
    pub fn grades<'m>(&'m self, machine: &'m Machine<'_>) -> impl Iterator<Item = &'m str> {
        machine
            .variants
            .iter()
            .map(|id| id.quality.as_str())
            .chain(machine.variants.is_empty().then_some(self.major))
    }
}

/// A feasible machine type with at least one available grade. A generator can permute
/// these tokens but cannot duplicate them or relabel another prototype.
pub struct Machine<'a> {
    pub(super) record: PrototypeRecord<'a>,
    pub(super) score: f64,
    // Empty is the allocation-free singleton at the default grade.
    pub(super) variants: Vec<IdWithQuality>,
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

/// Pin the complete installation once per job, including for all planets.
#[derive(Clone)]
pub(crate) struct Providers<'a> {
    pub(super) generator: &'a dyn Generator,
    pub(super) variants: Vec<(&'a str, &'a <Variants as Capability>::Provider)>,
    pub(super) processes: super::process_filters::Selection<'a>,
}

pub(crate) struct Source<'a> {
    pub(crate) inputs: super::fluids::LocalInputs<'a>,
    pub(crate) providers: Providers<'a>,
    pub(crate) selections: Option<&'a mut super::families::SelectionPool>,
}

impl<'a> Source<'a> {
    pub(crate) fn standalone(inputs: super::fluids::LocalInputs<'a>) -> Self {
        Self {
            inputs,
            selections: None,
            providers: Providers {
                generator: &Ranked,
                variants: Vec::new(),
                processes: Default::default(),
            },
        }
    }

    pub(crate) fn factory(
        snapshot: &'a crate::solve::SolveSnapshot,
        measured: crate::analysis::metrics::MeasuredGrades<'_>,
    ) -> Result<Self, crate::RuntimeError> {
        let inputs = super::fluids::LocalInputs::factory(
            &snapshot.store,
            snapshot.frame(),
            snapshot.selected.planning.preserve_existing_mechanics,
        )
        .requesting(measured.at(None));
        Ok(Self {
            inputs,
            selections: None,
            providers: selected(snapshot)?,
        })
    }
}

impl Default for Source<'_> {
    fn default() -> Self {
        Self::standalone(Default::default())
    }
}

pub(crate) fn selected(
    snapshot: &crate::ProjectSnapshot,
) -> Result<Providers<'_>, crate::RuntimeError> {
    let games = &snapshot.games;
    let generator = games
        .select::<Candidates>(None)
        .map_err(crate::RuntimeError::InvalidValue)?
        .provider;
    let variants = games
        .contributors::<Variants>()
        .map_err(crate::RuntimeError::InvalidValue)?
        .into_iter()
        .map(|s| (s.id(), s.provider))
        .collect();
    Ok(Providers {
        generator,
        variants,
        processes: super::process_filters::Selection::checked(
            &snapshot.store,
            &snapshot.selected.planning.process_filters,
        )?,
    })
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
