//! A separate author's extension. This module only uses the public game SDK.
//! It adds a service contract, two recommenders and alternative implementations
//! of existing game services. Neither the game nor another plugin depends on it.

use ecs_app::App;
use metatorio_activity_io::NativeExport;
use metatorio_foundry::{
    LOADER_ID, Machine, Mixer, Project, Resource,
    game::{
        Document, Export,
        candidates::{Candidates, Selection},
    },
};
use metatorio_games::{Capability, Provider, Selected, Service};
use serde::Serialize;
use std::sync::Arc;

pub struct Recommend;
impl Capability for Recommend {
    const GAME: &'static str = LOADER_ID;
    const ID: &'static str = "recommend";
    type Provider = dyn for<'a> Fn(&'a Project) -> Option<&'a Machine> + Send + Sync;
}

impl metatorio_games::Operation for Recommend {
    type Document = Document;
    type Input = metatorio_games::Empty;

    fn invoke<'a>(
        document: &'a Document,
        selected: Selected<'a, Self>,
        _: Self::Input,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        (selected.provider)(document.project()).ok_or_else(|| "no compatible mixer".to_string())
    }
}

fn eligible(project: &Project) -> impl Iterator<Item = &Machine> {
    project
        .machines
        .iter()
        .filter(|m| m.exclusion(&project.recipe).is_none())
}

// Visit each network and speed class in increasing unit cost. The retained
// mixer with lowest stress so far is the only witness we need to check.
// Keep ties stable by the original declaration order.
fn frontier(mixers: &[Mixer<'_>]) -> Result<Selection, String> {
    let mut order: Vec<_> = (0..mixers.len()).collect();
    order.sort_unstable_by(|&i, &j| {
        let a = mixers[i].machine();
        let b = mixers[j].machine();
        a.network
            .cmp(&b.network)
            .then_with(|| a.speed.total_cmp(&b.speed))
            .then_with(|| a.cost.partial_cmp(&b.cost).expect("validated cost"))
            .then_with(|| a.stress.partial_cmp(&b.stress).expect("validated stress"))
            .then(i.cmp(&j))
    });
    let mut map = vec![0; order.len()];
    let mut best: Option<usize> = None;
    for i in order {
        metatorio_tasks::check_cancelled()?;
        let j = best
            .filter(|&j| mixers[j].can_replace(&mixers[i]))
            .unwrap_or(i);
        map[i] = j;
        best = Some(j);
    }
    Ok(Selection::Representatives(map))
}

pub fn install(app: &mut App) {
    app.provide::<Provider>(Provider::new::<Candidates>(
        "frontier",
        "同网同速筛选",
        "保留成本与应力的权衡，给出每台被替代设备的保留项",
        Arc::new(frontier),
    ));
    app.provide::<Service>(Service::command::<Recommend>(
        "设备推荐",
        "只比较热模式和端口兼容的设备，不保证应力和原料充足",
    ));
    app.provide::<Provider>(Provider::new::<Recommend>(
        "compact",
        "占地最少",
        "比较单台设备的占地格数",
        Arc::new(|p| {
            eligible(p).min_by_key(|m| {
                u32::from(m.footprint.width.get()) * u32::from(m.footprint.height.get())
            })
        }),
    ));
    app.provide::<Provider>(Provider::new::<Recommend>(
        "fast",
        "单台最快",
        "优先选择单台速度高的设备",
        Arc::new(|p| eligible(p).max_by(|a, b| a.speed.total_cmp(&b.speed))),
    ));
    app.provide::<Provider>(Provider::new::<Export>(
        "reserve",
        "网络余量",
        "导出各网络在本方案下剩余的应力容量",
        Arc::new(|solution| {
            #[derive(Serialize)]
            struct Reserve<'a> {
                network: &'a str,
                free_su: f64,
            }
            let records: Vec<_> = solution
                .project()
                .networks
                .iter()
                .map(|network| {
                    let load = solution.plan().totals[&Resource::Stress(network.id.clone())];
                    Reserve {
                        network: &network.id,
                        free_su: network.capacity - load,
                    }
                })
                .collect();
            NativeExport::json("应力网络余量", Vec::new(), &records)
        }),
    ));

    // A single best bid per pass. Even on an enormous price tie it holds
    // only one key. The game rechecks the bid and the final stopping claim.
    #[cfg(feature = "highs")]
    app.provide::<Provider>(Provider::new::<metatorio_foundry::game::pricing::Pricer>(
        "best",
        "最低约化成本",
        "每轮提交一项改进最大的设备",
        Arc::new(|round| {
            let mut best = None;
            let mut threshold = 0.;
            for (key, _) in round.omitted() {
                let rc = round.reduced_cost(key)?;
                if rc < threshold {
                    threshold = rc;
                    best = Some(key);
                }
            }
            Ok(best.into_iter().collect())
        }),
    ));
}
