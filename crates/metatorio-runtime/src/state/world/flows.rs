//! Edit typed rows in the unpublished World. The sibling list only
//! changes on insert/delete/move. In particular a term is neither its parent
//! expression nor a reason to invalidate a pending edit of the constant.
use super::*;
use crate::{ExternalPrice, UniverseId, flow::FlowKey, supply};
use metatorio_core::{DualVar, LocatedDualVar};
use rows::Constant;
use std::collections::HashSet;

type Applied = Result<Outcome, RuntimeError>;

impl read::ReadScope<'_> {
    pub(in crate::state) fn flow_table<F: FlowKey>(self, table: row::Table) -> DocumentTable<F> {
        match table {
            row::Table::Targets => DocumentTable::Targets(materialize(self.w, self.id)),
            row::Table::TargetExpressions => {
                DocumentTable::TargetExpressions(materialize(self.w, self.id))
            }
            row::Table::ExternalInputs => {
                DocumentTable::ExternalInputs(materialize(self.w, self.id))
            }
        }
    }
}

/// Both entry points use the same operations. Binding the flow type to
/// the scope ID keeps an unlocated row out of a located component column.
pub(in crate::state) trait TableId: Copy + Into<AnalysisScope> {
    type Flow: FlowKey;
}
impl TableId for FactoryId {
    type Flow = DualVar;
}
impl TableId for UniverseId {
    type Flow = LocatedDualVar;
}

struct Tables<'a, 'tx, S> {
    edit: &'a mut Edit<'tx>,
    project: ProjectId,
    scope: S,
    owner: Entity,
}

impl Edit<'_> {
    pub(in crate::state) fn edit_table<S: TableId>(
        &mut self,
        project: ProjectId,
        scope: S,
        action: TableAction<S::Flow>,
    ) -> Applied {
        let owner = self.world.owner(project, Some(scope.into()))?;
        Tables {
            edit: self,
            project,
            scope,
            owner,
        }
        .apply(action)
    }
}

fn leaves<T: rows::Leaf>(w: &World, parent: Entity) -> impl Iterator<Item = &T> {
    let read = w.reader::<T>();
    nodes::<T::Key>(w, parent).map(move |e| read(e).expect("missing flow row"))
}

pub(super) fn balance_keys<F: FlowKey>(w: &World, scope: Entity) -> impl Iterator<Item = &F> {
    let term = w.reader::<TargetTerm<F>>();
    let terms = nodes::<TargetExpressionId>(w, scope)
        .flat_map(move |e| nodes::<TargetTermId>(w, e))
        .map(move |id| term(id).expect("committed term"));
    crate::solve::inputs::balance_keys(leaves(w, scope), leaves(w, scope), terms)
}

impl<S: TableId<Flow = F>, F: FlowKey> Tables<'_, '_, S> {
    fn apply(mut self, action: TableAction<F>) -> Applied {
        let (table, outcome) = match action {
            TableAction::Target(edit) => (row::Table::Targets, self.edit_target(edit)),
            TableAction::TargetExpression(edit) => {
                (row::Table::TargetExpressions, self.edit_expression(edit))
            }
            TableAction::ExternalInput(edit) => (row::Table::ExternalInputs, self.edit_input(edit)),
        };
        // Prefer an exact scalar address when the edit supplied one.
        self.edit
            .row
            .get_or_insert((self.project, self.scope.into(), row::Row::Table(table)));
        outcome
    }

    fn edit_target(&mut self, action: TargetAction<F>) -> Applied {
        use TargetAction::*;
        match action {
            Add { id, flow, amount } => self.add_targets(once(FlowTarget {
                id: id.unwrap_or_default(),
                flow,
                amount,
            })),
            AddMany { targets } => self.add_targets(targets.into_iter().map(|target| FlowTarget {
                id: TargetId::default(),
                flow: target.flow,
                amount: target.amount,
            })),
            Remove { target } => self.remove_target(target),
            SetFlow { target, flow } => self.set_flow(target, flow),
            SetAmount { target, amount } => self.set_amount(target, amount),
            Reorder { target, position } => self.reorder_target(target, position),
        }
    }

    fn edit_expression(&mut self, action: TargetExpressionAction<F>) -> Applied {
        use TargetExpressionAction::*;
        match action {
            Add {
                id,
                constant,
                terms,
            } => self.add_expression(TargetExpression {
                id: id.unwrap_or_default(),
                constant,
                terms: terms
                    .into_iter()
                    .map(|term| TargetTerm {
                        id: term.id.unwrap_or_default(),
                        flow: term.flow,
                        coefficient: term.coefficient,
                    })
                    .collect(),
            }),
            Remove { expression } => self.remove_expression(expression),
            SetConstant {
                expression,
                constant,
            } => self.set_constant(expression, constant),
            Reorder {
                expression,
                position,
            } => self.reorder_expression(expression, position),
            AddTerm {
                expression,
                id,
                flow,
                coefficient,
            } => self.add_term(
                expression,
                TargetTerm {
                    id: id.unwrap_or_default(),
                    flow,
                    coefficient,
                },
            ),
            RemoveTerm { expression, term } => self.remove_term(expression, term),
            SetTermFlow {
                expression,
                term,
                flow,
            } => self.set_term_flow(expression, term, flow),
            SetTermCoefficient {
                expression,
                term,
                coefficient,
            } => self.set_coefficient(expression, term, coefficient),
            ReorderTerm {
                expression,
                term,
                position,
            } => self.reorder_term(expression, term, position),
        }
    }

    fn edit_input(&mut self, action: ExternalInputAction<F>) -> Applied {
        use ExternalInputAction::*;
        match action {
            SetPrices { prices } => self.set_prices(prices),
            Add { id, flow, penalty } => self.add_input(ExternalInput {
                id: id.unwrap_or_default(),
                flow,
                penalty,
            }),
            Remove { input } => self.remove_input(input),
            SetFlow { input, flow } => self.set_input_flow(input, flow),
            SetPenalty { input, penalty } => self.set_penalty(input, penalty),
            Reorder { input, position } => self.reorder_input(input, position),
            SetOrder { inputs } => {
                // A bijection of uniquely addressed inputs changes no prices or row bindings.
                let changed = reorder_all(
                    &mut self.edit.world.w,
                    self.owner,
                    inputs,
                    "外供",
                    RuntimeError::ExternalInputNotFound,
                )?;
                if !changed {
                    return Ok(Outcome::none());
                }
                self.edit.touch(self.owner);
                Ok(Outcome::reorder_if(true, self.project, self.scope.into()))
            }
        }
    }

    fn solve(&mut self) -> Outcome {
        invalidation(&mut self.edit.world.w, self.owner).solve = self.edit.rev;
        self.edit.touch(self.owner);
        Outcome::solve(self.project, self.scope.into())
    }

    // Changes to effective quality clear both scalar and table hints.
    fn scalar(&mut self, cell: DocumentCell) {
        self.edit.row = Some((self.project, self.scope.into(), row::Row::Scalar(cell)));
    }

    fn change<T: Clone + Send + Sync + 'static>(
        &mut self,
        id: Entity,
        update: impl FnOnce(&mut T) -> bool,
        flow: fn(&T) -> Option<&F>,
    ) -> Applied {
        let old = part::<T>(self.edit.state.world(), id);
        let mut next = old.clone();
        if !update(&mut next) {
            return Ok(Outcome::none());
        }
        let w = &mut self.edit.world.w;
        quality::change_flow(
            w,
            self.owner,
            flow(old).map(F::flow),
            flow(&next).map(F::flow),
        );
        w.insert(id, next);
        w.insert(id, Changed(self.edit.rev));
        Ok(self.solve())
    }

    fn remove<T: rows::Leaf>(
        &mut self,
        parent: Entity,
        (index, id): (usize, Entity),
        flow: fn(&T) -> Option<&F>,
    ) -> Applied {
        let row = part::<T>(self.edit.state.world(), id);
        quality::change_flow(
            &mut self.edit.world.w,
            self.owner,
            flow(row).map(F::flow),
            None,
        );
        self.erase::<T::Key>(parent, index)
    }

    fn erase<T: Key>(&mut self, parent: Entity, index: usize) -> Applied {
        let w = &mut self.edit.world.w;
        erase::<T>(w, parent, index);
        Ok(self.solve())
    }

    fn reorder<K: Key>(&mut self, parent: Entity, index: usize, position: usize) -> Applied {
        let w = &mut self.edit.world.w;
        if !move_child::<K>(w, parent, index, position) {
            return Ok(Outcome::none());
        }
        // Sibling addresses are unique. A move changes neither the row's
        // lifetime nor its value or the sum of a group of direct orders.
        self.edit.touch(self.owner);
        Ok(Outcome::reorder_if(true, self.project, self.scope.into()))
    }

    fn target(&self, id: TargetId) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), self.owner, id).ok_or(RuntimeError::TargetNotFound(id))
    }

    fn add_targets(&mut self, targets: impl ExactSizeIterator<Item = FlowTarget<F>>) -> Applied {
        if targets.len() == 0 {
            return Ok(Outcome::none());
        }
        let old = order::<TargetId>(self.edit.ecs(), self.owner);
        let mut next = Vec::with_capacity(old.len() + targets.len());
        next.extend_from_slice(old);
        let mut outcome = self.solve();
        outcome.created.targets.reserve(targets.len());
        for mut target in targets {
            if target.id.0 != 0 && lookup(self.edit.ecs(), self.owner, target.id).is_some() {
                return Err(RuntimeError::DuplicateId("目标"));
            }
            validate_finite("目标速率", target.amount)?;
            if target.id.0 == 0 {
                target.id = self.edit.allocate_id();
            } else {
                // Only the single-row command can request an ID.
                self.edit.assign_edit_ids(once(&mut target.id.0));
            }
            let w = &mut self.edit.world.w;
            quality::change_flow(w, self.owner, None, Some(F::flow(&target.flow)));
            next.push(tree::spawn(w, self.owner, &target, self.edit.rev));
            outcome.created.target(target.id);
        }
        set_order::<TargetId>(&mut self.edit.world.w, self.owner, next);
        Ok(outcome)
    }

    fn remove_target(&mut self, target: TargetId) -> Applied {
        self.remove::<FlowTarget<F>>(self.owner, self.target(target)?, |r| Some(&r.flow))
    }

    fn set_flow(&mut self, target: TargetId, flow: F) -> Applied {
        let (_, id) = self.target(target)?;
        self.change::<FlowTarget<F>>(id, |r| replace(&mut r.flow, flow), |r| Some(&r.flow))
    }

    fn set_amount(&mut self, target: TargetId, amount: f64) -> Applied {
        validate_finite("目标速率", amount)?;
        let (index, id) = self.target(target)?;
        self.scalar(DocumentCell::Amount { index, id: target });
        self.change::<FlowTarget<F>>(id, |r| replace(&mut r.amount, amount), |_| None)
    }

    fn reorder_target(&mut self, target: TargetId, position: usize) -> Applied {
        let (index, _) = self.target(target)?;
        self.reorder::<TargetId>(self.owner, index, position)
    }

    fn expression(&self, id: TargetExpressionId) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), self.owner, id).ok_or(RuntimeError::TargetExpressionNotFound(id))
    }

    fn term(&self, parent: Entity, id: TargetTermId) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), parent, id).ok_or(RuntimeError::TargetTermNotFound(id))
    }

    fn add_expression(&mut self, mut expression: TargetExpression<F>) -> Applied {
        if expression.id.0 != 0 && lookup(self.edit.ecs(), self.owner, expression.id).is_some() {
            return Err(RuntimeError::DuplicateId("目标表达式"));
        }
        validate_finite("目标表达式常数", expression.constant)?;
        // The LP has a single coefficient per exact flow, including its
        // location. Do not use the alias rules specific to external prices.
        let mut flows = HashSet::with_capacity(expression.terms.len());
        for term in &expression.terms {
            validate_finite("目标项系数", term.coefficient)?;
            if !flows.insert(&term.flow) {
                return Err(RuntimeError::DuplicateExpressionFlow);
            }
        }
        self.edit.assign_edit_ids(
            once(&mut expression.id.0)
                .chain(expression.terms.iter_mut().map(|term| &mut term.id.0)),
        );
        let w = &mut self.edit.world.w;
        append(w, self.owner, &expression, self.edit.rev, None);
        let mut outcome = self.solve();
        outcome.created.expression(expression.id);
        for term in &expression.terms {
            quality::change_flow(
                &mut self.edit.world.w,
                self.owner,
                None,
                term.active_flow().map(F::flow),
            );
            outcome.created.term(term.id);
        }
        Ok(outcome)
    }

    fn remove_expression(&mut self, expression: TargetExpressionId) -> Applied {
        let (index, id) = self.expression(expression)?;
        for term in leaves::<TargetTerm<F>>(self.edit.state.world(), id) {
            quality::change_flow(
                &mut self.edit.world.w,
                self.owner,
                term.active_flow().map(F::flow),
                None,
            );
        }
        self.erase::<TargetExpressionId>(self.owner, index)
    }

    fn set_constant(&mut self, expression: TargetExpressionId, constant: f64) -> Applied {
        validate_finite("目标表达式常数", constant)?;
        let (index, id) = self.expression(expression)?;
        self.scalar(DocumentCell::Constant {
            index,
            id: expression,
        });
        self.change::<Constant>(id, |r| replace(&mut r.0, constant), |_| None)
    }

    fn reorder_expression(&mut self, expression: TargetExpressionId, position: usize) -> Applied {
        let (index, _) = self.expression(expression)?;
        self.reorder::<TargetExpressionId>(self.owner, index, position)
    }

    fn check_term_flow(
        &self,
        parent: Entity,
        current: Option<Entity>,
        flow: &F,
    ) -> Result<(), RuntimeError> {
        let w = self.edit.ecs();
        let read = w.reader::<TargetTerm<F>>();
        if nodes::<TargetTermId>(w, parent)
            .any(|id| Some(id) != current && &read(id).expect("missing term").flow == flow)
        {
            return Err(RuntimeError::DuplicateExpressionFlow);
        }
        Ok(())
    }

    fn add_term(&mut self, expression: TargetExpressionId, mut term: TargetTerm<F>) -> Applied {
        let parent = self.expression(expression)?.1;
        if term.id.0 != 0 && lookup(self.edit.ecs(), parent, term.id).is_some() {
            return Err(RuntimeError::DuplicateId("目标项"));
        }
        validate_finite("目标项系数", term.coefficient)?;
        self.check_term_flow(parent, None, &term.flow)?;
        self.edit.assign_edit_ids(once(&mut term.id.0));
        let w = &mut self.edit.world.w;
        quality::change_flow(w, self.owner, None, term.active_flow().map(F::flow));
        append(w, parent, &term, self.edit.rev, None);
        let mut outcome = self.solve();
        outcome.created.term(term.id);
        Ok(outcome)
    }

    fn remove_term(&mut self, expression: TargetExpressionId, term: TargetTermId) -> Applied {
        let parent = self.expression(expression)?.1;
        self.remove::<TargetTerm<F>>(parent, self.term(parent, term)?, TargetTerm::active_flow)
    }

    fn set_term_flow(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
        flow: F,
    ) -> Applied {
        let parent = self.expression(expression)?.1;
        let (_, id) = self.term(parent, term)?;
        self.check_term_flow(parent, Some(id), &flow)?;
        self.change::<TargetTerm<F>>(id, |r| replace(&mut r.flow, flow), TargetTerm::active_flow)
    }

    fn set_coefficient(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
        coefficient: f64,
    ) -> Applied {
        validate_finite("目标项系数", coefficient)?;
        let (index, parent) = self.expression(expression)?;
        let (term_index, id) = self.term(parent, term)?;
        self.scalar(DocumentCell::Coefficient {
            index,
            id: expression,
            term_index,
            term,
        });
        self.change::<TargetTerm<F>>(
            id,
            |r| replace(&mut r.coefficient, coefficient),
            TargetTerm::active_flow,
        )
    }

    fn reorder_term(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
        position: usize,
    ) -> Applied {
        let parent = self.expression(expression)?.1;
        let (index, _) = self.term(parent, term)?;
        self.reorder::<TargetTermId>(parent, index, position)
    }

    fn inputs(&self) -> impl Iterator<Item = (Entity, &ExternalInput<F>)> {
        let w = self.edit.ecs();
        let read = w.reader::<ExternalInput<F>>();
        nodes::<ExternalInputId>(w, self.owner)
            .map(move |id| (id, read(id).expect("missing input")))
    }

    fn set_prices(&mut self, prices: Vec<ExternalPrice<F>>) -> Applied {
        if prices.is_empty() {
            return Ok(Outcome::none());
        }
        let plan = supply::price_edits(self.inputs(), &prices)?;
        let mut changed = false;
        let mut added = Vec::new();
        let mut next = None;
        for (index, entity) in plan {
            let price = &prices[index];
            if let Some(id) = entity {
                let w = &mut self.edit.world.w;
                if part::<ExternalInput<F>>(w, id).penalty != price.penalty {
                    w.get_mut::<ExternalInput<F>>(id).unwrap().penalty = price.penalty;
                    w.insert(id, Changed(self.edit.rev));
                    changed = true;
                }
            } else {
                let id = self.edit.allocate_id();
                let row = ExternalInput {
                    id,
                    flow: price.flow.clone(),
                    penalty: price.penalty,
                };
                let w = &mut self.edit.world.w;
                quality::change_flow(w, self.owner, None, Some(F::flow(&row.flow)));
                next.get_or_insert_with(|| order::<ExternalInputId>(w, self.owner).to_vec())
                    .push(tree::spawn(w, self.owner, &row, self.edit.rev));
                added.push(id);
            }
        }
        if let Some(order) = next {
            set_order::<ExternalInputId>(&mut self.edit.world.w, self.owner, order);
        } else if !changed {
            return Ok(Outcome::none());
        }
        let mut outcome = self.solve();
        outcome.created.external_inputs = added;
        Ok(outcome)
    }

    fn add_input(&mut self, mut input: ExternalInput<F>) -> Applied {
        validate_non_negative("外供单价", input.penalty)?;
        if let Some(row) = supply::find(
            leaves::<ExternalInput<F>>(self.edit.ecs(), self.owner),
            &input.flow,
        ) {
            return Ok(Outcome::existing_input(row.id, row.penalty));
        }
        if input.id.0 != 0 && lookup(self.edit.ecs(), self.owner, input.id).is_some() {
            return Err(RuntimeError::DuplicateId("外部输入"));
        }
        self.edit.assign_edit_ids(once(&mut input.id.0));
        let w = &mut self.edit.world.w;
        quality::change_flow(w, self.owner, None, Some(F::flow(&input.flow)));
        append(w, self.owner, &input, self.edit.rev, None);
        let mut outcome = self.solve();
        outcome.created.external_input(input.id);
        Ok(outcome)
    }

    fn input(&self, input: ExternalInputId) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), self.owner, input).ok_or(RuntimeError::ExternalInputNotFound(input))
    }

    fn remove_input(&mut self, input: ExternalInputId) -> Applied {
        self.remove::<ExternalInput<F>>(self.owner, self.input(input)?, |r| Some(&r.flow))
    }

    fn set_input_flow(&mut self, input: ExternalInputId, flow: F) -> Applied {
        let (_, id) = self.input(input)?;
        let others = self
            .inputs()
            .filter_map(|(e, row)| (e != id).then_some(row));
        supply::check_move(others, &flow)?;
        self.change::<ExternalInput<F>>(id, |r| replace(&mut r.flow, flow), |r| Some(&r.flow))
    }

    fn set_penalty(&mut self, input: ExternalInputId, penalty: f64) -> Applied {
        validate_non_negative("外供单价", penalty)?;
        let (index, id) = self.input(input)?;
        self.scalar(DocumentCell::Penalty { index, id: input });
        self.change::<ExternalInput<F>>(id, |r| replace(&mut r.penalty, penalty), |_| None)
    }

    fn reorder_input(&mut self, input: ExternalInputId, position: usize) -> Applied {
        let (index, _) = self.input(input)?;
        self.reorder::<ExternalInputId>(self.owner, index, position)
    }
}
