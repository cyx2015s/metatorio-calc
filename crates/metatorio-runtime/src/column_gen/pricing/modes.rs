//! Delayed native operating points. Bind once to the frozen catalog.
//! Only a selected point needs a LocalActivity, an owned flow or an LP column.
use super::*;
use crate::analysis::{Budget, Indicator, Measure};
use crate::auto_plan::{OperatingPoint, fluids::LocalInputs};
use metatorio_core::{Location, ProcessKey};
use std::hash::{Hash, Hasher};

#[derive(Default)]
pub(in crate::column_gen) struct Site<'a> {
    pub budgets: &'a [Budget],
    pub location: Option<&'a Location>,
    pub price_emissions: bool,
}

/// One actual seed must witness every signed direction, including all
/// temperature endpoints and emissions. The same machine fixes the area
/// and ambient heat at this site. Port order can split a group harmlessly.
/// Never deduplicate by this signature: gross traffic, rates and identities
/// remain distinct even for identical net columns.
struct Shape<'s>(OperatingPoint<'s>);

impl Shape<'_> {
    fn host(&self) -> (&str, u32, &IdWithQuality) {
        (
            &self.0.key.provider,
            self.0.key.revision,
            self.0.mode.machine(),
        )
    }

    fn directions(&self) -> impl Iterator<Item = (&DualVar, bool)> {
        self.0.mode.net().iter().map(|(k, &v)| (k, v > 0.))
    }
}

impl PartialEq for Shape<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.host() == other.host() && self.directions().eq(other.directions())
    }
}
impl Eq for Shape<'_> {}
impl Hash for Shape<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.host().hash(state);
        self.0.mode.net().len().hash(state);
        for direction in self.directions() {
            direction.hash(state);
        }
    }
}

pub(super) struct Pending<'s> {
    fixed: HashSet<ProcessKey>,
    directional: HashSet<DualVar>,
    groups: AIndexMap<Shape<'s>, Vec<OperatingPoint<'s>>>,
}

impl<'s> Pending<'s> {
    pub fn new(site: &Site<'_>, inputs: &LocalInputs<'_>) -> Self {
        // Keep user rows visible to the common existing-row matcher. A
        // mode meter also singles out its exact key: all *remaining*
        // candidates have the same (zero) coefficient for that term.
        let mut fixed: HashSet<_> = inputs
            .retained()
            .filter_map(|m| m.references().process.cloned())
            .collect();
        let mut directional = HashSet::new();
        for budget in site.budgets {
            let Indicator::Linear(definition) = &budget.metric else {
                continue;
            };
            for term in &definition.terms {
                if term.location.as_ref() != site.location {
                    continue;
                }
                match &term.measure {
                    Measure::Mode(key) => {
                        fixed.insert(key.clone());
                    }
                    // A single signed price at a site cannot in general
                    // represent separate capture and emission limits.
                    Measure::NetInput(k @ DualVar::Pollution { .. })
                    | Measure::NetOutput(k @ DualVar::Pollution { .. }) => {
                        directional.insert(k.clone());
                    }
                    _ => {}
                }
            }
        }
        Self {
            fixed,
            directional,
            groups: AIndexMap::default(),
        }
    }

    pub fn defer(&mut self, point: OperatingPoint<'s>) -> bool {
        if self.fixed.contains(point.key)
            || self
                .directional
                .iter()
                .any(|k| point.mode.net().contains_key(k))
        {
            return false;
        }
        let mut deferred = false;
        self.groups
            .entry(Shape(point))
            .and_modify(|points| {
                points.push(point);
                deferred = true;
            })
            .or_default();
        deferred
    }

    pub fn finish(self, ctx: &Context, groups: &mut Vec<PricingGroup<'s>>) -> usize {
        let mut count = 0;
        for (Shape(seed), points) in self.groups {
            if points.is_empty() {
                continue;
            }
            count += points.len();
            let template = seed.materialize();
            let installed = metatorio_core::expand::instance_cost(ctx.prototype, &template);
            let heating = metatorio_core::expand::mechanic_heating(ctx, &template);
            let mut support = Support::default();
            for (key, &rate) in seed.mode.net() {
                support.include(key, rate);
            }
            support.include(&DualVar::Heat, -heating);
            groups.push(PricingGroup {
                template,
                added: vec![false; points.len()],
                kernel: PricingKernel::Frozen(
                    Box::new(support),
                    Modes {
                        points,
                        installed,
                        heating,
                    },
                ),
            });
        }
        count
    }
}

#[derive(Debug, Clone)]
pub(super) struct Modes<'s> {
    pub points: Vec<OperatingPoint<'s>>,
    installed: f64,
    heating: f64,
}

impl PricingGroup<'_> {
    /// Rate meters can nearly cancel the constant equipment term. Before
    /// choosing units, visit actual nonzero magnitudes of every frozen
    /// column, without copying the columns or retaining per-mode prices.
    pub(in crate::column_gen) fn measure_pending(
        &self,
        site: Option<&Location>,
        rule: &crate::analysis::metrics::Evaluator<'_>,
        mut include: impl FnMut(f64),
    ) -> Result<(), String> {
        let PricingKernel::Frozen(_, modes) = &self.kernel else {
            return Ok(());
        };
        let mut fields = self.template.references();
        for (i, point) in modes.points.iter().enumerate() {
            if i % 256 == 0 {
                control::check_cancelled()?;
            }
            fields.process = Some(point.key);
            let rates = modes.net(point).map(|(k, v)| (site, k, v));
            let value = rule
                .measured_rate(Some((fields, site)), rates)
                .map_err(|e| e.to_string())?;
            include(value);
        }
        Ok(())
    }
}

impl<'s> Modes<'s> {
    fn net(&self, point: &OperatingPoint<'s>) -> impl Iterator<Item = (&'s DualVar, f64)> {
        // Process ports cannot declare ambient heat. The device load is
        // appended last, just as in physical expansion.
        let heat = (self.heating > 0.).then_some((&DualVar::Heat, -self.heating));
        point.mode.net().iter().map(|(k, &v)| (k, v)).chain(heat)
    }

    pub fn scan(
        &self,
        added: &[bool],
        prices: &Prices,
        adjustment: f64,
        mut consider: impl FnMut(usize, f64, f64, f64),
    ) {
        for (idx, point) in self.points.iter().enumerate() {
            if idx % 256 == 0 && prices.cancelled() {
                return;
            }
            if !added[idx] {
                let cost = crate::solve::device_cost(
                    self.installed,
                    point.mode.items_per_second(),
                    prices.costs,
                );
                let net = self.net(point);
                price_net(idx, prices, adjustment, cost, net, &mut consider);
            }
        }
    }
}
