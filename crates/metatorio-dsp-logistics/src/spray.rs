//! Spray is a physical operation on a conveyor, distinct from the device
//! using the coated material. A consumer cannot be accelerated by buying
//! more plain ingredients. The model never enumerates a grade per input.
use crate::Transport;
use ecs_app::App;
use metatorio_dsp::{
    catalog::{Coater, Item, Proliferator, Recipe},
    mechanism::{Capacity, Context, Direction, Material, Mechanism, Port, Process, provider},
    vanilla::{Make, Manufacture},
};
use metatorio_games::Provider;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub mod controls;

pub const ID: &str = "spray";

#[derive(
    Debug, Clone, Copy, Eq, PartialEq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Speed,
    Extra,
}

/// Optional search space. Only homogeneous, fully sprayed cargo is admitted.
/// No sprayed ingredient can be imported from, or discarded at, the boundary.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub coater: i32,
    pub transport: Transport,
    pub agents: Vec<i32>,
    pub modes: Vec<Mode>,
    /// The coating material itself must carry the same number of points.
    #[serde(default)]
    pub self_spray: bool,
}

/// Only the coater knows which belt and consumable delivered the points.
/// Identical points reaching a production line are interchangeable.
#[derive(Debug, Deserialize, Serialize, PartialEq, JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Choice {
    Coat {
        item: i32,
        coater: i32,
        transport: Transport,
        agent: i32,
        #[serde(default)]
        self_spray: bool,
    },
    Manufacture {
        recipe: i32,
        machine: i32,
        points: u8,
        mode: Mode,
    },
}

/// The installed vanilla tutorial (section 14) gives the increments per
/// point. These are operating modes, not permanent item or recipe stats.
#[derive(Clone, Copy)]
struct Effect {
    speed_percent: i32,
    extra_permille: i32,
    work_percent: i32,
}

fn effect(points: u8) -> Result<Effect, String> {
    let (speed_percent, extra_permille, work_percent) = match points {
        1 => (125, 125, 130),
        2 => (150, 200, 170),
        3 => (175, 225, 210),
        4 => (200, 250, 250),
        _ => return Err(format!("增产点数 {points} 超出原版范围")),
    };
    Ok(Effect {
        speed_percent,
        extra_permille,
        work_percent,
    })
}

/// The game adds whole bonus uses for each homogeneous dose. The extra
/// charge threshold has a 0.1-use allowance; do the calculation in thousandths
/// to avoid a second rounding convention in the catalog and the LP.
fn charges(agent: Proliferator, self_spray: bool) -> Result<i32, String> {
    if !self_spray {
        return Ok(agent.charges);
    }
    let bonus = i64::from(effect(agent.points)?.extra_permille);
    let base = i64::from(agent.charges);
    i32::try_from(base + (base * bonus + 100) / 1000).map_err(|_| "单份增产剂喷涂次数溢出".into())
}

fn agent(ctx: Context<'_>, coater: i32, id: i32) -> Result<Proliferator, String> {
    let Some(machine) = ctx.catalog.item_component::<Coater>(coater) else {
        return Err(format!("{coater} 不是喷涂机"));
    };
    if !ctx.permits_machine(coater) {
        return Err(format!("喷涂机 {coater} 未解锁或被工程规则禁用"));
    }
    if !machine.agents.contains(&id) {
        return Err(format!("喷涂机 {coater} 不接受物品 {id}"));
    }
    Ok(*ctx
        .catalog
        .item_component::<Proliferator>(id)
        .expect("validated coater consumable"))
}

fn can_gain(ctx: Context<'_>, recipe: &Recipe) -> Result<bool, String> {
    if recipe.non_productive {
        return Ok(false);
    }
    for input in &recipe.inputs {
        if !ctx.catalog.item(input.item)?.productive {
            return Ok(false);
        }
    }
    Ok(true)
}

pub struct Spray;

impl Mechanism for Spray {
    type Choice = Choice;
    type Settings = Settings;

    fn configure(&self, ctx: Context<'_>, s: &Settings) -> Result<Vec<Capacity>, String> {
        s.transport.capacity(ctx)?;
        if s.agents.is_empty()
            || s.modes.is_empty()
            || s.agents.iter().collect::<BTreeSet<_>>().len() != s.agents.len()
            || s.modes.iter().collect::<BTreeSet<_>>().len() != s.modes.len()
        {
            return Err("增产剂和运行模式都必须是非空且无重复的选择".into());
        }
        for &id in &s.agents {
            charges(agent(ctx, s.coater, id)?, s.self_spray)?;
        }
        Ok(vec![])
    }

    fn generate(
        &self,
        ctx: Context<'_>,
        settings: Option<Settings>,
    ) -> Result<Vec<Choice>, String> {
        let Some(s) = settings else { return Ok(vec![]) };
        let mut points = BTreeSet::new();
        let mut result = Vec::new();
        for &id in &s.agents {
            points.insert(agent(ctx, s.coater, id)?.points);
            for (_, item) in ctx.catalog.world().iter::<Item>() {
                result.push(Choice::Coat {
                    item: item.id,
                    coater: s.coater,
                    transport: s.transport,
                    agent: id,
                    self_spray: s.self_spray,
                });
            }
        }
        for Make { machine, recipe } in Manufacture.generate(ctx, None)? {
            let spec = ctx
                .catalog
                .process::<Recipe>(recipe)
                .expect("manufacture recipe");
            let productive = can_gain(ctx, spec)?;
            for &mode in &s.modes {
                if mode == Mode::Extra && !productive {
                    continue;
                }
                for &points in &points {
                    result.push(Choice::Manufacture {
                        recipe,
                        machine,
                        points,
                        mode,
                    });
                }
            }
        }
        Ok(result)
    }

    fn expand(&self, ctx: Context<'_>, choice: &Choice) -> Result<Process, String> {
        match *choice {
            Choice::Coat {
                item,
                coater,
                transport,
                agent: id,
                self_spray,
            } => {
                let spray = agent(ctx, coater, id)?;
                let count = f64::from(charges(spray, self_spray)?);
                let rate = transport.capacity(ctx)?;
                let points = spray.points;
                Ok(Process {
                    method: None,
                    title: format!("喷涂 · {} · {points} 点", ctx.catalog.item(item)?.name),
                    machine: coater,
                    unit: "份增产剂".into(),
                    machine_seconds: count / rate,
                    work_multiplier: 1.,
                    site: None,
                    ports: vec![
                        Port::plain(item, Direction::Feed, count),
                        Port {
                            material: Material {
                                item: id,
                                points: if self_spray { points } else { 0 },
                            },
                            direction: Direction::Feed,
                            units: 1.,
                        },
                        Port {
                            material: Material { item, points },
                            direction: Direction::Product,
                            units: count,
                        },
                    ],
                    draws: Vec::new(),
                    approximation: None,
                })
            }
            Choice::Manufacture {
                recipe,
                machine,
                points,
                mode,
            } => {
                let effect = effect(points)?;
                let mut work = Manufacture.expand(ctx, &Make { recipe, machine })?;
                let spec = ctx
                    .catalog
                    .process::<Recipe>(recipe)
                    .expect("validated recipe");
                let label = match mode {
                    Mode::Speed => {
                        work.machine_seconds =
                            work.machine_seconds * 100. / f64::from(effect.speed_percent);
                        "加速"
                    }
                    Mode::Extra => {
                        if !can_gain(ctx, spec)? {
                            return Err(format!("工艺 {recipe} 或其原料不支持额外产出"));
                        }
                        "额外产出"
                    }
                };
                for port in &mut work.ports {
                    match port.direction {
                        Direction::Feed => port.material.points = points,
                        Direction::Product if mode == Mode::Extra => {
                            port.units =
                                port.units * f64::from(1000 + effect.extra_permille) / 1000.;
                        }
                        _ => {}
                    }
                }
                work.title = format!("{} · {points} 点{label}", work.title);
                work.work_multiplier = f64::from(effect.work_percent) / 100.;
                Ok(work)
            }
        }
    }
}

pub fn install(app: &mut App) {
    app.provide::<Provider>(provider(
        ID,
        "喷涂与增产",
        "独立守恒普通和带点货物，按喷涂机实际供料计算增产剂与设备负荷",
        Spray,
    ));
}
