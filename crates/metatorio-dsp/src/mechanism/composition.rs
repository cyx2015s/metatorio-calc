//! Composition during projection, before the LP exists. An extension
//! depends on a selected choice contract, never on a fallback implementation.
use super::{Context, Families, Process, decode, encode};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    any::TypeId,
    collections::{BTreeMap, HashMap},
    marker::PhantomData,
    sync::OnceLock,
};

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
        if self.families.resolve(kind)?.choice_type() != TypeId::of::<C>() {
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
        let slot = self
            .batches
            .and_then(|b| b.0.get(kind))
            .ok_or_else(|| format!("只能在候选生成时请求 {kind} 的选择"))?;
        if let Some(batch) = slot.get() {
            return Ok(batch);
        }
        let family = self.families.resolve(kind)?;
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
        let f = self.ctx.families.resolve(self.kind)?;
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

/// Per automatic solve. Empty in manual mode, gone before pricing.
pub(super) struct Batches<'a>(BTreeMap<&'a str, OnceLock<Batch>>);

impl<'a> Batches<'a> {
    pub(super) fn new(families: &'a Families) -> Self {
        Self(
            families
                .0
                .keys()
                .map(|k| (k.as_str(), OnceLock::new()))
                .collect(),
        )
    }
    pub(super) fn prepare(&self, ctx: Context<'_>) -> Result<(), String> {
        let ctx = Context {
            batches: Some(self),
            ..ctx
        };
        for name in self.0.keys() {
            ctx.generated(name)?;
        }
        Ok(())
    }

    pub(super) fn into_rows(self) -> impl Iterator<Item = (&'a str, Vec<(Value, Process)>)> {
        self.0
            .into_iter()
            .map(|(name, slot)| (name, slot.into_inner().expect("prepared batch").rows))
    }
}
