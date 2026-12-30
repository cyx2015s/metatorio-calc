//! Time-based production and extraction are independent native families.
use crate::{
    catalog::{
        Assembler, Connections, Extraction as Source, MAX_CARGO_STACK, Miner, Recipe, Stack,
        Station, TICKS_PER_SECOND,
    },
    mechanism::{Context, Direction, Mechanism, Port, Process, machines, provider},
    order::Site,
};
use ecs_app::App;
use metatorio_games::{Empty, Provider};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub fn install(app: &mut App) {
    app.provide::<Provider>(
        provider(
            Make::KIND,
            "制造与矩阵生产",
            "按工艺类别、设备倍率和制造周期展开",
            Manufacture,
        )
        .offers_example(),
    );
    app.provide::<Provider>(provider(
        EXTRACT,
        "采集",
        "按矿机覆盖、海洋或油井产量展开",
        Extraction,
    ));
}

const EXTRACT: &str = "extract";

/// A linked SDK can include tools that the host has not installed. Use a
/// planning order only when the session has a default interactive editor.
/// Bare installations still open directly on a solvable, bounded factory.
pub(crate) fn starter(games: &metatorio_games::Games) -> Result<&'static str, String> {
    let active = games.contributors::<crate::mechanism::Mechanisms>()?;
    for kind in [Make::KIND, EXTRACT] {
        if !active.iter().any(|family| family.id() == kind) {
            return Err(format!("原版起始订单需要启用 {kind} 机制"));
        }
    }
    #[cfg(feature = "editors")]
    if games
        .preferred::<crate::tools::worksheet::Planning>()?
        .is_some()
    {
        return Ok(include_str!("../examples/plan.json"));
    }
    Ok(include_str!("../examples/iron.json"))
}

pub struct Manufacture;

/// Contract for a raw timed batch. A compatible producer may change its
/// eligibility, duration, power, site and additional capacity requirements.
#[derive(Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Make {
    pub recipe: i32,
    pub machine: i32,
}

fn batch_ports(recipe: &Recipe) -> impl Iterator<Item = Port> {
    let ports = |s: &Stack, d| Port::plain(s.item, d, f64::from(s.units));
    recipe
        .inputs
        .iter()
        .map(move |s| ports(s, Direction::Feed))
        .chain(
            recipe
                .outputs
                .iter()
                .map(move |s| ports(s, Direction::Product)),
        )
}

impl Make {
    pub const KIND: &str = "make";

    /// Never apply a recipe's spray rules to unrecognized extra ports or a
    /// different unit of work, even if the provider accepts the same choice.
    pub fn batch<'a>(&self, ctx: Context<'a>, process: &Process) -> Result<&'a Recipe, String> {
        let recipe = ctx
            .catalog
            .process::<Recipe>(self.recipe)
            .ok_or_else(|| format!("{} 不是定时制造工艺", self.recipe))?;
        if self.machine != process.machine
            || process.method != Some(self.recipe)
            || batch_ports(recipe).ne(process.ports.iter().cloned())
        {
            return Err(format!(
                "工艺 {} 的设备或端口不符合原始批次，不能直接派生",
                self.recipe
            ));
        }
        Ok(recipe)
    }
}

impl Mechanism for Manufacture {
    type Choice = Make;
    type Settings = Empty;
    fn generate(&self, ctx: Context<'_>, _: Option<Empty>) -> Result<Vec<Make>, String> {
        let mut choices = Vec::new();
        for (_, recipe) in ctx.catalog.world().iter::<Recipe>() {
            if !ctx.permits_process(recipe.id) {
                continue;
            }
            for (machine, a) in machines::<Assembler>(ctx) {
                if a.department == recipe.department {
                    choices.push(Make {
                        recipe: recipe.id,
                        machine,
                    });
                }
            }
        }
        Ok(choices)
    }
    fn expand(&self, ctx: Context<'_>, choice: &Make) -> Result<Process, String> {
        let Make { machine, recipe } = *choice;
        let r = ctx
            .catalog
            .process::<Recipe>(recipe)
            .ok_or_else(|| format!("{recipe} 不是定时制造工艺"))?;
        let a = ctx
            .catalog
            .item_component::<Assembler>(machine)
            .ok_or_else(|| format!("{machine} 不是生产设备"))?;
        if a.department != r.department {
            return Err(format!("设备 {machine} 不允许执行工艺 {recipe}"));
        }
        Ok(Process {
            work_multiplier: 1.,
            method: Some(recipe),
            title: r.name.clone(),
            machine,
            unit: "批次".into(),
            machine_seconds: f64::from(r.ticks) / (TICKS_PER_SECOND * a.speed),
            site: None,
            ports: batch_ports(r).collect(),
            draws: Vec::new(),
            approximation: None,
        })
    }
}

pub struct Extraction;

#[derive(Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Extract {
    pub site: String,
    pub machine: i32,
}

/// A miner offers one new cargo at a time, possibly with fewer items
/// if its buffer isn't full. The dispatch threshold uses *rated* items
/// per minute, not the LP's utilization or a downstream belt's stack.
/// Mining speed and the current oil yield enter the game as floats.
fn direct_stack(miner: &Miner, speed: f64, units: f64) -> Option<u8> {
    let units = match miner.source {
        Source::Oil => f64::from(units as f32),
        _ => units,
    };
    let per_minute =
        (60. * TICKS_PER_SECOND / f64::from(miner.period_ticks)) * f64::from(speed as f32) * units;
    if !(per_minute > 0. && per_minute <= f64::from(i32::MAX)) {
        return None;
    }
    // Native dispatch keeps a small margin above 30, 60 and 90 items/s.
    let extra = (per_minute - f64::from(0.01_f32)) as i32 / 1800;
    Some((extra + 1).min(i32::from(MAX_CARGO_STACK)) as u8)
}

impl Mechanism for Extraction {
    type Choice = Extract;
    type Settings = Empty;
    fn generate(&self, ctx: Context<'_>, _: Option<Empty>) -> Result<Vec<Extract>, String> {
        let mut choices = Vec::new();
        for (_, site) in ctx.project.world().iter::<Site>() {
            for (machine, m) in machines::<Miner>(ctx) {
                if m.source == site.deposit.source() && site.deposit.accepts(machine) {
                    choices.push(Extract {
                        site: site.id.clone(),
                        machine,
                    });
                }
            }
        }
        Ok(choices)
    }
    fn expand(&self, ctx: Context<'_>, choice: &Extract) -> Result<Process, String> {
        let machine = choice.machine;
        let site = ctx.project.site(&choice.site)?;
        let m = ctx
            .catalog
            .item_component::<Miner>(machine)
            .ok_or_else(|| format!("{machine} 不是采集设备"))?;
        if m.source != site.deposit.source() {
            return Err(format!("设备 {machine} 与采集地点 {} 不匹配", site.id));
        }
        let (item, units) = site.deposit.yield_at_one_second(ctx.catalog, machine)?;
        // Use one second of running the machine as the activity. The native
        // output rate then goes directly into its product port, without
        // rounding a reciprocal before testing integer site occupancy.
        let speed = ctx.project.rules().mining_speed;
        let per_second = TICKS_PER_SECOND * units * speed / f64::from(m.period_ticks);
        let mut output = Port::plain(item, Direction::Product, per_second);
        if let Some(c) = ctx.catalog.item_component::<Connections>(machine)
            && c.direct > 0
            && ctx.catalog.item_component::<Station>(machine).is_none()
            && c.inserters == 0
        {
            output.direct_stack_limit = direct_stack(m, speed, units);
        }
        Ok(Process {
            work_multiplier: 1.,
            method: None,
            title: format!("{} · {}", site.id, ctx.catalog.item(item)?.name),
            machine,
            unit: "设备秒".into(),
            machine_seconds: 1.,
            site: Some(site.id.clone()),
            draws: Vec::new(),
            approximation: None,
            ports: vec![output],
        })
    }
}
