//! Edit typed rows in the unpublished World. The sibling list only
//! changes on insert/delete/move. In particular a term is neither its parent
//! expression nor a reason to invalidate a pending edit of the constant.
use super::*;
use crate::{ExpressionTerm, NewTarget};
use metatorio_core::DualVar;
use metatorio_core::resource::Resource;
use metatorio_factorio_model::{ExternalPrice, supply};
use rows::{Amount, Coefficient, Constant, Penalty};

type Applied = Result<Outcome, RuntimeError>;

pub(in crate::state) struct Tables<'a, 'tx> {
    edit: &'a mut Edit<'tx>,
    project: ProjectId,
    scope: FactoryId,
    owner: Entity,
}

impl<'tx> Edit<'tx> {
    pub(in crate::state) fn table(
        &mut self,
        project: ProjectId,
        scope: FactoryId,
        section: row::Table,
    ) -> Result<Tables<'_, 'tx>, RuntimeError> {
        let owner = self.world.owner(project, Some(scope))?;
        // Scalar writes refine this to one cell. Derived invalidations may
        // require a full publication instead.
        self.row = Some((project, scope, row::Row::Table(section)));
        Ok(Tables {
            edit: self,
            project,
            scope,
            owner,
        })
    }
}

fn resource_entries(w: &World, scope: Entity) -> impl Iterator<Item = Entity> + '_ {
    let terms =
        nodes::<TargetExpressionId>(w, scope).flat_map(move |e| nodes::<TargetTermId>(w, e));
    nodes::<ExternalInputId>(w, scope)
        .chain(nodes::<TargetId>(w, scope))
        .chain(terms)
}

pub(super) fn resources(w: &World, scope: Entity) -> impl Iterator<Item = &Resource> {
    let resource = w.reader::<Resource>();
    resource_entries(w, scope).map(move |e| resource(e).expect("committed resource"))
}

/// Zero orders still require a balance. Only zero expression terms are
/// dormant. Their authored resources stay in the World for later edits.
pub(super) fn balance_keys(w: &World, scope: Entity) -> impl Iterator<Item = &Resource> {
    let resource = w.reader::<Resource>();
    let coefficient = w.reader::<Coefficient>();
    resource_entries(w, scope)
        .filter(move |&e| coefficient(e).is_none_or(|v| v.0 != 0.))
        .map(move |e| resource(e).expect("committed resource"))
}

fn active(w: &World, id: Entity) -> Option<&DualVar> {
    if w.get::<Coefficient>(id).is_some_and(|v| v.0 == 0.) {
        return None;
    }
    w.get::<Resource>(id).map(|r| &r.flow)
}

/// Changing the default may bring an ambient and an explicit address together.
/// Inspect only price and expression keys; ordinary direct orders are additive.
pub(super) fn check_default(
    w: &World,
    owner: Entity,
    default: Option<&Location>,
) -> Result<(), RuntimeError> {
    let key = w.reader::<Resource>();
    let resource = |e| key(e).expect("stored resource");
    metatorio_factorio_model::validate::unique_prices(
        default,
        nodes::<ExternalInputId>(w, owner).map(resource),
    )?;
    for expression in nodes::<TargetExpressionId>(w, owner) {
        metatorio_factorio_model::validate::unique_terms(
            default,
            nodes::<TargetTermId>(w, expression).map(resource),
        )?;
    }
    Ok(())
}

impl Tables<'_, '_> {
    fn default_location(&self) -> Option<Location> {
        part::<metatorio_factorio_model::FactoryEnvironment>(self.edit.ecs(), self.owner)
            .default_location()
    }

    pub(in crate::state) fn edit_target(mut self, action: TargetAction) -> Applied {
        use TargetAction::*;
        match action {
            Add {
                id,
                resource,
                amount,
            } => self.add_targets(once(NewTarget { resource, amount }), id),
            AddMany { targets } => self.add_targets(targets.into_iter(), None),
            Remove { target } => self.remove::<TargetId>(self.owner, self.target(target)?),
            SetFlow { target, resource } => self.change(self.target(target)?.1, resource),
            SetAmount { target, amount } => self.set_amount(target, amount),
            Reorder { target, position } => {
                self.reorder::<TargetId>(self.owner, self.target(target)?.0, position)
            }
        }
    }

    pub(in crate::state) fn edit_expression(mut self, action: TargetExpressionAction) -> Applied {
        use TargetExpressionAction::*;
        match action {
            Add {
                id,
                constant,
                terms,
            } => self.add_expression(id.unwrap_or_default(), constant, terms),
            Remove { expression } => self.remove_expression(expression),
            SetConstant {
                expression,
                constant,
            } => self.set_constant(expression, constant),
            Reorder {
                expression,
                position,
            } => self.reorder::<TargetExpressionId>(
                self.owner,
                self.expression(expression)?.0,
                position,
            ),
            AddTerm {
                expression,
                id,
                resource,
                coefficient,
            } => self.add_term(
                expression,
                ExpressionTerm {
                    id,
                    resource,
                    coefficient,
                },
            ),
            RemoveTerm { expression, term } => {
                let parent = self.expression(expression)?.1;
                self.remove::<TargetTermId>(parent, self.term(parent, term)?)
            }
            SetTermFlow {
                expression,
                term,
                resource,
            } => {
                let parent = self.expression(expression)?.1;
                let e = self.term(parent, term)?.1;
                self.check_term_flow(parent, Some(e), &resource)?;
                self.change(e, resource)
            }
            SetTermCoefficient {
                expression,
                term,
                coefficient,
            } => self.set_coefficient(expression, term, coefficient),
            ReorderTerm {
                expression,
                term,
                position,
            } => {
                let parent = self.expression(expression)?.1;
                self.reorder::<TargetTermId>(parent, self.term(parent, term)?.0, position)
            }
        }
    }

    pub(in crate::state) fn edit_input(mut self, action: ExternalInputAction) -> Applied {
        use ExternalInputAction::*;
        match action {
            SetPrices { prices } => self.set_prices(prices),
            Add {
                id,
                resource,
                penalty,
            } => self.add_input(id.unwrap_or_default(), resource, penalty),
            Remove { input } => self.remove::<ExternalInputId>(self.owner, self.input(input)?),
            SetFlow { input, resource } => {
                let e = self.input(input)?.1;
                if let Some((other, price)) = self.existing_price(&resource, Some(e)) {
                    return Err(supply::duplicate_price(format!(
                        "该资源已有外供 #{}，价格为 {}。请编辑已有价格或先删除重复行。",
                        other.0, price
                    )));
                }
                self.change(e, resource)
            }
            SetPenalty { input, penalty } => self.set_penalty(input, penalty),
            Reorder { input, position } => {
                self.reorder::<ExternalInputId>(self.owner, self.input(input)?.0, position)
            }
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

    // Changes to effective quality clear both scalar and table hints.
    fn scalar(&mut self, cell: DocumentCell) {
        self.edit.row = Some((self.project, self.scope, row::Row::Scalar(cell)));
    }

    fn change<T: PartialEq + Clone + Send + Sync + 'static>(
        &mut self,
        id: Entity,
        value: T,
    ) -> Applied {
        let previous = self.edit.state.world();
        if part::<T>(previous, id) == &value {
            return Ok(Outcome::none());
        }
        let w = &mut self.edit.world.w;
        w.insert(id, value);
        w.insert(id, Changed(self.edit.rev));
        let before = active(previous, id);
        let after = active(w, id);
        if before.and_then(consistency::flow_quality) != after.and_then(consistency::flow_quality) {
            // Split the immutable borrow from the mutation of the refcount column.
            let next = after.cloned();
            quality::change_flow(w, self.owner, before, next.as_ref());
        }
        Ok(self.solve())
    }

    fn remove<K: Key>(&mut self, parent: Entity, (index, id): (usize, Entity)) -> Applied {
        quality::change_flow(
            &mut self.edit.world.w,
            self.owner,
            active(self.edit.state.world(), id),
            None,
        );
        self.erase::<K>(parent, index)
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
        Ok(Outcome::reorder_if(true, self.project, self.scope))
    }

    fn target(&self, id: TargetId) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), self.owner, id).ok_or(RuntimeError::TargetNotFound(id))
    }

    fn add_targets(
        &mut self,
        targets: impl ExactSizeIterator<Item = NewTarget>,
        requested: Option<TargetId>,
    ) -> Applied {
        if targets.len() == 0 {
            return Ok(Outcome::none());
        }
        if let Some(id) = requested
            && id.0 != 0
            && lookup(self.edit.ecs(), self.owner, id).is_some()
        {
            return Err(RuntimeError::DuplicateId("目标"));
        }
        let old = order::<TargetId>(self.edit.ecs(), self.owner);
        let mut next = Vec::with_capacity(old.len() + targets.len());
        next.extend_from_slice(old);
        let mut outcome = self.solve();
        outcome.created.targets.reserve(targets.len());
        for target in targets {
            validate_finite("目标速率", target.amount)?;
            let id = match requested {
                Some(id) => self.edit.assign_edit_id(id),
                _ => self.edit.allocate_id(),
            };
            let w = &mut self.edit.world.w;
            quality::change_flow(w, self.owner, None, Some(&target.resource.flow));
            let row = tree::spawn_key(w, self.owner, id, self.edit.rev);
            w.insert(row, target.resource);
            w.insert(row, Amount(target.amount));
            next.push(row);
            outcome.created.target(id);
        }
        set_order::<TargetId>(&mut self.edit.world.w, self.owner, next);
        Ok(outcome)
    }

    fn set_amount(&mut self, target: TargetId, amount: f64) -> Applied {
        validate_finite("目标速率", amount)?;
        let (index, id) = self.target(target)?;
        self.scalar(DocumentCell::Amount { index, id: target });
        self.change(id, Amount(amount))
    }

    fn expression(&self, id: TargetExpressionId) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), self.owner, id).ok_or(RuntimeError::TargetExpressionNotFound(id))
    }

    fn term(&self, parent: Entity, id: TargetTermId) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), parent, id).ok_or(RuntimeError::TargetTermNotFound(id))
    }

    fn add_expression(
        &mut self,
        mut id: TargetExpressionId,
        constant: f64,
        terms: Vec<ExpressionTerm>,
    ) -> Applied {
        if id.0 != 0 && lookup(self.edit.ecs(), self.owner, id).is_some() {
            return Err(RuntimeError::DuplicateId("目标表达式"));
        }
        validate_finite("目标表达式常数", constant)?;
        metatorio_factorio_model::validate::unique_terms(
            self.default_location().as_ref(),
            terms.iter().map(|t| &t.resource),
        )?;
        let mut keys = Vec::with_capacity(terms.len());
        for term in &terms {
            validate_finite("目标项系数", term.coefficient)?;
            keys.push(term.id.unwrap_or_default());
        }
        self.edit.expression_ids(&mut id, &mut keys);
        let w = &mut self.edit.world.w;
        let parent = tree::spawn_key(w, self.owner, id, self.edit.rev);
        w.insert(parent, Constant(constant));
        link::<TargetExpressionId>(w, self.owner, parent, None);
        let mut outcome = self.solve();
        outcome.created.expression(id);
        let mut rows = Vec::with_capacity(terms.len());
        for (term, key) in terms.into_iter().zip(keys) {
            rows.push(self.spawn_term(parent, key, term));
            outcome.created.term(key);
        }
        set_order::<TargetTermId>(&mut self.edit.world.w, parent, rows);
        Ok(outcome)
    }

    fn spawn_term(&mut self, parent: Entity, key: TargetTermId, term: ExpressionTerm) -> Entity {
        let w = &mut self.edit.world.w;
        if term.coefficient != 0. {
            quality::change_flow(w, self.owner, None, Some(&term.resource.flow));
        }
        let row = tree::spawn_key(w, parent, key, self.edit.rev);
        w.insert(row, term.resource);
        w.insert(row, Coefficient(term.coefficient));
        row
    }

    fn remove_expression(&mut self, expression: TargetExpressionId) -> Applied {
        let (index, id) = self.expression(expression)?;
        let before = self.edit.state.world();
        for term in nodes::<TargetTermId>(before, id) {
            quality::change_flow(
                &mut self.edit.world.w,
                self.owner,
                active(before, term),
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
        self.change(id, Constant(constant))
    }

    fn check_term_flow(
        &self,
        parent: Entity,
        current: Option<Entity>,
        flow: &Resource,
    ) -> Result<(), RuntimeError> {
        let w = self.edit.ecs();
        let read = w.reader::<Resource>();
        let default = self.default_location();
        let key = flow.balance_key_at(default.as_ref());
        if nodes::<TargetTermId>(w, parent).any(|id| {
            Some(id) != current
                && read(id)
                    .expect("missing term")
                    .balance_key_at(default.as_ref())
                    == key
        }) {
            return Err(RuntimeError::DuplicateExpressionFlow);
        }
        Ok(())
    }

    fn add_term(&mut self, expression: TargetExpressionId, term: ExpressionTerm) -> Applied {
        let parent = self.expression(expression)?.1;
        let id = term.id.unwrap_or_default();
        if id.0 != 0 && lookup(self.edit.ecs(), parent, id).is_some() {
            return Err(RuntimeError::DuplicateId("目标项"));
        }
        validate_finite("目标项系数", term.coefficient)?;
        self.check_term_flow(parent, None, &term.resource)?;
        let id = self.edit.assign_edit_id(id);
        let row = self.spawn_term(parent, id, term);
        link::<TargetTermId>(&mut self.edit.world.w, parent, row, None);
        let mut outcome = self.solve();
        outcome.created.term(id);
        Ok(outcome)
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
        self.change(id, Coefficient(coefficient))
    }

    fn inputs(&self) -> impl Iterator<Item = (Entity, &Resource)> {
        let w = self.edit.ecs();
        let resource = w.reader::<Resource>();
        nodes::<ExternalInputId>(w, self.owner)
            .map(move |e| (e, resource(e).expect("external resource")))
    }

    fn existing_price(
        &self,
        resource: &Resource,
        skip: Option<Entity>,
    ) -> Option<(ExternalInputId, f64)> {
        let default = self.default_location();
        let key = resource.supply_key_at(default.as_ref());
        let (e, _) = self
            .inputs()
            .find(|(e, r)| Some(*e) != skip && r.supply_key_at(default.as_ref()) == key)?;
        let w = self.edit.ecs();
        Some((*part(w, e), part::<Penalty>(w, e).0))
    }

    fn spawn_input(&mut self, id: ExternalInputId, resource: Resource, penalty: f64) -> Entity {
        let w = &mut self.edit.world.w;
        quality::change_flow(w, self.owner, None, Some(&resource.flow));
        let row = tree::spawn_key(w, self.owner, id, self.edit.rev);
        w.insert(row, resource);
        w.insert(row, Penalty(penalty));
        row
    }

    fn set_prices(&mut self, prices: Vec<ExternalPrice>) -> Applied {
        if prices.is_empty() {
            return Ok(Outcome::none());
        }
        let plan = supply::price_edits(self.inputs(), &prices, self.default_location().as_ref())?;
        let mut changed = false;
        let mut added = Vec::new();
        let mut next = None;
        for (index, entity) in plan {
            let price = &prices[index];
            if let Some(id) = entity {
                let w = &mut self.edit.world.w;
                if part::<Penalty>(w, id).0 != price.penalty {
                    w.insert(id, Penalty(price.penalty));
                    w.insert(id, Changed(self.edit.rev));
                    changed = true;
                }
            } else {
                let id = self.edit.allocate_id();
                next.get_or_insert_with(|| {
                    order::<ExternalInputId>(self.edit.ecs(), self.owner).to_vec()
                })
                .push(self.spawn_input(id, price.resource.clone(), price.penalty));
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

    fn add_input(&mut self, id: ExternalInputId, resource: Resource, penalty: f64) -> Applied {
        validate_non_negative("外供单价", penalty)?;
        if let Some((key, old)) = self.existing_price(&resource, None) {
            return Ok(Outcome::existing_input(key, old));
        }
        if id.0 != 0 && lookup(self.edit.ecs(), self.owner, id).is_some() {
            return Err(RuntimeError::DuplicateId("外部输入"));
        }
        let id = self.edit.assign_edit_id(id);
        let row = self.spawn_input(id, resource, penalty);
        link::<ExternalInputId>(&mut self.edit.world.w, self.owner, row, None);
        let mut outcome = self.solve();
        outcome.created.external_input(id);
        Ok(outcome)
    }

    fn input(&self, input: ExternalInputId) -> Result<(usize, Entity), RuntimeError> {
        lookup(self.edit.ecs(), self.owner, input).ok_or(RuntimeError::ExternalInputNotFound(input))
    }

    fn set_penalty(&mut self, input: ExternalInputId, penalty: f64) -> Applied {
        validate_non_negative("外供单价", penalty)?;
        let (index, id) = self.input(input)?;
        self.scalar(DocumentCell::Penalty { index, id: input });
        self.change(id, Penalty(penalty))
    }
}
