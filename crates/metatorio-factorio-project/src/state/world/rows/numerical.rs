//! Read a right-hand side only if the *ordered* matrix inputs are unchanged.
//! A file ID can be reused. Check the frozen rows and current coefficients.
use super::*;

impl read::ReadScope<'_> {
    pub fn target_values_for(self, frame: &FactoryFrame) -> Option<Vec<f64>> {
        let (w, id) = (self.w, self.id);
        if !w
            .get::<FrozenRows<ProductionEntry>>(id)?
            .shares(&frame.mechanics)
        {
            return None;
        }
        if self.factory_environment() != &frame.environment
            || self.discover_sites() != frame.discover_sites
            || !frame.budgets.is_empty()
            || !self.budgets().is_empty()
            || frame.strict_source != self.strict_source()
            || frame.strict_sink != self.strict_sink()
            || self.target_count() != frame.targets.len()
            || self.expression_count() != frame.target_expressions.len()
            || self.external_input_count() != frame.external_inputs.len()
            || !self.ordered_prices_match(frame)
        {
            return None;
        }
        let mut values = Vec::with_capacity(frame.targets.len() + frame.target_expressions.len());
        for (e, t) in nodes::<TargetId>(w, id).zip(&frame.targets) {
            if part::<Resource>(w, e) != &t.flow {
                return None;
            }
            values.push(part::<Amount>(w, e).0);
        }
        for (e, expr) in nodes::<TargetExpressionId>(w, id).zip(&frame.target_expressions) {
            if !same_terms(w, e, &expr.terms) {
                return None;
            }
            values.push(part::<Constant>(w, e).0);
        }
        Some(values)
    }
}
