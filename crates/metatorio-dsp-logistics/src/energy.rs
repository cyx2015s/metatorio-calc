//! An exchanger moves stored energy between a grid and carried items.
//! A project declares the *remaining* supply or load of an external grid
//! after its ordinary consumers. This is a transfer limit, separate from
//! the equipment's own rated power. No netting with local machine loads.
use ecs_app::App;
use metatorio_dsp::{
    catalog::{Exchanger, TICKS_PER_SECOND},
    mechanism::{
        Capacity, Context, Direction, Material, Mechanism, Port, Process, SettingsEditor,
        SettingsRow, machines, provider,
    },
};
use metatorio_games::{
    Provider,
    worksheet::{SheetChoice, SheetField},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Charge,
    Discharge,
}

impl Mode {
    fn flow(self, e: &Exchanger) -> (&'static str, i32, i32) {
        match self {
            Self::Charge => ("蓄电器充电", e.empty, e.full),
            Self::Discharge => ("蓄电器放电", e.full, e.empty),
        }
    }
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

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Grid {
    pub mode: Mode,
    /// Unallocated power (charge) or load (discharge) available in kW.
    pub available_kw: f64,
}

const MODES: [(&str, &str, Option<Mode>); 3] = [
    ("off", "未启用", None),
    ("charge", "充电 · 空蓄电器 → 满蓄电器", Some(Mode::Charge)),
    (
        "discharge",
        "放电 · 满蓄电器 → 空蓄电器",
        Some(Mode::Discharge),
    ),
];

fn controls(ctx: Context<'_>, grid: Option<Grid>) -> Result<Option<SettingsRow>, String> {
    let available = machines::<Exchanger>(ctx).next().is_some();
    if !available && grid.is_none() {
        return Ok(None);
    }
    let current = grid.as_ref().map(|s| s.mode);
    let mode = MODES
        .iter()
        .find(|(_, _, m)| *m == current)
        .ok_or("未知充放电方式")?
        .0;
    let kw = grid.map(|s| s.available_kw.to_string()).unwrap_or_default();
    let choices = MODES
        .into_iter()
        .filter(|(_, _, m)| available || m.is_none() || *m == current)
        .map(|(value, title, _)| SheetChoice {
            value: value.into(),
            title: title.into(),
            icon: None,
        })
        .collect();
    Ok(Some(SettingsRow {
        title: "能量枢纽 · 蓄电器充放电".into(),
        description: if available {
            "充电须填外网剩余供电，放电须填外网可接收的负荷。各枢纽共用此上限，选“未启用”会清除设置。关闭或换向前请先移除原方向的枢纽产线。制造轨道采集器时只按配方用量给蓄电器充电。部署到巨行星后，采集器可用采集物自供能，这里不计其运行用电。"
        } else {
            "当前没有可用的能量枢纽。请检查科技和设备限制，或选择“未启用”清除设置。"
        }.into(),
        fields: vec![
            SheetField::choice("mode", "工作方式", "mode", mode),
            SheetField::number("available_kw", "外网可用功率", "kW", &kw, true),
        ],
        lists: [("mode".into(), choices)].into(),
    }))
}

fn change(_: Context<'_>, values: BTreeMap<String, String>) -> Result<Option<Grid>, String> {
    let selected = values.get("mode").ok_or("请选择充放电方式")?;
    let Some(mode) = MODES
        .into_iter()
        .find(|(id, _, _)| *id == selected)
        .ok_or("请选择充放电方式")?
        .2
    else {
        return Ok(None);
    };
    let available_kw = values
        .get("available_kw")
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|v| *v >= 0.)
        .ok_or("启用充放电时，请填写非负的外网可用功率（kW）")?;
    Ok(Some(Grid { mode, available_kw }))
}

pub struct Storage;
impl Mechanism for Storage {
    type Settings = Grid;
    type Choice = Exchange;
    fn settings_editor(&self) -> Option<SettingsEditor<Grid>> {
        Some(
            SettingsEditor::new(controls, change).suggest_source(|ctx, grid, wanted| {
                for (_, exchanger) in machines::<Exchanger>(ctx) {
                    for mode in [Mode::Charge, Mode::Discharge] {
                        if grid.as_ref().is_some_and(|g| g.mode == mode) {
                            continue;
                        }
                        let (title, _, product) = mode.flow(exchanger);
                        if wanted == Material::raw(product) {
                            return Some(format!("查看能量枢纽的{title}设置"));
                        }
                    }
                }
                None
            }),
        )
    }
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
            .item_component::<Exchanger>(machine)
            .ok_or_else(|| format!("{machine} 不能为物流中的蓄电器充放电"))?;
        let (title, input, output) = mode.flow(e);
        Ok(Process {
            work_multiplier: 1.,
            title: title.into(),
            machine,
            method: None,
            site: None,
            unit: "只".into(),
            machine_seconds: e.joules as f64 / (e.joules_per_tick as f64 * TICKS_PER_SECOND),
            ports: vec![
                Port::plain(input, Direction::Feed, 1.),
                Port::plain(output, Direction::Product, 1.),
            ],
            draws: vec![ctx.draw(mode.key(), "kW", e.joules as f64 / 1000.)?],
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
