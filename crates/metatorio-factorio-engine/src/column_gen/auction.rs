//! Each search owns its compact candidate keys until submission. The LP
//! sees only physical columns. Dispatch happens once per search per round.
use super::{
    ColumnGenStats, Coverage, ExpandedVarId, Failure, PlanColumn, PriceRound, PricingState,
    Resource,
    cone::{Cut, Graph},
    limits::{Objective, Profiles, Quote},
    pricing::Markets,
};

/// One domain can index millions of choices. All decisions on pruning
/// within a search belong next to the data that justify them.
pub(super) trait Domain {
    fn describe(&self, profiles: &mut Profiles<'_>) -> Result<(), String>;
    fn search(&mut self, round: &mut Prices<'_>) -> Result<Coverage, Failure>;
    /// Optional one-step hints for staging the first basis. Omitted edges
    /// change the order of admission only. Never used as a pruning proof.
    fn successors<'a>(
        &'a self,
        _from: super::seeds::Node<'a>,
        _out: &mut Vec<super::seeds::Node<'a>>,
    ) {
    }
    /// Describe signed support, without enumerating the priced product.
    /// Returning None disables hard pruning and unsupported-flow claims.
    fn graph(&self) -> Result<Option<Graph<'_>>, Failure> {
        Ok(None)
    }
    fn freeze(&mut self, _cut: Option<Cut<'_>>) -> Result<(), Failure> {
        Ok(())
    }
}

pub(super) struct Prices<'a> {
    pub materials: &'a Markets<'a>,
    pub objective: Objective,
    pub offsets: &'a [f64],
    batch: Batch,
    chosen: &'a mut Vec<PlanColumn>,
}

impl Prices<'_> {
    /// A partial scan never certifies a price, even for an empty page.
    /// Throttling can drop bids, so only the selected keys are consumed.
    pub fn submit<K>(
        &mut self,
        coverage: Coverage,
        mut offers: Vec<(K, f64)>,
        mut select: impl FnMut(K) -> Result<PlanColumn, Failure>,
    ) -> Result<Coverage, Failure> {
        if offers.is_empty() {
            return Ok(coverage);
        }
        self.batch.limit(&mut offers);
        self.chosen.reserve(offers.len());
        for (key, _) in offers {
            metatorio_factorio_model::check_solve_cancelled()?;
            self.chosen.push(select(key)?);
        }
        Ok(Coverage::Pending)
    }
}

#[derive(Clone, Copy)]
struct Batch {
    limit: usize,
    threshold: usize,
}

impl Batch {
    fn limit<K>(&self, offers: &mut Vec<(K, f64)>) {
        if offers.len() > self.threshold {
            offers.sort_by(|a, b| a.1.total_cmp(&b.1));
            offers.truncate(self.limit);
        }
    }
}

/// Keep early degenerate bases small. Each independent search retains its
/// own quota and deferred offers stay eligible at the next prices. Neither
/// constant is an iteration limit.
#[derive(Default)]
pub(super) struct Schedule {
    previous: Option<f64>,
    stagnant: usize,
}

impl Schedule {
    fn next(
        &mut self,
        round: &PriceRound<Resource, ExpandedVarId>,
        stats: &ColumnGenStats,
        rows: usize,
    ) -> Batch {
        match &round.state {
            PricingState::Feasibility { .. } if stats.phase1_rounds <= 32 => {
                let limit = (rows / 8).max(128);
                return Batch {
                    limit,
                    threshold: limit,
                };
            }
            PricingState::Cost { cost, primal, .. } if stats.phase2_rounds <= 48 => {
                if let Some(previous) = self.previous.replace(*cost) {
                    self.stagnant = if (previous - cost) / previous.abs().max(1.) < 5e-4 {
                        self.stagnant + 1
                    } else {
                        0
                    };
                }
                if self.stagnant < 2 {
                    let limit = primal.values().filter(|&&v| v > 0.).count().max(64);
                    return Batch {
                        limit,
                        threshold: 2 * limit,
                    };
                }
            }
            _ => {}
        }
        Batch {
            limit: usize::MAX,
            threshold: usize::MAX,
        }
    }

    pub fn price(
        &mut self,
        domains: &mut [Box<dyn Domain + '_>],
        quote: &Quote<'_>,
        round: &PriceRound<Resource, ExpandedVarId>,
        stats: &ColumnGenStats,
        rows: usize,
    ) -> Result<(Coverage, Vec<PlanColumn>), Failure> {
        let batch = self.next(round, stats, rows);
        let mut materials = Markets::new(&round.material);
        quote
            .fold_rates(&mut materials)
            .map_err(Failure::unsupported)?;
        let mut chosen = Vec::new();
        let mut coverage = Coverage::Exhausted;
        for (i, domain) in domains.iter_mut().enumerate() {
            metatorio_factorio_model::check_solve_cancelled()?;
            let mut prices = Prices {
                chosen: &mut chosen,
                materials: &materials,
                objective: quote.objective,
                offsets: quote.adjustments(i),
                batch,
            };
            coverage = coverage.combine(domain.search(&mut prices)?);
        }
        if chosen.is_empty() && coverage == Coverage::Pending {
            return Err(Failure::pricing(
                "定价未完成：仍有未检查的候选，当前分批未能推进求解".into(),
            ));
        }
        Ok((coverage, chosen))
    }
}
