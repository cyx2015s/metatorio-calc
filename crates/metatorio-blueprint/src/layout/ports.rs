use super::FactoryPlan;
use std::collections::BTreeMap;
fn budgets<'a>(entries: impl Iterator<Item = (&'a str, f64)>) -> BTreeMap<&'a str, f64> {
    let mut rates = BTreeMap::new();
    for (key, rate) in entries {
        *rates.entry(key).or_default() += rate;
    }
    rates
}

impl FactoryPlan {
    /// Orient all loads into the production area. This sign also determines
    /// the direction of the relay pumps on a long internal pipeline.
    pub(crate) fn fluid_terminals(&self) -> Vec<(String, f64)> {
        let mut terminals = self.external_fluids.clone();
        terminals.extend(
            self.fluid_outlets()
                .into_iter()
                .map(|(k, v)| (k.to_owned(), -v)),
        );
        terminals
    }

    /// Net exports share one physical outlet per fluid even if some of
    /// the surplus is incidental and some is an explicit target.
    pub(crate) fn fluid_outlets(&self) -> BTreeMap<&str, f64> {
        budgets(
            self.overflow_fluids
                .iter()
                .chain(&self.terrain_demand_fluids)
                .map(|(k, v)| (k.as_str(), *v))
                .chain(
                    self.target_outputs
                        .iter()
                        .filter_map(|(k, v)| Some((k.strip_prefix("fluid:")?, *v))),
                ),
        )
    }
}
