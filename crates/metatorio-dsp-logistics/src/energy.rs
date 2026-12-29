//! An exchanger moves stored energy between a grid and carried items.
//! A project declares the *remaining* supply or load of an external grid
//! after its ordinary consumers. This is a transfer limit, separate from
//! the equipment's own rated power. No netting with local machine loads.
use ecs_app::App;
use metatorio_dsp::{
    catalog::{Exchanger, TICKS_PER_SECOND},
    mechanism::{Capacity, Context, Direction, Draw, Mechanism, Port, Process, machines, provider},
};
use metatorio_games::Provider;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Charge,
    Discharge,
}

impl Mode {
    fn key(self) -> &'static str {
        match self {
            Self::Charge => "grid.surplus",
            Self::Discharge => "grid.demand",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Charge => "外部电网可供余电",
            Self::Discharge => "外部电网可接收负荷",
        }
    }
}

#[derive(Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    pub machine: i32,
    pub mode: Mode,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Grid {
    pub mode: Mode,
    /// Unallocated power (charge) or load (discharge) available in kW.
    pub available_kw: f64,
}

pub struct Storage;
impl Mechanism for Storage {
    type Settings = Grid;
    type Choice = Exchange;
    fn configure(&self, _: Context<'_>, s: &Grid) -> Result<Vec<Capacity>, String> {
        Ok(vec![Capacity {
            key: s.mode.key().into(),
            label: s.mode.label().into(),
            unit: "kW".into(),
            maximum: s.available_kw,
        }])
    }
    fn generate(&self, ctx: Context<'_>, settings: Option<Grid>) -> Result<Vec<Exchange>, String> {
        let Some(grid) = settings else {
            return Ok(Vec::new());
        };
        Ok(machines::<Exchanger>(ctx)
            .map(|(machine, _)| Exchange {
                machine,
                mode: grid.mode,
            })
            .collect())
    }
    fn expand(&self, ctx: Context<'_>, choice: &Exchange) -> Result<Process, String> {
        let Exchange { machine, mode } = *choice;
        let e = ctx
            .catalog
            .equipment::<Exchanger>(machine)
            .ok_or_else(|| format!("{machine} 不能为物流中的蓄电器充放电"))?;
        let (title, input, output) = match mode {
            Mode::Charge => ("蓄电器充电", e.empty, e.full),
            Mode::Discharge => ("蓄电器放电", e.full, e.empty),
        };
        Ok(Process {
            title: title.into(),
            machine,
            method: None,
            site: None,
            unit: "只".into(),
            machine_seconds: e.joules as f64 / (e.joules_per_tick as f64 * TICKS_PER_SECOND),
            ports: vec![
                Port {
                    item: input,
                    direction: Direction::Feed,
                    units: 1.,
                },
                Port {
                    item: output,
                    direction: Direction::Product,
                    units: 1.,
                },
            ],
            draws: vec![Draw {
                key: mode.key().into(),
                unit: "kW".into(),
                amount: e.joules as f64 / 1000.,
            }],
            approximation: None,
        })
    }
}

pub fn install(app: &mut App) {
    app.provide::<Provider>(provider(
        "exchange",
        "能量枢纽",
        "使用外部电网的剩余供电或可接收负荷为蓄电器充放电，按未喷涂额定吞吐计算",
        Storage,
    ));
}
