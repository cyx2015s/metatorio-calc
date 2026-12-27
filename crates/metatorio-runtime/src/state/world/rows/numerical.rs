//! Read a right-hand side only if the *ordered* matrix inputs are unchanged.
//! A detached draft can change without a revision bump. A World row can be
//! re-created under an old file ID. Neither revision nor IDs prove equality.
use super::*;

impl<
    M: Node<Id = MechanicId> + Clone + Send + Sync + 'static,
    P: Leaf<Key = ExternalInputId>,
    F: metatorio_solver::ItemIdent + 'static,
> Contents<'_, M, P, F>
{
    fn live_values(&self, live: read::ReadScope<'_>) -> Option<Vec<f64>> {
        let (w, id) = (live.w, live.id);
        if !w.get::<FrozenRows<M>>(id)?.shares(self.mechanics) {
            return None;
        }
        let price = w.reader::<P>();
        let target = w.reader::<FlowTarget<F>>();
        let term = w.reader::<TargetTerm<F>>();
        self.values(
            (live.strict_source(), live.strict_sink()),
            live.budgets(),
            nodes::<ExternalInputId>(w, id).map(|e| price(e).expect("committed price")),
            nodes::<TargetId>(w, id).map(|e| target(e).expect("committed target")),
            nodes::<TargetExpressionId>(w, id).map(|e| {
                let terms = nodes::<TargetTermId>(w, e).map(|t| term(t).expect("committed term"));
                (part::<Constant>(w, e).0, terms)
            }),
        )
    }

    fn draft_values(&self, draft: Contents<'_, M, P, F>) -> Option<Vec<f64>> {
        if !self.mechanics.same_storage(draft.mechanics) {
            return None;
        }
        self.values(
            (draft.strict_source, draft.strict_sink),
            draft.budgets,
            draft.external_inputs.iter(),
            draft.targets.iter(),
            draft
                .target_expressions
                .iter()
                .map(|e| (e.constant, e.terms.iter())),
        )
    }

    fn values<'a, Terms: Iterator<Item = &'a TargetTerm<F>>>(
        &self,
        strict: (bool, bool),
        budgets: &[crate::analysis::Budget],
        prices: impl ExactSizeIterator<Item = &'a P>,
        targets: impl ExactSizeIterator<Item = &'a FlowTarget<F>>,
        expressions: impl ExactSizeIterator<Item = (f64, Terms)>,
    ) -> Option<Vec<f64>> {
        if !budgets.is_empty()
            || !self.budgets.is_empty()
            || (self.strict_source, self.strict_sink) != strict
            || targets.len() != self.targets.len()
            || expressions.len() != self.target_expressions.len()
            || prices.len() != self.external_inputs.len()
            || !prices.eq(self.external_inputs)
        {
            return None;
        }
        let mut values = Vec::with_capacity(targets.len() + expressions.len());
        for (row, original) in targets.zip(self.targets) {
            if row.flow != original.flow {
                return None;
            }
            values.push(row.amount);
        }
        for ((constant, terms), original) in expressions.zip(self.target_expressions) {
            if !terms.eq(&original.terms) {
                return None;
            }
            values.push(constant);
        }
        Some(values)
    }
}

impl FactoryDocument {
    pub(crate) fn world_values(&self, scope: read::ReadScope<'_>) -> Option<Vec<f64>> {
        (scope.factory_settings()? == &self.settings).then_some(())?;
        self.table_data().live_values(scope)
    }

    pub(crate) fn draft_values(&self, draft: &Self) -> Option<Vec<f64>> {
        (draft.settings == self.settings).then_some(())?;
        self.table_data().draft_values(draft.table_data())
    }
}

impl UniverseDocument {
    pub(crate) fn world_values(&self, scope: read::ReadScope<'_>) -> Option<Vec<f64>> {
        self.table_data().live_values(scope)
    }

    pub(crate) fn draft_values(&self, draft: &Self) -> Option<Vec<f64>> {
        self.table_data().draft_values(draft.table_data())
    }
}
