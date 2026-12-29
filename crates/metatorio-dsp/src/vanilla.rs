//! Time-based production and extraction are independent native families.
use crate::{
    catalog::{Assembler, Miner, Recipe, Stack, TICKS_PER_SECOND},
    mechanism::{Context, Direction, Mechanism, Port, Process, machines, provider},
    order::Site,
};
use ecs_app::App;
use metatorio_games::{Empty, Provider};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub fn install(app: &mut App) {
    app.provide::<Provider>(provider(
        "make",
        "制造与矩阵生产",
        "按工艺类别、设备倍率和制造周期展开",
        Manufacture,
    ));
    app.provide::<Provider>(provider(
        "extract",
        "采集",
        "按矿机覆盖、海洋或油井产量展开",
        Extraction,
    ));
}

pub struct Manufacture;

#[derive(Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Make {
    pub recipe: i32,
    pub machine: i32,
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
        let mut ports = Vec::new();
        let mut append = |stacks: &[Stack], direction| {
            ports.extend(
                stacks
                    .iter()
                    .map(|s| Port::plain(s.item, direction, f64::from(s.units))),
            );
        };
        append(&r.inputs, Direction::Feed);
        append(&r.outputs, Direction::Product);
        Ok(Process {
            work_multiplier: 1.,
            method: Some(recipe),
            title: r.name.clone(),
            machine,
            unit: "批次".into(),
            machine_seconds: f64::from(r.ticks) / (TICKS_PER_SECOND * a.speed),
            site: None,
            ports,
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
        let machine_seconds = f64::from(m.period_ticks)
            / (TICKS_PER_SECOND * units * ctx.project.rules().mining_speed);
        Ok(Process {
            work_multiplier: 1.,
            method: None,
            title: format!("{} · {}", site.id, ctx.catalog.item(item)?.name),
            machine,
            unit: "件".into(),
            machine_seconds,
            site: Some(site.id.clone()),
            draws: Vec::new(),
            approximation: None,
            ports: vec![Port::plain(item, Direction::Product, 1.)],
        })
    }
}
