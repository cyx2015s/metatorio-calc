//! A shared throughput allowance for physical feeds of one item, across
//! machines and mechanisms. The user chooses an aggregate cut through input
//! ports. Recirculated material crosses it on every pass. This is a necessary
//! flow budget, not a certificate of routability or of an integer layout.
use crate::Transport;
use ecs_app::App;
use metatorio_dsp::{
    constraint::{Quota, provider},
    mechanism::{Context, Direction},
};
use metatorio_games::Provider;
use metatorio_solver::CompensatedSum;
use serde::{Deserialize, Serialize};

pub const PROVIDER: &str = "feed";
pub const VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Feed {
    pub item: i32,
    /// Reference belts are unstacked, regardless of the loop configuration.
    pub belt: i32,
    pub lanes: u32,
    /// Granted rate after any reservation. Never infer it from net flow.
    pub maximum_per_second: f64,
}

impl Feed {
    pub fn quota(self, ctx: Context<'_>) -> Result<Quota, String> {
        let item = self.item;
        let name = &ctx.catalog.item(item)?.name;
        let rated = Transport {
            belt: self.belt,
            stack: 1,
        }
        .capacity(ctx)?
            * f64::from(self.lanes);
        let maximum = self.maximum_per_second;
        if self.lanes == 0
            || !rated.is_finite()
            || !maximum.is_finite()
            || maximum < 0.
            || maximum > rated
        {
            return Err(format!(
                "进料额度 {maximum} 超出 {} 条未堆叠传送带可用范围 0..{rated} 件/s",
                self.lanes
            ));
        }
        Ok(Quota {
            label: format!("{name} 总进料（含回流）"),
            unit: "件/s".into(),
            maximum,
            measure: Box::new(move |process| {
                let mut amount = CompensatedSum::default();
                for port in &process.ports {
                    if port.material.item == item && port.direction == Direction::Feed {
                        amount.add(port.units);
                    }
                }
                Ok(amount.value())
            }),
        })
    }
}

pub fn install(app: &mut App) {
    app.provide::<Provider>(provider(
        PROVIDER,
        "共享进料额度",
        "同种物品跨设备的每秒总进料，回流逐次计入。限定合计负载，不验证布线。",
        VERSION,
        |ctx, feed: Feed| feed.quota(ctx),
    ));
}
