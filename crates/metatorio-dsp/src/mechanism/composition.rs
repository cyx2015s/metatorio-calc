//! Composition during projection, before the LP exists. An extension
//! depends on a selected choice contract, never on a fallback implementation.
use super::{BoundFamily, Context, Draw, Process, decode, encode};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{any::TypeId, collections::HashMap, marker::PhantomData, sync::OnceLock};

/// Read a selected family through the exact Rust choice type shared by
/// the two plugins. An unrelated plugin reusing the same ID or JSON shape
/// cannot silently become a physical basis for derived operations.
pub struct Basis<'a, C> {
    family: BoundFamily<'a>,
    _choice: PhantomData<C>,
}

impl<C> Basis<'_, C> {
    /// Share a declared limit without having to copy a whole process.
    pub fn draw(&self, key: &str, unit: &str, amount: f64) -> Result<Draw, String> {
        self.family.draw(key, unit, amount)
    }
}

impl<'a> Context<'a> {
    pub fn basis<C: 'static>(self, kind: &str) -> Result<Basis<'a, C>, String> {
        let family = self.family(kind)?;
        if family.methods.choice_type() != TypeId::of::<C>() {
            return Err(format!("生产机制 {kind} 没有提供所需的选择类型"));
        }
        Ok(Basis {
            family,
            _choice: PhantomData,
        })
    }
}

impl<'a> BoundFamily<'a> {
    // The chain lives on this call stack, including recursion through
    // explicit lines. Do not use recursive OnceLock initialization.
    fn visit<T>(&self, call: impl FnOnce(Context<'_>) -> Result<T, String>) -> Result<T, String> {
        let parents = std::iter::successors(self.ctx.caller, |f| f.ctx.caller);
        if parents.clone().any(|f| f.slot == self.slot) {
            let mut path: Vec<_> = parents.map(|f| f.kind).collect();
            path.reverse();
            path.push(self.kind);
            return Err(format!("生产机制循环依赖 {}", path.join(" → ")));
        }
        call(Context {
            caller: Some(self),
            ..self.ctx
        })
    }

    pub(super) fn expand_line(&self, choice: &Value) -> Result<(Value, Process), String> {
        self.visit(|ctx| self.methods.expand_line(ctx, choice))
    }

    fn generated(&self) -> Result<&'a Batch, String> {
        let kind = self.kind;
        let batches = self
            .ctx
            .batches
            .ok_or_else(|| format!("只能在候选生成时请求 {kind} 的选择"))?;
        let slot = &batches.0[self.slot];
        if let Some(batch) = slot.get() {
            return Ok(batch);
        }
        let settings = self.ctx.project.rules().parameters.get(kind);
        let rows = self
            .visit(|ctx| self.methods.generate_all(ctx, settings))
            .map_err(|e| format!("{kind} 候选生成失败，{e}"))?;
        let _ = slot.set(Batch {
            rows,
            index: OnceLock::new(),
        });
        Ok(slot.get().expect("published generation batch"))
    }
}

impl<C: DeserializeOwned + Serialize> Basis<'_, C> {
    /// Respect the producer's settings and actual proposal set. The same
    /// batch is consumed by the planner regardless of registration order.
    pub fn choices(&self) -> Result<Vec<C>, String> {
        self.family
            .generated()?
            .rows
            .iter()
            .map(|(choice, _)| decode(choice))
            .collect()
    }

    /// A hand-selected line can be valid without belonging to a search
    /// heuristic. An automatically derived line must have a generated parent.
    pub fn expand(&self, choice: &C) -> Result<Process, String> {
        let key = encode(choice)?;
        if self.family.ctx.batches.is_some() {
            let batch = self.family.generated()?;
            let index = batch.index.get_or_init(|| {
                batch
                    .rows
                    .iter()
                    .enumerate()
                    .map(|(i, (k, _))| (k.clone(), i))
                    .collect()
            });
            let i = index
                .get(&key)
                .ok_or_else(|| format!("{} 未提供候选 {key}", self.family.kind))?;
            return Ok(batch.rows[*i].1.clone());
        }
        let (selected, work) = self.family.expand_line(&key)?;
        if selected != key {
            return Err(format!("{} 改写了生产选择 {key}", self.family.kind));
        }
        Ok(work)
    }
}

struct Batch {
    rows: Vec<(Value, Process)>,
    // Only a family actually used as a basis needs an index by choice.
    index: OnceLock<HashMap<Value, usize>>,
}

/// A dependency may fill a later slot first. Consume the slots in the
/// original registry order, independent of that traversal.
pub(super) struct Batches(Vec<OnceLock<Batch>>);

impl Batches {
    pub(super) fn generate(
        ctx: Context<'_>,
    ) -> Result<impl Iterator<Item = (BoundFamily<'_>, Vec<(Value, Process)>)>, String> {
        let count = ctx.families.0.len();
        let batches = Self((0..count).map(|_| OnceLock::new()).collect());
        let active = Context {
            batches: Some(&batches),
            ..ctx
        };
        for index in 0..count {
            active.family_at(index).generated()?;
        }
        Ok(batches.0.into_iter().enumerate().map(move |(index, slot)| {
            (
                ctx.family_at(index),
                slot.into_inner().expect("prepared batch").rows,
            )
        }))
    }
}
