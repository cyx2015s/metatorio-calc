//! Read a right-hand side only if the *ordered* matrix inputs are unchanged.
//! A detached draft can change without a revision bump. A World row can be
//! re-created under an old file ID. Neither revision nor IDs prove equality.
use super::*;

impl<I, S, M: Send + Sync + 'static, F: FlowKey> ProductionFrame<I, S, M, F> {
    fn live_values(&self, live: read::ReadScope<'_>) -> Option<Vec<f64>> {
        let (w, id) = (live.w, live.id);
        if !w.get::<FrozenRows<M>>(id)?.shares(&self.mechanics) {
            return None;
        }
        if !self.supports_rhs_only(live.strict_source(), live.strict_sink(), live.budgets())
            || live.target_count() != self.targets.len()
            || live.expression_count() != self.target_expressions.len()
            || live.external_input_count() != self.external_inputs.len()
            || !self.ordered_prices_match(live)
        {
            return None;
        }
        let mut values = Vec::with_capacity(self.targets.len() + self.target_expressions.len());
        for (e, t) in nodes::<TargetId>(w, id).zip(&self.targets) {
            if !matches_resource(w, e, &t.flow) {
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

    fn supports_rhs_only(
        &self,
        source: bool,
        sink: bool,
        budgets: &[crate::analysis::Budget],
    ) -> bool {
        self.budgets.is_empty()
            && budgets.is_empty()
            && source == self.strict_source
            && sink == self.strict_sink
    }

    fn rhs_for(&self, draft: &Self) -> Option<Vec<f64>> {
        if !self.mechanics.same_storage(&draft.mechanics) {
            return None;
        }
        if !self.supports_rhs_only(draft.strict_source, draft.strict_sink, &draft.budgets)
            || self.targets.len() != draft.targets.len()
            || self.target_expressions.len() != draft.target_expressions.len()
            || self.external_inputs != draft.external_inputs
        {
            return None;
        }
        let mut values = Vec::with_capacity(self.targets.len() + self.target_expressions.len());
        for (row, original) in draft.targets.iter().zip(&self.targets) {
            if row.flow != original.flow {
                return None;
            }
            values.push(row.amount);
        }
        for (expr, original) in draft
            .target_expressions
            .iter()
            .zip(&self.target_expressions)
        {
            if expr.terms != original.terms {
                return None;
            }
            values.push(expr.constant);
        }
        Some(values)
    }
}

impl FactoryFrame {
    pub(crate) fn world_values(&self, scope: read::ReadScope<'_>) -> Option<Vec<f64>> {
        (scope.factory_environment()? == &self.environment).then_some(())?;
        self.live_values(scope)
    }

    pub(crate) fn draft_values(&self, draft: &Self) -> Option<Vec<f64>> {
        (draft.environment == self.environment).then_some(())?;
        self.rhs_for(draft)
    }
}

impl UniverseFrame {
    pub(crate) fn world_values(&self, scope: read::ReadScope<'_>) -> Option<Vec<f64>> {
        self.live_values(scope)
    }

    pub(crate) fn draft_values(&self, draft: &Self) -> Option<Vec<f64>> {
        self.rhs_for(draft)
    }
}
