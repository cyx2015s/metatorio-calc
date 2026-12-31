//! Intern a physical balance under the actual entity that owns it.
//! A facet is a typed component on that entity. Only observed states are
//! allocated. A new role or another grade never expands a cross product.
use super::{DualVar, Role};
use crate::{AIndexMap, PrototypeWorld};
use metatorio_ecs::Entity;

/// A particular port lives in this World and its descendants. A new branch
/// can append ports without making its local handles valid in a sibling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FlowId(Entity);

/// All observed states of one role on one subject. The component type is
/// part of the identity, even for two roles with the same state type.
#[derive(Clone)]
struct Ports<R: Role>(AIndexMap<R::State, FlowId>);

#[derive(Clone, Copy)]
struct Source {
    subject: Entity,
    slot: usize,
}

impl PrototypeWorld {
    pub fn bind(&mut self, flow: &DualVar) -> Result<FlowId, String> {
        flow.0.get_ref().bind(self, flow)
    }

    pub(super) fn attach<R: Role + Clone>(
        &mut self,
        role: &R,
        flow: &DualVar,
    ) -> Result<FlowId, String> {
        let (subject, state) = role.resolve(self);
        if !self.world().contains(subject) {
            return Err(format!("流引用的原型不属于当前目录 {flow:?}"));
        }
        let existing = self.world().get::<Ports<R>>(subject);
        if let Some(&id) = existing.and_then(|p| p.0.get(&state)) {
            // Never let a partial extension projection silently alias two
            // distinct declarations. Choosing a canonical spelling is the
            // responsibility of the declaration's constructor.
            let first = self.flow(id).expect("bound port");
            return if first == flow {
                Ok(id)
            } else {
                Err(format!(
                    "不同的流绑定到了同一个原型和状态 {first:?} / {flow:?}"
                ))
            };
        }
        if existing.is_none() {
            self.world_mut()
                .insert(subject, Ports::<R>(Default::default()));
        }
        let w = self.world_mut();
        let id = FlowId(w.spawn());
        let ports = w.get_mut::<Ports<R>>(subject).expect("role installed");
        let (slot, _) = ports.0.insert_full(state, id);
        w.insert(id.0, Source { subject, slot });
        w.insert(id.0, flow.clone());
        Ok(id)
    }

    pub fn flow(&self, id: FlowId) -> Option<&DualVar> {
        self.world().get(id.0)
    }
    pub fn subject(&self, id: FlowId) -> Option<Entity> {
        Some(self.world().get::<Source>(id.0)?.subject)
    }
    pub fn port<R: Role + Clone>(&self, subject: Entity, state: &R::State) -> Option<FlowId> {
        self.world().get::<Ports<R>>(subject)?.0.get(state).copied()
    }
    pub fn state<R: Role + Clone>(&self, id: FlowId) -> Option<&R::State> {
        let source = self.world().get::<Source>(id.0)?;
        let ports = self.world().get::<Ports<R>>(source.subject)?;
        let (state, owner) = ports.0.get_index(source.slot)?;
        (*owner == id).then_some(state)
    }
}
