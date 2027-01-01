//! One replaceable local pricing call per site and phase. Only host-owned
//! proposals can enter the model; a provider cannot submit its own costs,
//! invent machine states or omit the price of an independent constraint.

use super::{Prices, PricingGroup, price_expanded, scan_expanded_prices, scan_prices};
use metatorio_core::{Context, DualVar, IdWithQuality, LocalActivity};
use metatorio_data::types::Effect;
use metatorio_factorio_candidates::OperatingPoint;
use metatorio_factorio_model::OrbitalTransportCosts;
use metatorio_games::Capability;
use metatorio_solver::{master::Coverage, matrix::Phase};
use rayon::prelude::*;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU8, Ordering};

pub struct Pricing;

impl Capability for Pricing {
    const GAME: &'static str = metatorio_factorio_catalog::ID;
    const ID: &'static str = "pricing";
    type Provider = dyn Algorithm;
}

/// A legal, not-yet-admitted operating point or module loadout. Use the compact description
/// to choose which columns to verify. The underlying witness stays private:
/// pricing cannot substitute a different loadout when admitting the column.
pub struct Proposal<'a> {
    family: &'a PricingGroup<'a>,
    candidate: usize,
    /// Combined effect when available. In particular, replayed mining
    /// configurations can require the full mechanic instead.
    pub effect: Option<Effect>,
    /// Add this family-constant term to
    /// [Round::cost_factor] × physical cost − [Round::prices] · production.
    /// The load-dependent portion is already included in [Round::prices].
    /// It applies in both phases, even if all local material prices are zero.
    pub budget_adjustment: f64,
}

impl Proposal<'_> {
    /// Only expose fields that are constant across the family. The actual
    /// modules are recovered from this proposal's physical ordinal on demand.
    pub fn recipe(&self) -> Option<&IdWithQuality> {
        self.family.recipe()
    }
    pub fn resource(&self) -> Option<&str> {
        self.family
            .template
            .components()
            .resource
            .map(String::as_str)
    }
    /// Some activities do not occupy any equipment.
    pub fn machine(&self) -> Option<&IdWithQuality> {
        self.point()
            .map_or_else(|| self.family.machine(), |p| p.mode.machine())
    }
    /// Includes the bound parameters. The provider key alone may identify
    /// several choices on different terrain.
    pub fn point(&self) -> Option<OperatingPoint<'_>> {
        self.family.point(self.candidate)
    }
    pub fn mechanic(&self) -> LocalActivity {
        self.family.materialize(self.candidate)
    }
}

const COMPLETE: u8 = 1;
const IMPROVING: u8 = 2;
const INVALID: u8 = 4;

pub struct Round<'a> {
    groups: &'a [PricingGroup<'a>],
    /// A sparse search may discharge entire families before invoking the policy.
    /// Indices exposed to the policy are dense and local to this round.
    selected: Option<&'a [usize]>,
    prices: Prices<'a>,
    adjustments: &'a [f64],
    // One byte per family, not per candidate. Independent scans may run
    // in parallel. A provider can admit a partial search; it cannot sign
    // an empty answer after skipping an unexamined family.
    coverage: Vec<AtomicU8>,
}

/// An improving local column, valid only in the callback which obtained it.
/// Keep the witness cheap even if materializing it requires hundreds of slots.
#[derive(Clone, Copy)]
pub struct Offer<'a> {
    // Only Round::examine issues offers. The invariant lifetime is the
    // borrow required by Algorithm::price, not the lifetime of the model.
    round: PhantomData<fn(&'a ()) -> &'a ()>,
    family: &'a PricingGroup<'a>,
    group: usize,
    candidate: usize,
    rc: f64,
    scale: f64,
}

impl<'a> Offer<'a> {
    pub fn reduced_cost(self) -> f64 {
        self.rc
    }
    pub fn normalized(self) -> f64 {
        self.rc / self.scale
    }
    pub fn family(self) -> usize {
        self.group
    }
    /// The same bound operating point as the originating [Proposal].
    pub fn point(self) -> Option<OperatingPoint<'a>> {
        self.family.point(self.candidate)
    }
    /// Recreate the physical proposal only if a custom policy needs it.
    pub fn mechanic(self) -> LocalActivity {
        self.family.materialize(self.candidate)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Scan {
    /// Specialized pricing when available, otherwise exact expansion.
    Compiled,
    /// Always expand each remaining physical representative.
    Expanded,
}

impl Round<'_> {
    pub fn phase(&self) -> Phase {
        self.prices.objective.phase
    }

    /// Multiply the entire native price (including any item throughput
    /// charge) by this signed factor. A cost floor can make it negative,
    /// including with zero local prices. scan() already includes the factor.
    pub fn cost_factor(&self) -> f64 {
        self.prices.objective.factor
    }

    pub fn context(&self) -> &Context<'_> {
        self.prices.ctx
    }
    /// Families still needing a price. Group numbers are local to this
    /// invocation. A sparse index may discharge different families next time.
    pub fn family_count(&self) -> usize {
        self.coverage.len()
    }
    fn ordinal(&self, i: usize) -> usize {
        self.selected.map_or(i, |indices| indices[i])
    }
    /// Local balance prices including activity limits. Multiply each net
    /// coefficient by the price for its own direction. Purchases and other
    /// locations are separate columns.
    pub fn prices(&self) -> &super::Bids {
        self.prices.duals
    }
    pub fn price(&self, key: &DualVar) -> super::PortPrice {
        self.prices.duals.get(key).copied().unwrap_or_default()
    }
    /// Default installation of this group. An addressed port can settle elsewhere.
    pub fn location(&self) -> Option<&metatorio_core::Location> {
        self.prices.site
    }

    /// A fully bound row, including any independent settlement dimensions.
    pub fn price_at(&self, key: &metatorio_core::Resource) -> super::PortPrice {
        self.prices.price_at(key)
    }

    pub fn costs(&self) -> &OrbitalTransportCosts {
        self.prices.costs
    }

    /// Visit improving offers in one family, including budget prices *before*
    /// testing its reduced cost. Independent families can be scanned in parallel.
    pub fn scan<'a>(
        &'a self,
        group: usize,
        mode: Scan,
        visit: impl FnMut(Offer<'a>),
    ) -> Result<(), String> {
        self.examine(group, mode, None, visit)
    }

    /// Run a third-party score or bound over legal compact proposals before
    /// expanding them. Only accepted proposals are priced against the real
    /// column, including its current phase and any hard or soft limits. If no
    /// improvement is admitted, follow up with a complete scan of every
    /// partially searched family before returning [Decision::NoImprovement].
    pub fn probe<'a>(
        &'a self,
        group: usize,
        mut select: impl FnMut(Proposal<'_>) -> bool,
        visit: impl FnMut(Offer<'a>),
    ) -> Result<(), String> {
        self.examine(group, Scan::Expanded, Some(&mut select), visit)
    }

    fn examine<'a>(
        &'a self,
        group: usize,
        mode: Scan,
        filter: Option<&mut dyn FnMut(Proposal<'_>) -> bool>,
        mut visit: impl FnMut(Offer<'a>),
    ) -> Result<(), String> {
        if group >= self.family_count() {
            return Err("未知定价候选组".into());
        }
        let ordinal = self.ordinal(group);
        let family = &self.groups[ordinal];
        let adjustment = self.adjustments.get(ordinal).copied().unwrap_or_default();
        let mut state = COMPLETE;
        let mut consider = |candidate, rc: f64, scale: f64, base| {
            if !rc.is_finite() || !scale.is_finite() || scale <= 0. {
                state |= INVALID;
            } else if crate::column_gen::improves(rc, base) {
                state |= IMPROVING;
                visit(Offer {
                    round: PhantomData,
                    family,
                    group,
                    candidate,
                    rc,
                    scale,
                });
            }
        };
        if let Some(select) = filter {
            let mut skipped = false;
            family.visit_choices(
                Some(self.prices.ctx),
                false,
                || self.prices.cancelled(),
                |candidate, _, effect, load| {
                    if select(Proposal {
                        family,
                        candidate,
                        effect,
                        budget_adjustment: adjustment,
                    }) {
                        price_expanded(
                            family,
                            candidate,
                            load,
                            &self.prices,
                            adjustment,
                            &mut consider,
                        );
                    } else {
                        skipped = true;
                    }
                },
            );
            if skipped {
                state &= !COMPLETE;
            }
        } else {
            match mode {
                Scan::Compiled => scan_prices(family, &self.prices, adjustment, consider),
                Scan::Expanded => scan_expanded_prices(family, &self.prices, adjustment, consider),
            }
        }
        self.coverage[group].fetch_or(state, Ordering::Relaxed);
        if state & INVALID == 0 {
            Ok(())
        } else {
            Err("候选检验数溢出".into())
        }
    }

    fn best(&self, mode: Scan) -> Result<Decision<'_>, String> {
        // Keep sparse storage and declaration order independently of the
        // worker schedule. Only one borrowed offer per improving family.
        let invalid = std::sync::atomic::AtomicBool::new(false);
        let selected: Vec<_> = self
            .coverage
            .par_iter()
            .with_min_len(64)
            .enumerate()
            .filter_map(|(index, _)| {
                let mut hit = None;
                let rank = |o: Offer<'_>| match mode {
                    Scan::Compiled => o.normalized(),
                    Scan::Expanded => o.reduced_cost(),
                };
                if self
                    .scan(index, mode, |offer| {
                        if hit.is_none_or(|best| rank(offer) < rank(best)) {
                            hit = Some(offer);
                        }
                    })
                    .is_err()
                {
                    invalid.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                hit
            })
            .collect();
        if invalid.into_inner() {
            return Err("候选检验数溢出".into());
        }
        Ok(if selected.is_empty() {
            Decision::NoImprovement
        } else {
            Decision::Admit(selected)
        })
    }
}

/// Partial results can add columns. A negative certificate requires
/// complete coverage of all pending families and no improving offers.
pub enum Decision<'a> {
    Admit(Vec<Offer<'a>>),
    NoImprovement,
}

/// Providers choose admissions, not the physical coefficients or objective.
pub trait Algorithm: Send + Sync {
    fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String>;
}

pub struct Fast;
impl Algorithm for Fast {
    fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
        round.best(Scan::Compiled)
    }
}

/// Independent pricing reference. No fast rejection, no specialized formula.
pub struct Expanded;
impl Algorithm for Expanded {
    fn price<'a>(&self, round: &'a Round<'_>) -> Result<Decision<'a>, String> {
        round.best(Scan::Expanded)
    }
}

pub(in crate::column_gen) fn price_using(
    algorithm: &dyn Algorithm,
    groups: &[PricingGroup],
    prices: Prices<'_>,
    adjustments: &[f64],
    selected: Option<&[usize]>,
) -> Result<(Coverage, Vec<(usize, usize, f64)>), String> {
    if !adjustments.is_empty() && adjustments.len() != groups.len() {
        return Err("预算价格与候选组不匹配".into());
    }
    let round = Round {
        groups,
        selected,
        prices,
        adjustments,
        coverage: (0..selected.map_or(groups.len(), <[usize]>::len))
            .map(|_| AtomicU8::new(0))
            .collect(),
    };
    let decision = algorithm.price(&round)?;
    metatorio_factorio_model::check_solve_cancelled().map_err(|e| e.to_string())?;
    for (i, status) in round.coverage.iter().enumerate() {
        let group = &round.groups[round.ordinal(i)];
        let state = status.load(Ordering::Relaxed);
        if state & INVALID != 0 {
            return Err("候选检验数溢出".into());
        }
        if matches!(decision, Decision::NoImprovement) && state != COMPLETE && group.has_pending() {
            return Err("定价未完成，仍有未定价的组合或遗漏的改进列".into());
        }
    }
    let Decision::Admit(selected) = decision else {
        return Ok((Coverage::NoImprovement, Vec::new()));
    };
    if selected.is_empty() {
        return Err("定价未完成，未提交改进列或给出证书".into());
    }
    // Ordered one-per-family is the common case. Check duplicates on more
    // general third-party batches without charging the fast path a hash set.
    let mut seen = (!selected
        .windows(2)
        .all(|pair| pair[0].group < pair[1].group))
    .then(std::collections::HashSet::new);
    let mut winners = Vec::with_capacity(selected.len());
    for offer in selected {
        if seen
            .as_mut()
            .is_some_and(|set| !set.insert((offer.group, offer.candidate)))
        {
            return Err("定价器提交了重复的候选".into());
        }
        winners.push((
            round.ordinal(offer.group),
            offer.candidate,
            offer.normalized(),
        ));
    }
    Ok((Coverage::Pending, winners))
}
