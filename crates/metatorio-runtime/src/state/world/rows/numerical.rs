//! Read a right-hand side only if the *ordered* matrix inputs are unchanged.
//! A file ID can be reused. Check the frozen rows and current coefficients.
use super::*;

impl FactoryFrame {
    pub(crate) fn world_values(&self, live: read::ReadScope<'_>) -> Option<Vec<f64>> {
        let (w, id) = (live.w, live.id);
        if !w
            .get::<FrozenRows<ProductionEntry>>(id)?
            .shares(&self.mechanics)
        {
            return None;
        }
        if live.factory_environment() != &self.environment
            || live.discover_sites() != self.discover_sites
            || !self.budgets.is_empty()
            || !live.budgets().is_empty()
            || self.strict_source != live.strict_source()
            || self.strict_sink != live.strict_sink()
            || live.target_count() != self.targets.len()
            || live.expression_count() != self.target_expressions.len()
            || live.external_input_count() != self.external_inputs.len()
            || !self.ordered_prices_match(live)
        {
            return None;
        }
        let mut values = Vec::with_capacity(self.targets.len() + self.target_expressions.len());
        for (e, t) in nodes::<TargetId>(w, id).zip(&self.targets) {
            if part::<Resource>(w, e) != &t.flow {
                return None;
            }
            values.push(part::<Amount>(w, e).0);
        }
        for (e, expr) in nodes::<TargetExpressionId>(w, id).zip(&self.target_expressions) {
            if !same_terms(w, e, &expr.terms) {
                return None;
            }
            values.push(part::<Constant>(w, e).0);
        }
        Some(values)
    }
}
