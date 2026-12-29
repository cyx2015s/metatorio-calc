//! Optional search over the native alternatives, before constructing LP
//! columns. Providers choose representatives. Only the game can certify
//! that excluding a physical alternative preserves every order's optimum.

use super::Document;
use crate::{Exclusion, LOADER_ID, Mixer, Project};
use ecs_app::App;
use metatorio_games::{Capability, Operation, Provider, Selected};
use metatorio_tasks::check_cancelled;
use serde::Serialize;
use std::{collections::BTreeSet, sync::Arc};

/// The slice contains only physically eligible machines and already
/// respects manual selection. Indices are local to this callback.
pub struct Candidates;

impl Capability for Candidates {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "candidates";
    type Provider = dyn Fn(&[Mixer<'_>]) -> Result<Selection, String> + Send + Sync;
}

pub enum Selection {
    /// Keep every eligible machine, without allocating an identity map.
    All,
    /// Entry i is the retained mixer that can replace mixer i. A retained
    /// mixer names itself. Chains, cycles and incomplete maps are errors.
    Representatives(Vec<usize>),
}

pub fn install(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Candidates>(
            "all",
            "全部可用设备",
            "保留通过热模式、端口和手选条件的每台设备",
            Arc::new(|_| Ok(Selection::All)),
        )
        .preferred(),
    );
}

impl Mixer<'_> {
    /// One-for-one substitution in this model only. All material terms
    /// (including fuel) stay identical and the sole capacity coefficient
    /// cannot increase. There are no individual mixer bounds or budgets.
    /// Adding either requires extending this proof before allowing pruning.
    pub fn can_replace(&self, other: &Self) -> bool {
        std::ptr::eq(self.project, other.project)
            && self.machine.speed == other.machine.speed
            && self.crafts == other.crafts
            && self.fuel == other.fuel
            && self.machine.network == other.machine.network
            && self.machine.stress <= other.machine.stress
            && self.machine.cost <= other.machine.cost
    }
}

/// Only the explicit inspection command collects the substitution log.
#[derive(Debug, Serialize)]
pub struct Preview<'a> {
    pub retained: Vec<&'a str>,
    pub covered: Vec<Substitution<'a>>,
    pub excluded: Vec<Exclusion<'a>>,
}

#[derive(Debug, Serialize)]
pub struct Substitution<'a> {
    pub machine: &'a str,
    pub representative: &'a str,
}

pub(super) struct Pool<'a> {
    pub mixers: Vec<Mixer<'a>>,
    pub excluded: Vec<Exclusion<'a>>,
}

impl Project {
    /// Inspect a typed provider without solving or expanding the columns.
    pub fn candidates(
        &self,
        provider: &<Candidates as Capability>::Provider,
    ) -> Result<Preview<'_>, String> {
        let networks = self.declare_rows(|_, _| Ok(()))?;
        let mut covered = Vec::new();
        let pool = self.generate(&networks, provider, |entry| covered.push(entry))?;
        Ok(Preview {
            retained: pool.mixers.iter().map(|m| m.machine.id.as_str()).collect(),
            covered,
            excluded: pool.excluded,
        })
    }

    pub(super) fn generate<'a>(
        &'a self,
        networks: &BTreeSet<&str>,
        provider: &<Candidates as Capability>::Provider,
        mut covered: impl FnMut(Substitution<'a>),
    ) -> Result<Pool<'a>, String> {
        let mut mixers = Vec::new();
        let excluded = self.mixers(networks, |mixer| {
            mixers.push(mixer);
            Ok(())
        })?;
        let selection = provider(&mixers)?;
        check_cancelled()?;
        if let Selection::Representatives(map) = selection {
            if map.len() != mixers.len() {
                return Err(format!(
                    "incomplete candidates: received {} representatives for {} eligible mixers",
                    map.len(),
                    mixers.len()
                ));
            }
            for (i, &j) in map.iter().enumerate() {
                check_cancelled()?;
                if i == j {
                    continue;
                }
                let machine = &mixers[i].machine.id;
                if map.get(j) != Some(&j) {
                    return Err(format!(
                        "mixer {machine}: representative {j} is not retained"
                    ));
                }
                let representative = &mixers[j].machine.id;
                if !mixers[j].can_replace(&mixers[i]) {
                    return Err(format!("mixer {representative} cannot replace {machine}"));
                }
                covered(Substitution {
                    machine,
                    representative,
                });
            }
            // Compact in place only after every witness has been checked
            // against the unmodified domain. The pricer sees dense keys.
            let mut keep = map.into_iter().enumerate();
            mixers.retain(|_| keep.next().is_some_and(|(i, j)| i == j));
        }
        Ok(Pool { mixers, excluded })
    }
}

impl Operation for Candidates {
    type Document = Document;
    type Input = metatorio_games::Empty;

    fn invoke<'a>(
        document: &'a Document,
        selected: Selected<'a, Self>,
        _: Self::Input,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        document.project().candidates(selected.provider)
    }
}
