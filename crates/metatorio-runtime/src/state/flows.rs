//! Typed target, expression and supply edits shared by both scopes. The
//! transaction owns ID reservation and publication. This reducer reads
//! only the table being edited and never stages a write for a no-op.
use std::marker::PhantomData;

use super::*;
use crate::supply::{self, Entry};
use crate::{ExternalPrice, LocatedExternalInput, UniverseId};
use world::FlowRow;

type Applied = Result<Outcome, RuntimeError>;

pub(super) struct Tables<'a, 'tx, I> {
    edit: &'a mut Edit<'tx>,
    project: ProjectId,
    scope: AnalysisScope,
    input: PhantomData<I>,
}

impl<'a, 'tx> Tables<'a, 'tx, ExternalInput> {
    pub(super) fn factory(edit: &'a mut Edit<'tx>, project: ProjectId, id: FactoryId) -> Self {
        Self {
            edit,
            project,
            scope: AnalysisScope::Factory(id),
            input: PhantomData,
        }
    }
}

impl<'a, 'tx> Tables<'a, 'tx, LocatedExternalInput> {
    pub(super) fn universe(edit: &'a mut Edit<'tx>, project: ProjectId, id: UniverseId) -> Self {
        Self {
            edit,
            project,
            scope: AnalysisScope::Universe(id),
            input: PhantomData,
        }
    }
}

// Legacy list operations report this for a missing ordinary row. Edits of
// named fields have more specific diagnostics, as do located targets.
const MISSING: RuntimeError = RuntimeError::InvalidOperation("找不到物品");

impl<I: Entry + FlowRow> Tables<'_, '_, I>
where
    FlowTarget<I::Flow>: FlowRow,
    TargetExpression<I::Flow>: FlowRow,
{
    fn read<T: FlowRow>(&self) -> Result<Vec<T>, RuntimeError> {
        self.edit.table(self.project, self.scope)
    }

    fn write<T: FlowRow>(&mut self, rows: Vec<T>, outcome: Outcome) -> Applied {
        if outcome.changed {
            self.edit.write_table(self.project, self.scope, rows)?;
        }
        Ok(outcome)
    }

    fn solve(&self) -> Outcome {
        match self.scope {
            AnalysisScope::Factory(f) => Outcome::solve_factory(self.project, f),
            // apply_universe attaches the recompute request at its common exit.
            AnalysisScope::Universe(_) => Outcome::meta(self.project),
        }
    }

    fn update<T: FlowRow>(&mut self, rows: Vec<T>, changed: bool) -> Applied {
        self.write(
            rows,
            if changed {
                self.solve()
            } else {
                Outcome::none()
            },
        )
    }

    fn target_index(
        &self,
        rows: &[FlowTarget<I::Flow>],
        target: TargetId,
        ordinary: RuntimeError,
    ) -> Result<usize, RuntimeError> {
        rows.iter()
            .position(|row| row.id == target)
            .ok_or(match self.scope {
                AnalysisScope::Factory(_) => ordinary,
                AnalysisScope::Universe(universe) => {
                    RuntimeError::UniverseTargetNotFound { universe, target }
                }
            })
    }

    pub(super) fn add_target(&mut self, mut target: FlowTarget<I::Flow>) -> Applied {
        let mut rows = self.read::<FlowTarget<I::Flow>>()?;
        if target.id.0 != 0 && rows.iter().any(|r| r.id == target.id) {
            return Err(RuntimeError::DuplicateId("目标"));
        }
        validate_finite("目标速率", target.amount)?;
        self.edit.assign_edit_ids(once(&mut target.id.0));
        let mut outcome = self.solve();
        outcome.created.target(target.id);
        rows.push(target);
        self.write(rows, outcome)
    }

    pub(super) fn remove_target(&mut self, target: TargetId) -> Applied {
        let mut rows = self.read()?;
        rows.remove(self.target_index(&rows, target, MISSING)?);
        self.write(rows, self.solve())
    }

    pub(super) fn set_flow(&mut self, target: TargetId, flow: I::Flow) -> Applied {
        let mut rows = self.read()?;
        let i = self.target_index(&rows, target, RuntimeError::TargetNotFound(target))?;
        let changed = replace(&mut rows[i].flow, flow);
        self.update(rows, changed)
    }

    pub(super) fn set_amount(&mut self, target: TargetId, amount: f64) -> Applied {
        validate_finite("目标速率", amount)?;
        let mut rows = self.read()?;
        let i = self.target_index(&rows, target, RuntimeError::TargetNotFound(target))?;
        let changed = replace(&mut rows[i].amount, amount);
        self.update(rows, changed)
    }

    pub(super) fn reorder_target(&mut self, target: TargetId, position: usize) -> Applied {
        let mut rows = self.read()?;
        let i = self.target_index(&rows, target, MISSING)?;
        let changed = move_item(&mut rows, i, position);
        self.write(rows, Outcome::reorder_if(changed, self.project, self.scope))
    }

    fn expression_index(
        &self,
        rows: &[TargetExpression<I::Flow>],
        id: TargetExpressionId,
        ordinary: RuntimeError,
    ) -> Result<usize, RuntimeError> {
        rows.iter()
            .position(|row| row.id == id)
            .ok_or_else(|| match self.scope {
                AnalysisScope::Factory(_) => ordinary,
                AnalysisScope::Universe(_) => RuntimeError::InvalidValue("目标表达式不存在".into()),
            })
    }

    fn terms<'a>(
        &self,
        rows: &'a mut [TargetExpression<I::Flow>],
        expression: TargetExpressionId,
    ) -> Result<&'a mut Vec<TargetTerm<I::Flow>>, RuntimeError> {
        let i = self.expression_index(
            rows,
            expression,
            RuntimeError::TargetExpressionNotFound(expression),
        )?;
        Ok(&mut rows[i].terms)
    }

    fn term_index(
        &self,
        terms: &[TargetTerm<I::Flow>],
        id: TargetTermId,
        ordinary: RuntimeError,
    ) -> Result<usize, RuntimeError> {
        terms
            .iter()
            .position(|row| row.id == id)
            .ok_or_else(|| match self.scope {
                AnalysisScope::Factory(_) => ordinary,
                AnalysisScope::Universe(_) => {
                    RuntimeError::InvalidValue("目标表达式项不存在".into())
                }
            })
    }

    pub(super) fn add_expression(&mut self, mut expression: TargetExpression<I::Flow>) -> Applied {
        let mut rows = self.read::<TargetExpression<I::Flow>>()?;
        if expression.id.0 != 0 && rows.iter().any(|r| r.id == expression.id) {
            return Err(RuntimeError::DuplicateId("目标表达式"));
        }
        validate_finite("目标表达式常数", expression.constant)?;
        for term in &expression.terms {
            validate_finite("目标项系数", term.coefficient)?;
        }
        self.edit.assign_edit_ids(
            once(&mut expression.id.0)
                .chain(expression.terms.iter_mut().map(|term| &mut term.id.0)),
        );
        let mut outcome = self.solve();
        outcome.created.expression(expression.id);
        for term in &expression.terms {
            outcome.created.term(term.id);
        }
        rows.push(expression);
        self.write(rows, outcome)
    }

    pub(super) fn remove_expression(&mut self, expression: TargetExpressionId) -> Applied {
        let mut rows = self.read()?;
        rows.remove(self.expression_index(&rows, expression, MISSING)?);
        self.write(rows, self.solve())
    }

    pub(super) fn set_constant(
        &mut self,
        expression: TargetExpressionId,
        constant: f64,
    ) -> Applied {
        validate_finite("目标表达式常数", constant)?;
        let mut rows = self.read()?;
        let i = self.expression_index(
            &rows,
            expression,
            RuntimeError::TargetExpressionNotFound(expression),
        )?;
        let changed = replace(&mut rows[i].constant, constant);
        self.update(rows, changed)
    }

    pub(super) fn reorder_expression(
        &mut self,
        expression: TargetExpressionId,
        position: usize,
    ) -> Applied {
        let mut rows = self.read()?;
        let i = self.expression_index(&rows, expression, MISSING)?;
        let changed = move_item(&mut rows, i, position);
        self.write(rows, Outcome::meta_if(changed, self.project))
    }

    pub(super) fn add_term(
        &mut self,
        expression: TargetExpressionId,
        mut term: TargetTerm<I::Flow>,
    ) -> Applied {
        let mut rows = self.read()?;
        let terms = self.terms(&mut rows, expression)?;
        if term.id.0 != 0 && terms.iter().any(|r| r.id == term.id) {
            return Err(RuntimeError::DuplicateId("目标项"));
        }
        validate_finite("目标项系数", term.coefficient)?;
        self.edit.assign_edit_ids(once(&mut term.id.0));
        let mut outcome = self.solve();
        outcome.created.term(term.id);
        terms.push(term);
        self.write(rows, outcome)
    }

    pub(super) fn remove_term(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
    ) -> Applied {
        let mut rows = self.read()?;
        let terms = self.terms(&mut rows, expression)?;
        terms.remove(self.term_index(terms, term, MISSING)?);
        self.write(rows, self.solve())
    }

    pub(super) fn set_term_flow(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
        flow: I::Flow,
    ) -> Applied {
        let mut rows = self.read()?;
        let terms = self.terms(&mut rows, expression)?;
        let i = self.term_index(terms, term, RuntimeError::TargetTermNotFound(term))?;
        let changed = replace(&mut terms[i].flow, flow);
        self.update(rows, changed)
    }

    pub(super) fn set_coefficient(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
        coefficient: f64,
    ) -> Applied {
        validate_finite("目标项系数", coefficient)?;
        let mut rows = self.read()?;
        let terms = self.terms(&mut rows, expression)?;
        let i = self.term_index(terms, term, RuntimeError::TargetTermNotFound(term))?;
        let changed = replace(&mut terms[i].coefficient, coefficient);
        self.update(rows, changed)
    }

    pub(super) fn reorder_term(
        &mut self,
        expression: TargetExpressionId,
        term: TargetTermId,
        position: usize,
    ) -> Applied {
        let mut rows = self.read()?;
        let terms = self.terms(&mut rows, expression)?;
        let i = self.term_index(terms, term, MISSING)?;
        let changed = move_item(terms, i, position);
        self.write(rows, Outcome::reorder_if(changed, self.project, self.scope))
    }

    pub(super) fn set_prices(&mut self, prices: Vec<ExternalPrice<I::Flow>>) -> Applied {
        if prices.is_empty() {
            return Ok(Outcome::none());
        }
        let mut rows = self.read::<I>()?;
        let len = rows.len();
        if !supply::set_prices(&mut rows, prices)? {
            return Ok(Outcome::none());
        }
        let mut outcome = self.solve();
        for row in &mut rows[len..] {
            *row.id_mut() = self.edit.allocate_id();
            outcome.created.external_input(row.id());
        }
        self.write(rows, outcome)
    }

    pub(super) fn add_input(&mut self, mut input: I) -> Applied {
        let name = match self.scope {
            AnalysisScope::Factory(_) => "外部输入惩罚系数",
            AnalysisScope::Universe(_) => "外部输入成本",
        };
        validate_non_negative(name, input.price())?;
        let mut rows = self.read::<I>()?;
        if let Some(row) = supply::find(&rows, input.flow()) {
            return Ok(Outcome::existing_input(row.id(), row.price()));
        }
        if input.id().0 != 0 && rows.iter().any(|r| r.id() == input.id()) {
            return Err(RuntimeError::DuplicateId("外部输入"));
        }
        self.edit.assign_edit_ids(once(&mut input.id_mut().0));
        let mut outcome = self.solve();
        outcome.created.external_input(input.id());
        rows.push(input);
        self.write(rows, outcome)
    }

    fn input_index(rows: &[I], input: ExternalInputId) -> Result<usize, RuntimeError> {
        rows.iter().position(|r| r.id() == input).ok_or(MISSING)
    }

    pub(super) fn remove_input(&mut self, input: ExternalInputId) -> Applied {
        let mut rows = self.read()?;
        rows.remove(Self::input_index(&rows, input)?);
        self.write(rows, self.solve())
    }

    pub(super) fn set_input_flow(&mut self, input: ExternalInputId, flow: I::Flow) -> Applied {
        let mut rows = self.read()?;
        let index = Self::input_index(&rows, input);
        // The factory command checks price conflicts before a missing ID.
        if matches!(self.scope, AnalysisScope::Universe(_)) && index.is_err() {
            return Err(MISSING);
        }
        supply::check_move(&rows, input, &flow)?;
        let i = index.map_err(|_| RuntimeError::ExternalInputNotFound(input))?;
        let changed = replace(rows[i].flow_mut(), flow);
        self.update(rows, changed)
    }

    pub(super) fn set_penalty(&mut self, input: ExternalInputId, penalty: f64) -> Applied {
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
        let mut rows = self.read::<I>()?;
        let i = Self::input_index(&rows, input).map_err(|_| missing)?;
        let changed = rows[i].set_price(penalty);
        self.update(rows, changed)
    }

    pub(super) fn reorder_input(&mut self, input: ExternalInputId, position: usize) -> Applied {
        let mut rows = self.read()?;
        let i = Self::input_index(&rows, input)?;
        let changed = move_item(&mut rows, i, position);
        self.write(rows, Outcome::meta_if(changed, self.project))
    }
}
