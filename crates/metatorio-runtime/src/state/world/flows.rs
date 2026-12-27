//! Edit typed rows in the unpublished World. The sibling list only
//! changes on insert/delete/move. In particular a term is neither its parent
//! expression nor a reason to invalidate a pending edit of the constant.
use super::*;
use crate::supply::{self, Entry};
use crate::{ExternalPrice, LocatedExternalInput, UniverseId};
use metatorio_core::DualVar;
use metatorio_solver::ItemIdent;
use rows::Constant;
use std::collections::HashSet;

type Applied = Result<Outcome, RuntimeError>;

impl read::ReadScope<'_> {
    pub(in crate::state) fn flow_table<I: Entry + Node>(
        self,
        table: row::Table,
    ) -> DocumentTable<I::Flow, I>
    where
        I::Flow: Send + Sync + 'static,
    {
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

pub(in crate::state) struct Tables<'a, 'tx, I: Entry> {
    edit: &'a mut Edit<'tx>,
    project: ProjectId,
    scope: AnalysisScope,
    owner: Entity,
    base: fn(&I::Flow) -> &DualVar,
}

impl<'a, 'tx> Tables<'a, 'tx, ExternalInput> {
    pub(in crate::state) fn factory(
        edit: &'a mut Edit<'tx>,
        project: ProjectId,
        id: FactoryId,
        owner: Entity,
    ) -> Self {
        Self {
            edit,
            project,
            scope: AnalysisScope::Factory(id),
            owner,
            base: |f| f,
        }
    }
}

impl<'a, 'tx> Tables<'a, 'tx, LocatedExternalInput> {
    pub(in crate::state) fn universe(
        edit: &'a mut Edit<'tx>,
        project: ProjectId,
        id: UniverseId,
        owner: Entity,
    ) -> Self {
        Self {
            edit,
            project,
            scope: AnalysisScope::Universe(id),
            owner,
            base: |f| &f.flow,
        }
    }
}

// Legacy list operations report this for a missing ordinary row. Edits of
// named fields have more specific diagnostics, as do located targets.
const MISSING: RuntimeError = RuntimeError::InvalidOperation("找不到物品");

fn leaves<T: rows::Leaf>(w: &World, parent: Entity) -> impl Iterator<Item = &T> {
    let read = w.reader::<T>();
    nodes::<T::Key>(w, parent).map(move |e| read(e).expect("missing flow row"))
}

impl<I: Entry + rows::Leaf<Key = ExternalInputId>> Tables<'_, '_, I>
where
    I::Flow: ItemIdent,
{
    pub(in crate::state) fn apply(mut self, action: TableAction<I::Flow>) -> Applied {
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
            .get_or_insert((self.project, self.scope, row::Row::Table(table)));
        outcome
    }

    fn edit_target(&mut self, action: TargetAction<I::Flow>) -> Applied {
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

    fn edit_expression(&mut self, action: TargetExpressionAction<I::Flow>) -> Applied {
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

    fn edit_input(&mut self, action: ExternalInputAction<I::Flow>) -> Applied {
        use ExternalInputAction::*;
        match action {
            SetPrices { prices } => self.set_prices(prices),
            Add { id, flow, penalty } => self.add_input(I::new(
                id.unwrap_or_default(),
                ExternalPrice { flow, penalty },
            )),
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
                Ok(Outcome::reorder_if(true, self.project, self.scope))
            }
        }
    }

    fn solve(&mut self) -> Outcome {
        invalidation(&mut self.edit.world.w, self.owner).solve = self.edit.rev;
        self.edit.touch(self.owner);
        Outcome::solve(self.project, self.scope)
    }

    // Schema and quality changes clear both scalar and table hints at commit.
    fn scalar(&mut self, cell: DocumentCell) {
        self.edit.row = Some((self.project, self.scope, row::Row::Scalar(cell)));
    }

    fn change<T: Clone + Send + Sync + 'static>(
        &mut self,
        id: Entity,
        update: impl FnOnce(&mut T) -> bool,
        flow: fn(&T) -> Option<&I::Flow>,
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
            flow(old).map(self.base),
            flow(&next).map(self.base),
        );
        w.insert(id, next);
        w.insert(id, Changed(self.edit.rev));
        Ok(self.solve())
    }

    fn remove<T: rows::Leaf>(
        &mut self,
        parent: Entity,
        (index, id): (usize, Entity),
        flow: fn(&T) -> &I::Flow,
    ) -> Applied {
        let row = part::<T>(self.edit.state.world(), id);
        quality::change_flow(
            &mut self.edit.world.w,
            self.owner,
            Some((self.base)(flow(row))),
            None,
        );
        self.erase::<T>(parent, index)
    }

    fn erase<T: Node>(&mut self, parent: Entity, index: usize) -> Applied {
        let w = &mut self.edit.world.w;
        erase::<T>(w, parent, index);
        mark_retargeted::<T::Id>(self.edit.state.world(), w, parent, self.edit.rev);
        Ok(self.solve())
    }

    fn reorder<K: Key, R: PartialEq>(
        &mut self,
        parent: Entity,
        index: usize,
        position: usize,
        inputs: impl Fn(&World) -> R,
    ) -> Applied {
        let before = self.edit.state.world();
        let w = &mut self.edit.world.w;
        if !move_child::<K>(w, parent, index, position) {
            return Ok(Outcome::none());
        }
        let rebound = mark_retargeted::<K>(before, w, parent, self.edit.rev);
        // Only direct targets can contribute several times to one key.
        // Preserve their floating point summation order.
        if rebound || inputs(before) != inputs(w) {
            invalidation(w, self.owner).solve = self.edit.rev;
        }
        self.edit.touch(self.owner);
        Ok(Outcome::reorder_if(true, self.project, self.scope))
    }

    fn target(
        &self,
        target: TargetId,
        ordinary: RuntimeError,
    ) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), self.owner, target).ok_or(match self.scope {
            AnalysisScope::Factory(_) => ordinary,
            AnalysisScope::Universe(universe) => {
                RuntimeError::UniverseTargetNotFound { universe, target }
            }
        })
    }

    fn add_targets(
        &mut self,
        targets: impl ExactSizeIterator<Item = FlowTarget<I::Flow>>,
    ) -> Applied {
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
            quality::change_flow(w, self.owner, None, Some((self.base)(&target.flow)));
            next.push(tree::spawn(w, self.owner, &target, self.edit.rev));
            outcome.created.target(target.id);
        }
        set_order::<TargetId>(&mut self.edit.world.w, self.owner, next);
        Ok(outcome)
    }

    fn remove_target(&mut self, target: TargetId) -> Applied {
        self.remove::<FlowTarget<I::Flow>>(self.owner, self.target(target, MISSING)?, |r| &r.flow)
    }

    fn set_flow(&mut self, target: TargetId, flow: I::Flow) -> Applied {
        let (_, id) = self.target(target, RuntimeError::TargetNotFound(target))?;
        self.change::<FlowTarget<I::Flow>>(id, |r| replace(&mut r.flow, flow), |r| Some(&r.flow))
    }

    fn set_amount(&mut self, target: TargetId, amount: f64) -> Applied {
        validate_finite("目标速率", amount)?;
        let (index, id) = self.target(target, RuntimeError::TargetNotFound(target))?;
        self.scalar(DocumentCell::Amount { index, id: target });
        self.change::<FlowTarget<I::Flow>>(id, |r| replace(&mut r.amount, amount), |_| None)
    }

    fn reorder_target(&mut self, target: TargetId, position: usize) -> Applied {
        let (index, id) = self.target(target, MISSING)?;
        let owner = self.owner;
        self.reorder::<TargetId, _>(owner, index, position, |w| {
            let flow = &part::<FlowTarget<I::Flow>>(w, id).flow;
            crate::solve::inputs::targets(
                leaves::<FlowTarget<I::Flow>>(w, owner).filter(|r| &r.flow == flow),
            )
        })
    }

    fn expression(
        &self,
        id: TargetExpressionId,
        ordinary: RuntimeError,
    ) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), self.owner, id).ok_or_else(|| match self.scope {
            AnalysisScope::Factory(_) => ordinary,
            AnalysisScope::Universe(_) => RuntimeError::InvalidValue("目标表达式不存在".into()),
        })
    }

    fn expression_id(&self, id: TargetExpressionId) -> Result<Entity, RuntimeError> {
        Ok(self
            .expression(id, RuntimeError::TargetExpressionNotFound(id))?
            .1)
    }

    fn term(
        &self,
        parent: Entity,
        id: TargetTermId,
        ordinary: RuntimeError,
    ) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), parent, id).ok_or_else(|| match self.scope {
            AnalysisScope::Factory(_) => ordinary,
            AnalysisScope::Universe(_) => RuntimeError::InvalidValue("目标表达式项不存在".into()),
        })
    }

    fn add_expression(&mut self, mut expression: TargetExpression<I::Flow>) -> Applied {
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
                Some((self.base)(&term.flow)),
            );
            outcome.created.term(term.id);
        }
        Ok(outcome)
    }

    fn remove_expression(&mut self, expression: TargetExpressionId) -> Applied {
        let (index, id) = self.expression(expression, MISSING)?;
        for term in leaves::<TargetTerm<I::Flow>>(self.edit.state.world(), id) {
            quality::change_flow(
                &mut self.edit.world.w,
                self.owner,
                Some((self.base)(&term.flow)),
                None,
            );
        }
        self.erase::<TargetExpression<I::Flow>>(self.owner, index)
    }

    fn set_constant(&mut self, expression: TargetExpressionId, constant: f64) -> Applied {
        validate_finite("目标表达式常数", constant)?;
        let (index, id) = self.expression(
            expression,
            RuntimeError::TargetExpressionNotFound(expression),
        )?;
        self.scalar(DocumentCell::Constant {
            index,
            id: expression,
        });
        self.change::<Constant>(id, |r| replace(&mut r.0, constant), |_| None)
    }

    fn reorder_expression(&mut self, expression: TargetExpressionId, position: usize) -> Applied {
        let (index, _) = self.expression(expression, MISSING)?;
        self.reorder::<TargetExpressionId, _>(self.owner, index, position, |_| ())
    }

    fn check_term_flow(
        &self,
        parent: Entity,
        current: Option<Entity>,
        flow: &I::Flow,
    ) -> Result<(), RuntimeError> {
        let w = self.edit.ecs();
        let read = w.reader::<TargetTerm<I::Flow>>();
        // Only exclude the physical row being edited. Siblings in a legacy
        // document can have the same file ID but refer to different flows.
        if nodes::<TargetTermId>(w, parent)
            .any(|id| Some(id) != current && &read(id).expect("missing term").flow == flow)
        {
            return Err(RuntimeError::DuplicateExpressionFlow);
        }
        Ok(())
    }

    fn add_term(
        &mut self,
        expression: TargetExpressionId,
        mut term: TargetTerm<I::Flow>,
    ) -> Applied {
        let parent = self.expression_id(expression)?;
        if term.id.0 != 0 && lookup(self.edit.ecs(), parent, term.id).is_some() {
            return Err(RuntimeError::DuplicateId("目标项"));
        }
        validate_finite("目标项系数", term.coefficient)?;
        self.check_term_flow(parent, None, &term.flow)?;
        self.edit.assign_edit_ids(once(&mut term.id.0));
        let w = &mut self.edit.world.w;
        quality::change_flow(w, self.owner, None, Some((self.base)(&term.flow)));
        append(w, parent, &term, self.edit.rev, None);
        let mut outcome = self.solve();
        outcome.created.term(term.id);
        Ok(outcome)
    }

    fn remove_term(&mut self, expression: TargetExpressionId, term: TargetTermId) -> Applied {
        let parent = self.expression_id(expression)?;
        self.remove::<TargetTerm<I::Flow>>(parent, self.term(parent, term, MISSING)?, |r| &r.flow)
    }

    fn set_term_flow(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
        flow: I::Flow,
    ) -> Applied {
        let parent = self.expression_id(expression)?;
        let (_, id) = self.term(parent, term, RuntimeError::TargetTermNotFound(term))?;
        self.check_term_flow(parent, Some(id), &flow)?;
        self.change::<TargetTerm<I::Flow>>(id, |r| replace(&mut r.flow, flow), |r| Some(&r.flow))
    }

    fn set_coefficient(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
        coefficient: f64,
    ) -> Applied {
        validate_finite("目标项系数", coefficient)?;
        let (index, parent) = self.expression(
            expression,
            RuntimeError::TargetExpressionNotFound(expression),
        )?;
        let (term_index, id) = self.term(parent, term, RuntimeError::TargetTermNotFound(term))?;
        self.scalar(DocumentCell::Coefficient {
            index,
            id: expression,
            term_index,
            term,
        });
        self.change::<TargetTerm<I::Flow>>(
            id,
            |r| replace(&mut r.coefficient, coefficient),
            |_| None,
        )
    }

    fn reorder_term(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
        position: usize,
    ) -> Applied {
        let parent = self.expression_id(expression)?;
        let (index, _) = self.term(parent, term, MISSING)?;
        self.reorder::<TargetTermId, _>(parent, index, position, |_| ())
    }

    fn inputs(&self) -> impl Iterator<Item = (Entity, &I)> {
        let w = self.edit.ecs();
        let read = w.reader::<I>();
        nodes::<ExternalInputId>(w, self.owner)
            .map(move |id| (id, read(id).expect("missing input")))
    }

    fn set_prices(&mut self, prices: Vec<ExternalPrice<I::Flow>>) -> Applied {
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
                if part::<I>(w, id).price() != price.penalty {
                    w.get_mut::<I>(id).unwrap().set_price(price.penalty);
                    w.insert(id, Changed(self.edit.rev));
                    changed = true;
                }
            } else {
                let id = self.edit.allocate_id();
                let row = I::new(id, price.clone());
                let w = &mut self.edit.world.w;
                quality::change_flow(w, self.owner, None, Some((self.base)(row.flow())));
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

    fn add_input(&mut self, mut input: I) -> Applied {
        let name = match self.scope {
            AnalysisScope::Factory(_) => "外部输入惩罚系数",
            AnalysisScope::Universe(_) => "外部输入成本",
        };
        validate_non_negative(name, input.price())?;
        if let Some(row) = supply::find(leaves::<I>(self.edit.ecs(), self.owner), input.flow()) {
            return Ok(Outcome::existing_input(row.id(), row.price()));
        }
        if input.id().0 != 0 && lookup(self.edit.ecs(), self.owner, input.id()).is_some() {
            return Err(RuntimeError::DuplicateId("外部输入"));
        }
        self.edit.assign_edit_ids(once(&mut input.id_mut().0));
        let w = &mut self.edit.world.w;
        quality::change_flow(w, self.owner, None, Some((self.base)(input.flow())));
        append(w, self.owner, &input, self.edit.rev, None);
        let mut outcome = self.solve();
        outcome.created.external_input(input.id());
        Ok(outcome)
    }

    fn input(&self, input: ExternalInputId) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), self.owner, input).ok_or(MISSING)
    }

    fn remove_input(&mut self, input: ExternalInputId) -> Applied {
        self.remove::<I>(self.owner, self.input(input)?, I::flow)
    }

    fn set_input_flow(&mut self, input: ExternalInputId, flow: I::Flow) -> Applied {
        let index = self.input(input);
        // The factory command checks price conflicts before a missing ID.
        if matches!(self.scope, AnalysisScope::Universe(_)) && index.is_err() {
            return Err(MISSING);
        }
        // Only skip the addressed entity. Legacy siblings can share a file ID.
        let current = index.as_ref().ok().map(|&(_, e)| e);
        let others = self
            .inputs()
            .filter_map(|(id, row)| (Some(id) != current).then_some(row));
        supply::check_move(others, &flow)?;
        let (_, id) = index.map_err(|_| RuntimeError::ExternalInputNotFound(input))?;
        self.change::<I>(id, |r| replace(r.flow_mut(), flow), |r| Some(r.flow()))
    }

    fn set_penalty(&mut self, input: ExternalInputId, penalty: f64) -> Applied {
        let missing = match self.scope {
            AnalysisScope::Factory(_) => {
                validate_non_negative("外部输入惩罚系数", penalty)?;
                RuntimeError::ExternalInputNotFound(input)
            }
            AnalysisScope::Universe(_) => {
                if !penalty.is_finite() || penalty < 0.0 {
                    return Err(RuntimeError::InvalidValue(
                        "外部输入成本必须为非负有限数".into(),
                    ));
                }
                MISSING
            }
        };
        let (index, id) = self.input(input).map_err(|_| missing)?;
        self.scalar(DocumentCell::Penalty { index, id: input });
        self.change::<I>(id, |r| r.set_price(penalty), |_| None)
    }

    fn reorder_input(&mut self, input: ExternalInputId, position: usize) -> Applied {
        let (index, _) = self.input(input)?;
        self.reorder::<ExternalInputId, _>(self.owner, index, position, |_| ())
    }
}
