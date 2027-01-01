//! A finite domain needs one witness for each signed set of settlement
//! rows. Subsequent choices need only their catalog references and numeric
//! coefficients. They remain distinct even at identical rates.
use super::*;
use crate::column_gen::{
    Coverage, Failure, auction,
    cone::{Cut, Graph},
    limits::Profiles,
};
use metatorio_core::{Location, ProcessKey, Resource, resource::FlowView};
use metatorio_factorio_candidates::{OperatingPoint, fluids::LocalInputs};
use metatorio_factorio_model::budget::{Budget, Indicator, Measure};

#[derive(Default)]
pub(in crate::column_gen) struct Site<'a> {
    pub budgets: &'a [Budget],
    pub location: Option<&'a Location>,
    pub price_emissions: bool,
}

/// Equipment and placement fix the equipment meters. A mode-specific
/// constraint pins the named row, leaving the same offset for every other
/// member. Rates, objective and handling can all vary within a family.
#[derive(Hash, Eq, PartialEq)]
struct Shape<'s> {
    machine: Option<&'s IdWithQuality>,
    ports: Vec<(Resource, bool)>,
}

struct Block<'s> {
    seed: OperatingPoint<'s>,
    rows: Vec<OperatingPoint<'s>>,
    coefficients: Vec<f64>,
}

pub(super) struct Pending<'s> {
    fixed: HashMap<ProcessKey, HashSet<Option<String>>>,
    groups: AIndexMap<Shape<'s>, Block<'s>>,
    scratch: Vec<(Resource, bool)>,
}

impl<'s> Pending<'s> {
    pub fn new(site: &Site<'_>, inputs: &LocalInputs<'_>) -> Self {
        // Keep user rows visible to the common existing-row matcher. A
        // mode meter also singles out its exact key: all *remaining*
        // candidates have the same (zero) coefficient for that term.
        let mut fixed = HashMap::<_, HashSet<_>>::new();
        for m in inputs.retained() {
            let row = m.references();
            if let Some(k) = row.process {
                fixed
                    .entry(k.clone())
                    .or_default()
                    .insert(row.tile.cloned());
            }
        }
        for budget in site.budgets {
            let Indicator::Linear(definition) = &budget.metric else {
                continue;
            };
            for term in &definition.terms {
                if term.location.as_ref() != site.location {
                    continue;
                }
                if let Measure::Mode(key) = &term.measure {
                    fixed
                        .entry(key.key.clone())
                        .or_default()
                        .insert(key.tile.clone());
                }
            }
        }
        Self {
            fixed,
            groups: AIndexMap::default(),
            scratch: Vec::new(),
        }
    }

    pub fn defer(
        &mut self,
        point: OperatingPoint<'s>,
        ctx: &Context,
        site: Option<&Location>,
    ) -> Result<bool, String> {
        if self
            .fixed
            .get(point.key)
            .is_some_and(|tiles| tiles.contains(&point.tile.cloned()))
        {
            return Ok(false);
        }
        if point.tile.is_none()
            && !point.mode.has_project_ports()
            && let Some((net, cost)) = point.key.borrowed_fixed_terms_at(ctx, site)?
        {
            return Ok(self.record(point, site, net, cost));
        }
        let terms = metatorio_core::expand::expand_at((), point.components(), ctx, site)?
            .ok_or_else(|| format!("{} 无法展开工作点", point.key))?;
        Ok(self.record(point, None, &terms.flow, terms.cost))
    }

    fn record(
        &mut self,
        point: OperatingPoint<'s>,
        default: Option<&Location>,
        net: &AIndexMap<impl FlowView, f64>,
        cost: f64,
    ) -> bool {
        // Reuse the last probe across modes. Only a new block retains an
        // owned support; changing a coefficient need not clone any keys.
        let same = self.scratch.len() == net.len()
            && self
                .scratch
                .iter()
                .zip(net)
                .all(|((r, positive), (k, &v))| {
                    *positive == (v > 0.)
                        && &r.flow == k.flow()
                        && r.location.as_ref() == k.location().or(default)
                        && &r.dimensions == k.dimensions()
                });
        if !same {
            self.scratch.clear();
            self.scratch.extend(net.iter().map(|(k, &v)| {
                (
                    Resource {
                        location: k.location().or(default).cloned(),
                        flow: k.flow().clone(),
                        dimensions: k.dimensions().clone(),
                    },
                    v > 0.,
                )
            }));
        }
        let shape = Shape {
            machine: point.mode.machine(),
            ports: std::mem::take(&mut self.scratch),
        };
        if let Some(block) = self.groups.get_mut(&shape) {
            self.scratch = shape.ports;
            block.rows.push(point);
            block.coefficients.push(cost);
            block.coefficients.extend(net.values().copied());
            return true;
        }
        self.groups.insert(
            shape,
            Block {
                seed: point,
                rows: vec![],
                coefficients: vec![],
            },
        );
        false
    }

    pub fn finish(self, groups: &mut Vec<PricingGroup<'s>>) -> usize {
        let mut count = 0;
        for (shape, block) in self.groups {
            if block.rows.is_empty() {
                continue;
            }
            count += block.rows.len();
            groups.push(PricingGroup {
                template: block.seed.materialize(),
                added: vec![false; block.rows.len()],
                kernel: PricingKernel::Frozen(Box::new(Modes {
                    points: block.rows,
                    ports: shape.ports,
                    coefficients: block.coefficients,
                })),
            });
        }
        count
    }
}

#[derive(Debug, Clone)]
pub(super) struct Modes<'s> {
    pub points: Vec<OperatingPoint<'s>>,
    pub ports: Vec<(Resource, bool)>,
    // One installed cost followed by one value per signed port.
    coefficients: Vec<f64>,
}

impl Modes<'_> {
    /// Meters may nearly cancel. Scale against actual coefficients
    /// without keeping an additional choices-by-budgets matrix.
    fn measure_pending(
        &self,
        site: Option<&Location>,
        rule: &crate::analysis::metrics::Evaluator<'_>,
        mut include: impl FnMut(f64),
    ) -> Result<(), String> {
        for (i, (point, data)) in self.rows().enumerate() {
            if i % 256 == 0 {
                control::check_cancelled()?;
            }
            let rates = self
                .ports
                .iter()
                .zip(&data[1..])
                .map(|((k, _), &rate)| (k, rate));
            let value = rule
                .measured_rate(Some((point.components().references(), site)), rates)
                .map_err(|e| e.to_string())?;
            include(value);
        }
        Ok(())
    }
    fn rows(&self) -> impl Iterator<Item = (&OperatingPoint<'_>, &[f64])> {
        self.points
            .iter()
            .zip(self.coefficients.chunks_exact(1 + self.ports.len()))
    }

    pub fn scan(
        &self,
        added: &[bool],
        prices: &Prices,
        adjustment: f64,
        mut consider: impl FnMut(usize, f64, f64, f64),
    ) {
        // One lookup per port for the entire block, regardless of its size.
        let market: Vec<_> = self
            .ports
            .iter()
            .map(|(key, _)| prices.price_at(key))
            .collect();
        for (idx, (point, data)) in self.rows().enumerate() {
            if idx % 256 == 0 && prices.cancelled() {
                return;
            }
            if !added[idx] {
                let cost = metatorio_factorio_candidates::routes::device_cost(
                    data[0],
                    point.mode.items_per_second(),
                    prices.costs,
                );
                price_net(
                    idx,
                    prices,
                    adjustment,
                    cost,
                    market.iter().copied().zip(data[1..].iter().copied()),
                    &mut consider,
                );
            }
        }
    }
}

/// Exact finite alternatives share the placed-group policy, but have full
/// settlement addresses (possibly on other sites) and fixed signed support.
/// Build postings once, after cutting the domain. A posting refers to a
/// family of alternatives, never to a copied activity.
type Postings = AIndexMap<DualVar, [Vec<(usize, usize)>; 2]>;
pub(super) struct Catalog<'a> {
    book: Sites<'a>,
    by_address: AIndexMap<(Option<Location>, Dimensions), Postings>,
}

impl<'a> Catalog<'a> {
    pub(super) fn new(book: Sites<'a>) -> Self {
        Self {
            book,
            by_address: AIndexMap::default(),
        }
    }

    // Installed and throughput costs are nonnegative. When their multiplier
    // is also nonnegative, a strictly improving column must have a negative
    // fixed charge or a favourable bid on at least one signed net port.
    fn active(&self, round: &auction::Prices<'_>) -> Result<Vec<Vec<usize>>, Failure> {
        let mut active = vec![Vec::new(); self.book.sites.len()];
        for ((site, dimensions), postings) in &self.by_address {
            metatorio_factorio_model::check_solve_cancelled()?;
            let Some(prices) = round.materials.sites.get(&(site.as_ref(), dimensions)) else {
                continue;
            };
            for (flow, price) in prices {
                let Some([inputs, outputs]) = postings.get(flow) else {
                    continue;
                };
                if price.input < 0. {
                    for &(s, g) in inputs {
                        active[s].push(g);
                    }
                }
                if price.output > 0. {
                    for &(s, g) in outputs {
                        active[s].push(g);
                    }
                }
            }
        }
        let mut charges = round.offsets.iter();
        for (site, rows) in self.book.sites.iter().zip(&mut active) {
            rows.extend(
                charges
                    .by_ref()
                    .take(site.groups.len())
                    .enumerate()
                    .filter_map(|(i, &cost)| (cost < 0.).then_some(i)),
            );
            rows.sort_unstable();
            rows.dedup();
        }
        debug_assert!(charges.next().is_none());
        Ok(active)
    }
}

impl auction::Domain for Catalog<'_> {
    fn graph(&self) -> Result<Option<Graph<'_>>, Failure> {
        self.book.graph()
    }
    fn freeze(&mut self, cut: Option<Cut<'_>>) -> Result<(), Failure> {
        self.book.freeze(cut)?;
        self.by_address.clear();
        for (s, site) in self.book.sites.iter().enumerate() {
            for (g, group) in site.groups.iter().enumerate() {
                if g.is_multiple_of(256) {
                    metatorio_factorio_model::check_solve_cancelled()?;
                }
                let PricingKernel::Frozen(modes) = &group.kernel else {
                    unreachable!("finite groups only")
                };
                for (port, output) in &modes.ports {
                    let at = (port.location.clone(), port.dimensions.clone());
                    self.by_address
                        .entry(at)
                        .or_default()
                        .entry(port.flow.clone())
                        .or_default()[usize::from(*output)]
                    .push((s, g));
                }
            }
        }
        Ok(())
    }
    fn describe(&self, profiles: &mut Profiles<'_>) -> Result<(), String> {
        for (site, dimensions) in self.by_address.keys() {
            profiles.address(site.as_ref(), dimensions);
        }
        for site in &self.book.sites {
            let location = site.location.as_ref();
            for group in &site.groups {
                let PricingKernel::Frozen(modes) = &group.kernel else {
                    unreachable!("finite groups only")
                };
                profiles.family(location, group.template.references());
                profiles.measure(|rule, include| modes.measure_pending(location, rule, include))?;
            }
        }
        Ok(())
    }
    fn search(&mut self, round: &mut auction::Prices<'_>) -> Result<Coverage, Failure> {
        if round.objective.factor < 0. {
            return self.book.ask(round, None);
        }
        self.book.ask(round, Some(&self.active(round)?))
    }
}
