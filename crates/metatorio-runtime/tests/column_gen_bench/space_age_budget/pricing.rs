//! Replace the production oracle on the actual two-planet budget model.
//! Predict every pending loadout to be profitable, including the ones
//! that absolutely cannot improve the LP. Only genuine offers may arrive.

use super::*;
use ecs_app::App;
use metatorio_games::{Games, Preference, Provider};
use metatorio_runtime::{
    column_gen::{Activity, Algorithm, Decision, Pricing, Round},
    factorio,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Default)]
struct Optimist {
    proposed: AtomicUsize,
    improving: AtomicUsize,
    pack: AtomicBool,
    scarce: AtomicBool,
}

impl Algorithm for Optimist {
    fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
        let mut proposals = 0;
        let mut improvements = 0;
        let mut selected = Vec::new();
        for family in 0..round.family_count() {
            let mut best = None;
            let mut is_pack = false;
            round.probe(
                family,
                |probe| {
                    proposals += 1;
                    is_pack =
                        matches!(probe.activity(),Activity::Recipe(recipe) if recipe.id==PACK);
                    if is_pack && probe.budget_adjustment > 0. {
                        self.scarce.store(true, Ordering::Relaxed);
                    }
                    true
                },
                |offer| {
                    improvements += 1;
                    assert!(offer.reduced_cost() < 0.);
                    if best
                        .as_ref()
                        .is_none_or(|b: &metatorio_runtime::column_gen::Offer<'_>| {
                            offer.reduced_cost() < b.reduced_cost()
                        })
                    {
                        best = Some(offer);
                    }
                },
            )?;
            if let Some(offer) = best {
                if is_pack {
                    self.pack.store(true, Ordering::Relaxed);
                }
                selected.push(offer);
            }
        }
        self.proposed.fetch_add(proposals, Ordering::Relaxed);
        self.improving.fetch_add(improvements, Ordering::Relaxed);
        Ok(if selected.is_empty() {
            Decision::NoImprovement
        } else {
            Decision::Admit(selected)
        })
    }
}

pub(super) fn compare(store: &PrototypeStore, full: f64) {
    let mut app = App::new();
    factorio::install(&mut app);
    let probe = Arc::new(Optimist::default());
    app.provide::<Provider>(Provider::new::<Pricing>(
        "probe",
        "Probe",
        "Indiscriminate proposals",
        probe.clone(),
    ));
    let mut games = app.try_finish(Games::assemble).unwrap();
    for algorithm in ["expanded", "probe"] {
        games
            .set_preference(
                "factorio",
                "pricing",
                Preference::Provider(algorithm.into()),
            )
            .unwrap();
        let mut rt = installed(store, document(2));
        rt.install_games(games.clone()).unwrap();
        let plan = rt.auto_plan_universe(P, U).unwrap();
        assert!(
            matches!(
                plan.report.plan.as_ref().unwrap().method,
                metatorio_runtime::solve::PlanMethod::ColumnGeneration { .. }
            ),
            "unexpected full fallback: {:?}",
            plan.report
        );
        near(verify(&rt, &plan, 2), full);
        if algorithm == "expanded" {
            assert_eq!(probe.proposed.load(Ordering::Relaxed), 0);
        }
    }
    assert!(probe.pack.load(Ordering::Relaxed));
    assert!(probe.scarce.load(Ordering::Relaxed));
    let tried = probe.proposed.load(Ordering::Relaxed);
    let offered = probe.improving.load(Ordering::Relaxed);
    assert!(tried > offered && offered > 0);
    eprintln!("replacement pricer: {tried} physical probes, {offered} improving, cost={full:.10}");
}
