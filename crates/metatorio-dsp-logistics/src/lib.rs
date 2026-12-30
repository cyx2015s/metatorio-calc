//! An independently linked contributor to the DSP game. No registration in
//! the solver, the host, or the DSP crate is needed.
use ecs_app::App;
use metatorio_dsp::{
    catalog::{Belt, Fractionation, Fractionator, MAX_CARGO_STACK},
    mechanism::{Capacity, Context, Direction, Mechanism, Port, Process, machines, provider},
};
use metatorio_games::Provider;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod delivery;
pub mod energy;
pub mod policy;
pub mod spray;

fn single() -> u8 {
    1
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Transport {
    /// 从原型查询中选取传送带的物品编号。
    #[schemars(title = "传送带编号")]
    pub belt: i32,
    /// 原版每格可堆叠 1 到 4 件，留空按 1 件计算。
    #[schemars(title = "堆叠层数")]
    #[serde(default = "single")]
    pub stack: u8,
}

impl Transport {
    pub fn capacity(&self, ctx: Context<'_>) -> Result<f64, String> {
        if !(1..=MAX_CARGO_STACK).contains(&self.stack) {
            return Err("原版货物堆叠层数应为 1 到 4".into());
        }
        let belt = ctx
            .catalog
            .item_component::<Belt>(self.belt)
            .ok_or_else(|| format!("{} 不是传送带", self.belt))?;
        if !ctx.equipment_unlocked(self.belt) {
            return Err(format!("传送带 {} 未解锁", self.belt));
        }
        let flow = belt.cargo_per_second * f64::from(self.stack);
        if !flow.is_finite() || flow <= 0. {
            return Err("传送带运力无效".into());
        }
        Ok(flow)
    }
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Loop {
    pub method: i32,
    pub machine: i32,
    pub belt: i32,
    #[serde(default = "single")]
    pub stack: u8,
}

pub struct ReturnLoop;

impl Mechanism for ReturnLoop {
    type Settings = Transport;
    type Choice = Loop;

    fn configure(&self, ctx: Context<'_>, s: &Transport) -> Result<Vec<Capacity>, String> {
        s.capacity(ctx)?;
        Ok(vec![])
    }
    /// A belt choice is a real physical assumption. With no configuration
    /// there are no automatic tower choices. Manual loops remain available.
    fn generate(&self, ctx: Context<'_>, settings: Option<Transport>) -> Result<Vec<Loop>, String> {
        let Some(transport) = settings else {
            return Ok(vec![]);
        };
        transport.capacity(ctx)?;
        let mut loops = Vec::new();
        for (_, method) in ctx.catalog.world().iter::<Fractionation>() {
            if !ctx.permits_process(method.id) {
                continue;
            }
            for (machine, _) in machines::<Fractionator>(ctx) {
                loops.push(Loop {
                    method: method.id,
                    machine,
                    belt: transport.belt,
                    stack: transport.stack,
                });
            }
        }
        Ok(loops)
    }

    fn expand(&self, ctx: Context<'_>, choice: &Loop) -> Result<Process, String> {
        let Loop {
            method,
            machine,
            belt,
            stack,
        } = *choice;
        if ctx
            .catalog
            .item_component::<Fractionator>(machine)
            .is_none()
        {
            return Err(format!("设备 {machine} 不允许执行分馏 {method}"));
        }
        let f = ctx
            .catalog
            .process::<Fractionation>(method)
            .ok_or_else(|| format!("工艺 {method} 不是分馏"))?;
        let flow = Transport { belt, stack }.capacity(ctx)?;
        let message = if stack > 1 {
            "分馏按独立满带回路、无喷涂和长期期望计算。需要预充、外部满叠补氢和回流重整，未验集装科技与堵塞。实际耗电和瞬时产量会波动"
        } else {
            "分馏按独立满带回路、无喷涂和长期期望计算，需要预充和回流优先，瞬时产量及实际耗电会波动"
        };
        Ok(Process {
            work_multiplier: 1.,
            method: Some(method),
            title: format!("{} · {} × {stack}", f.name, ctx.catalog.item(belt)?.name),
            machine,
            unit: format!("组（每组 {} 次通过）", f.trials),
            machine_seconds: f64::from(f.trials) / flow,
            site: None,
            ports: vec![
                Port::plain(f.feed, Direction::Feed, f64::from(f.trials)),
                Port::plain(f.feed, Direction::Return, f64::from(f.trials - f.successes)),
                Port::plain(f.product, Direction::Product, f64::from(f.successes)),
            ],
            draws: Vec::new(),
            approximation: Some(message.into()),
        })
    }
}

pub fn install_loops(app: &mut App) {
    app.provide::<Provider>(provider(
        "fractionate",
        "分馏回路",
        "由传送带通量和转化概率生成回流与补料端口",
        ReturnLoop,
    ));
}
pub fn install(app: &mut App) {
    install_loops(app);
    energy::install(app);
    spray::install(app);
    spray::controls::install(app);
    policy::install(app);
    delivery::install(app);
}
