//! Composition during projection, before the LP exists. An extension
//! depends on a selected choice contract, never on a fallback implementation.
use super::{Context, Process, decode, encode};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{any::TypeId, collections::HashMap, marker::PhantomData, sync::OnceLock};

/// Read a selected family through the exact Rust choice type shared by
/// the two plugins. An unrelated plugin reusing the same ID or JSON shape
/// cannot silently become a physical basis for derived operations.
pub struct Basis<'a, C> {
    ctx: Context<'a>,
    kind: &'a str,
    _choice: PhantomData<C>,
}

impl<'a> Context<'a> {
    pub fn basis<C: 'static>(self, kind: &'a str) -> Result<Basis<'a, C>, String> {
        let (_, family) = self.families.resolve(kind)?;
        if family.choice_type() != TypeId::of::<C>() {
            return Err(format!("生产机制 {kind} 没有提供所需的选择类型"));
        }
        Ok(Basis {
            ctx: self,
            kind,
            _choice: PhantomData,
        })
    }

    // The chain lives on this call stack, including recursion through
    // explicit lines. Do not use recursive OnceLock initialization.
    pub(super) fn visit<T>(
        self,
        kind: &str,
        call: impl FnOnce(Context<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        if self.chain.contains(&kind) {
            return Err(format!(
                "生产机制循环依赖 {} → {kind}",
                self.chain.join(" → ")
            ));
        }
        let mut chain = self.chain.to_vec();
        chain.push(kind);
        call(Context {
            chain: &chain,
            ..self
        })
    }

    fn generated(self, kind: &str) -> Result<&'a Batch, String> {
        let (index, family) = self.families.resolve(kind)?;
        let batches = self
            .batches
            .ok_or_else(|| format!("只能在候选生成时请求 {kind} 的选择"))?;
        let slot = &batches.0[index];
        if let Some(batch) = slot.get() {
            return Ok(batch);
        }
        let settings = self.project.rules().parameters.get(kind);
        let rows = self
            .visit(kind, |ctx| family.generate_all(ctx, settings))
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
        self.ctx
            .generated(self.kind)?
            .rows
            .iter()
            .map(|(choice, _)| decode(choice))
            .collect()
    }

    /// A hand-selected line can be valid without belonging to a search
    /// heuristic. An automatically derived line must have a generated parent.
    pub fn expand(&self, choice: &C) -> Result<Process, String> {
        let key = encode(choice)?;
        if self.ctx.batches.is_some() {
            let batch = self.ctx.generated(self.kind)?;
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
                .ok_or_else(|| format!("{} 未提供候选 {key}", self.kind))?;
            return Ok(batch.rows[*i].1.clone());
        }
        let (_, f) = self.ctx.families.resolve(self.kind)?;
        let (selected, work) = self.ctx.visit(self.kind, |ctx| f.expand_line(ctx, &key))?;
        if selected != key {
            return Err(format!("{} 改写了生产选择 {key}", self.kind));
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
    ) -> Result<impl Iterator<Item = (&str, Vec<(Value, Process)>)>, String> {
        let families = &ctx.families.0;
        let batches = Self(families.keys().map(|_| OnceLock::new()).collect());
        let active = Context {
            batches: Some(&batches),
            ..ctx
        };
        for name in families.keys() {
            active.generated(name)?;
        }
        Ok(families.keys().zip(batches.0).map(|(name, slot)| {
            (
                name.as_str(),
                slot.into_inner().expect("prepared batch").rows,
            )
        }))
    }
}
