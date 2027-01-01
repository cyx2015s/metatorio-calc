//! A DSP search strategy over a frozen finite set. A third party can use the
//! machine, rate and port data and select a different improving batch.
use crate::{
    GAME,
    mechanism::Candidate,
    model::{Activity, Resource},
};
use ecs_app::App;
use metatorio_games::{Capability, Provider, Service};
use metatorio_production::PriceRound;
use metatorio_solver::Error;
use std::sync::Arc;

pub struct Pricing;
impl Capability for Pricing {
    const GAME: &'static str = GAME;
    const ID: &'static str = "pricing";
    type Provider = dyn Fn(&[Candidate], &PriceRound<'_, Resource, Activity>) -> Result<Vec<usize>, Error>
        + Send
        + Sync;
}

pub fn contract(app: &mut App) {
    app.provide::<Service>(Service::new::<Pricing>(
        "活动定价",
        "在物理过程和外供中选择改进列",
    ));
}
pub fn install(app: &mut App) {
    app.provide::<Provider>(
        Provider::new::<Pricing>(
            "throughput",
            "按单位吞吐定价",
            "按每单位总端口流量的简约成本排序，同分按声明顺序",
            Arc::new(throughput),
        )
        .preferred(),
    );
}

fn throughput(
    candidates: &[Candidate],
    round: &PriceRound<'_, Resource, Activity>,
) -> Result<Vec<usize>, Error> {
    let mut offers = Vec::new();
    for (i, key) in round.omitted() {
        if i.is_multiple_of(1024) {
            metatorio_tasks::check_cancelled().map_err(Error::Str)?;
        }
        let cost = round.reduced_cost(i)?;
        if cost < 0. {
            let volume = match *key {
                Activity::Purchase(_) => 1.,
                Activity::Run(k) => candidates[k]
                    .process
                    .ports
                    .iter()
                    .map(|p| p.units)
                    .sum::<f64>(),
            };
            offers.push((cost / volume, i));
        }
    }
    let order = |a: &(f64, usize), b: &(f64, usize)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
    if offers.len() > round.limit() {
        offers.select_nth_unstable_by(round.limit(), order);
        offers.truncate(round.limit());
    }
    Ok(offers.into_iter().map(|(_, i)| i).collect())
}
