//! Additional nonnegative, shared throughput limits over physical processes.
//! A frozen definition needs only its installed native interpreter, not the
//! authoring tools that produced it. Each instance is a project entity.
//! No script, callback or World reference escapes into the solver.

use crate::{
    GAME,
    mechanism::{Capacity, CapacityOwner, Choices, Context, Draw, Process},
    order::nonnegative,
};
use metatorio_games::{Capability, Games, Provider};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub provider: String,
    /// Version of the frozen interpretation, independent of compiler revisions.
    pub version: u32,
    pub data: Value,
    /// Inert input and provenance for an optional authoring tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authoring: Option<Value>,
}

impl Definition {
    pub fn owner(&self) -> CapacityOwner {
        CapacityOwner::Constraint {
            provider: self.provider.clone(),
            version: self.version,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Constraint {
    pub id: String,
    pub definition: Definition,
}

pub struct Constraints;
impl Capability for Constraints {
    const GAME: &'static str = GAME;
    const ID: &'static str = "constraints";
    const COMPOSE: bool = true;
    type Provider = Interpreter;
}

pub struct Interpreter {
    version: u32,
    prepare: Box<dyn Fn(Context<'_>, Value) -> Result<Quota, String> + Send + Sync>,
}

/// One upper bound. The measure is per native activity per second,
/// including all physical ports even if the net balance is zero.
pub struct Quota {
    pub label: String,
    pub unit: String,
    pub maximum: f64,
    /// No installed/generated flag or line cap: the same physical process
    /// must have the same coefficient after adoption into the project.
    pub measure: Box<dyn Fn(&Process) -> Result<f64, String>>,
}

pub fn provider<T: DeserializeOwned>(
    id: &str,
    label: &str,
    description: &str,
    version: u32,
    prepare: impl Fn(Context<'_>, T) -> Result<Quota, String> + Send + Sync + 'static,
) -> Provider {
    Provider::new::<Constraints>(
        id,
        label,
        description,
        Arc::new(Interpreter {
            version,
            prepare: Box::new(move |ctx, data| prepare(ctx, metatorio_json::from_record(data)?)),
        }),
    )
}

pub(crate) fn apply(games: &Games, ctx: Context<'_>, choices: &mut Choices) -> Result<(), String> {
    let mut limits = Vec::new();
    for (_, constraint) in ctx.project.world().iter::<Constraint>() {
        metatorio_tasks::check_cancelled()?;
        let Constraint { id, definition: d } = constraint;
        if id.is_empty()
            || id.len() > 128
            || id.trim() != id
            || id.contains('/')
            || id.contains(char::is_control)
        {
            return Err(format!("约束编号无效 {id:?}"));
        }
        let owner = d.owner();
        let key = owner.caption(id);
        let implementation = games
            .select::<Constraints>(Some(&d.provider))
            .map_err(|e| format!("{key} 需要启用对应约束，{e}"))?
            .provider;
        if d.version == 0 || d.version != implementation.version {
            return Err(format!(
                "{key} 约束版本不兼容，已安装 v{}",
                implementation.version
            ));
        }
        let q = (implementation.prepare)(ctx, d.data.clone())
            .map_err(|e| format!("{key} 参数无效，{e}"))?;
        let key = Capacity {
            key: id.clone(),
            label: q.label,
            unit: q.unit,
            maximum: q.maximum,
        }
        .declare(&mut choices.capacities, owner)?;
        limits.push((key, q.measure));
    }
    if limits.is_empty() {
        return Ok(());
    }
    // Stable order even after remove/re-add and a save/load round trip.
    limits.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut pending = Vec::with_capacity(limits.len());
    for c in &mut choices.candidates {
        metatorio_tasks::check_cancelled()?;
        // Every rule sees the same immutable physical proposal. A declaration
        // cannot read another constraint's provisional draws in insertion order.
        for (key, measure) in &limits {
            let amount = measure(&c.process).map_err(|e| format!("{key} 用量无效，{e}"))?;
            if !nonnegative(amount) {
                return Err(format!("{key} 用量无效"));
            }
            if amount != 0. {
                pending.push(Draw {
                    key: key.clone(),
                    amount,
                });
            }
        }
        c.process.draws.append(&mut pending);
    }
    Ok(())
}
