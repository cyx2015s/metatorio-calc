//! Lower bounds before physical routing. The service computes demand once.
//! Algorithms can share a trunk between compatible ports, but cannot submit
//! their own solve, alter the rates, change capacity or omit any port.
use crate::Transport;
mod outlets;
use ecs_app::App;
use metatorio_dsp::{
    Document, GAME,
    mechanism::{Context, Direction, Material},
    model::{Answer, Solve},
};
use metatorio_games::{Capability, Operation, Provider, Selected, Service};
pub use outlets::{DirectOutlet, FirstSpan, Outlet, OutletBound, SiteBound};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    #[serde(default)]
    pub solve: Solve,
    /// Reference trunk, independent of the devices' internal belt settings.
    pub transport: Transport,
    /// Reject if this plan lacks positions even with perfect stacking on
    /// the fastest unlocked outlet belts. No particular first span, trunk
    /// or global infeasibility is inferred.
    #[serde(default)]
    pub require_site_capacity: bool,
}

#[derive(Serialize, Debug)]
pub struct Cut {
    pub line: usize,
    pub port: usize,
    #[serde(flatten)]
    pub material: Material,
    pub direction: Direction,
    pub per_second: f64,
    pub minimum_lanes: u64,
    pub independent: bool,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Exchange {
    Purchase,
    Target,
    Surplus,
}

#[derive(Serialize, Debug)]
pub struct Boundary {
    pub exchange: Exchange,
    pub item: i32,
    pub per_second: f64,
    pub minimum_lanes: u64,
}

#[derive(Serialize, Debug)]
pub struct Trunk {
    pub cuts: Vec<usize>,
    pub per_second: f64,
    pub minimum_lanes: u64,
}

#[derive(Serialize, Debug)]
pub struct Delivery {
    pub plan: Answer,
    pub reference: Transport,
    pub capacity: f64,
    pub cuts: Vec<Cut>,
    pub boundary: Vec<Boundary>,
    pub trunks: Vec<Trunk>,
    pub sites: Vec<SiteBound>,
    pub scope: String,
}

/// Immutable inputs for one routing choice. Equal items/s can describe
/// different cargo sizes and belts. Construction grants belong to this
/// same project, including when no catalog browser or editor is installed.
pub struct Routing<'a> {
    pub context: Context<'a>,
    pub plan: &'a Answer,
    pub cuts: &'a [Cut],
    pub reference: Transport,
    pub capacity: f64,
}

/// A strategy partitions the ordered physical cuts. Cut::line points
/// into this exact read-only answer, including site, machine and material
/// evidence. The reference belt is already validated. The host checks
/// the partition before publishing it or proposing any edits.
pub struct DeliveryAnalysis;
impl Capability for DeliveryAnalysis {
    const GAME: &'static str = GAME;
    const ID: &'static str = "transport";
    type Provider = dyn Fn(Routing<'_>) -> Result<Vec<Vec<usize>>, String> + Send + Sync;
}

impl Operation for DeliveryAnalysis {
    type Document = Document;
    type Input = Request;
    fn invoke<'a>(
        doc: &'a Document,
        provider: Selected<'a, Self>,
        input: Request,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let delivery = requirements(doc, input, provider.provider)?;
        Ok(metatorio_games::present(delivery, move |d| {
            use metatorio_dsp::report::number;
            let mut view = doc.view(&d.plan);
            view.notes.push(d.scope.clone());
            view.fact("单带运力", format!("{} /s", number(d.capacity)));
            view.table(
                "矿区交付下界",
                ["地点", "按负荷安装", "含直连口", "可用位置", "缺口"],
                &d.sites,
                |s| {
                    [
                        s.site.clone(),
                        s.by_work.to_string(),
                        s.minimum.to_string(),
                        s.available.to_string(),
                        s.shortfall.to_string(),
                    ]
                },
            );
            view.notes
                .extend(d.sites.iter().flat_map(|s| s.notes.iter().cloned()));
            view.table(
                "设备输送截面",
                ["物品", "方向", "件/秒", "最少带数"],
                &d.cuts,
                |c| {
                    let label = c.material.label(doc.catalog()).expect("validated port");
                    [
                        label,
                        match c.direction {
                            Direction::Feed => "进料",
                            Direction::Return => "回流",
                            Direction::Product => "产出",
                        }
                        .into(),
                        number(c.per_second),
                        c.minimum_lanes.to_string(),
                    ]
                },
            );
            view.table(
                "参考干线",
                [
                    "物品",
                    "方向",
                    "设备端口（线号.端口号）",
                    "件/秒",
                    "最少带数",
                ],
                &d.trunks,
                |t| {
                    let first = &d.cuts[t.cuts[0]];
                    let label = first.material.label(doc.catalog()).expect("validated port");
                    let members = t
                        .cuts
                        .iter()
                        .map(|&i| format!("{}.{}", d.cuts[i].line + 1, d.cuts[i].port + 1))
                        .collect::<Vec<_>>()
                        .join("、");
                    [
                        label,
                        match first.direction {
                            Direction::Feed => "进料",
                            Direction::Return => "回流",
                            Direction::Product => "产出",
                        }
                        .into(),
                        members,
                        number(t.per_second),
                        t.minimum_lanes.to_string(),
                    ]
                },
            );
            view.table(
                "厂界输送截面",
                ["物品", "用途", "件/秒", "最少带数"],
                &d.boundary,
                |c| {
                    let item = doc.catalog().item(c.item).expect("validated balance");
                    [
                        item.name.clone(),
                        match c.exchange {
                            Exchange::Purchase => "外购",
                            Exchange::Target => "交付",
                            Exchange::Surplus => "余量",
                        }
                        .into(),
                        number(c.per_second),
                        c.minimum_lanes.to_string(),
                    ]
                },
            );
            view
        }))
    }
}

fn lanes(flow: f64, capacity: f64) -> Result<u64, String> {
    let whole = (flow / capacity).floor();
    if !(0.0..9_007_199_254_740_992.).contains(&whole) || flow <= 0. {
        return Err("无法可靠表示带数".into());
    }
    // A quotient rounded onto an integer can still require another lane.
    // FMA compares the product with the actual demand with one rounding.
    Ok(whole as u64 + u64::from(whole.mul_add(capacity, -flow) < 0.))
}

fn verify(cuts: &[Cut], capacity: f64, groups: Vec<Vec<usize>>) -> Result<Vec<Trunk>, String> {
    let mut seen = vec![false; cuts.len()];
    let mut trunks = Vec::new();
    for indices in groups {
        let Some(first) = indices.first().and_then(|&i| cuts.get(i)) else {
            return Err("干线为空或端口索引无效".into());
        };
        let mut total = metatorio_solver::CompensatedSum::default();
        for &i in &indices {
            let cut = cuts.get(i).ok_or("干线端口索引无效")?;
            if std::mem::replace(&mut seen[i], true) {
                return Err("重复分配端口".into());
            }
            if cut.direction != first.direction
                || cut.material != first.material
                || (cut.independent && indices.len() != 1)
            {
                return Err("不能合并不同物品、相反方向或独立回路的端口".into());
            }
            total.add(cut.per_second);
        }
        let per_second = total.value();
        trunks.push(Trunk {
            cuts: indices,
            per_second,
            minimum_lanes: lanes(per_second, capacity)?,
        });
    }
    if !seen.into_iter().all(|s| s) {
        return Err("输送方案缺少设备端口".into());
    }
    Ok(trunks)
}

pub fn requirements(
    doc: &Document,
    input: Request,
    route: &<DeliveryAnalysis as Capability>::Provider,
) -> Result<Delivery, String> {
    let capacity = input.transport.capacity(doc.context())?;
    let plan = doc.evaluate(input.solve)?;
    let sites = outlets::check(doc, &plan, input.require_site_capacity)?;
    if input.require_site_capacity && sites.iter().any(|s| s.shortfall > 0) {
        return Err(
            "当前连续方案按机型取整并检查直连口后采集位置不足，请调整设备或约束。未搜索其他整数方案。".into(),
        );
    }
    let mut cuts = Vec::new();
    for (line, running) in plan.lines.iter().enumerate() {
        let process = &running.candidate.process;
        for (port, (p, per_second)) in running.port_rates().enumerate() {
            let independent = process
                .ports
                .iter()
                .any(|q| q.material == p.material && q.direction == Direction::Return);
            cuts.push(Cut {
                line,
                port,
                material: p.material,
                direction: p.direction,
                per_second,
                minimum_lanes: lanes(per_second, capacity)?,
                independent,
            });
        }
    }
    let mut boundary = Vec::new();
    for b in &plan.balances {
        for (exchange, per_second) in [
            (Exchange::Purchase, b.purchase),
            (Exchange::Target, b.target),
            (Exchange::Surplus, b.surplus),
        ] {
            if per_second > 0. {
                boundary.push(Boundary {
                    exchange,
                    item: b.material.item,
                    per_second,
                    minimum_lanes: lanes(per_second, capacity)?,
                });
            }
        }
    }
    let groups = route(Routing {
        context: doc.context(),
        plan: &plan,
        cuts: &cuts,
        reference: input.transport,
        capacity,
    })?;
    let trunks = verify(&cuts, capacity, groups)?;
    Ok(Delivery {
        plan,
        reference: input.transport,
        capacity,
        cuts,
        boundary,
        trunks,
        sites,
        scope: concat!(
            "设备端口、参考干线和厂界为不同截面的满带下界，不能相加。",
            "直连采集设备按最快已解锁带四叠核对位置，未验集装能力。",
            "若设备直出堆数会提高首段带所需的设备数，另列条件和下界。",
            "回路需单独接回和补料，未排布分拣器、合流和空间位置。"
        )
        .into(),
    })
}

fn shared(cuts: &[Cut]) -> Vec<Vec<usize>> {
    let mut groups = BTreeMap::<_, Vec<usize>>::new();
    for (i, c) in cuts.iter().enumerate() {
        groups
            .entry((c.material, c.direction, c.independent.then_some(i)))
            .or_default()
            .push(i);
    }
    groups.into_values().collect()
}

pub fn contract(app: &mut App) {
    app.provide::<Service>(Service::command::<DeliveryAnalysis>(
        "输送需求",
        "按物理端口检查输入、产出与回流通量",
    ));
}
pub fn install(app: &mut App) {
    contract(app);
    app.provide::<Provider>(
        Provider::new::<DeliveryAnalysis>(
            "belts",
            "独立传送带",
            "每个端口单独折算最低带数",
            Arc::new(|input| Ok((0..input.cuts.len()).map(|i| vec![i]).collect())),
        )
        .preferred(),
    );
    app.provide::<Provider>(Provider::new::<DeliveryAnalysis>(
        "trunks",
        "共享干线",
        "按物品和方向合并独立回路以外的端口",
        Arc::new(|input| Ok(shared(input.cuts))),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_real_one_ulp_overload_is_not_epsilon_clipped() {
        assert_eq!(lanes(360., 30.).unwrap(), 12);
        assert_eq!(lanes(360_f64.next_up(), 30.).unwrap(), 13);
        assert_eq!(lanes(360_f64.next_down(), 30.).unwrap(), 12);
    }
    #[test]
    fn strategies_cannot_erase_duplicate_or_net_return_ports() {
        let cut = |direction, independent| Cut {
            line: 0,
            port: 0,
            material: Material::raw(1),
            direction,
            per_second: 6.,
            minimum_lanes: 1,
            independent,
        };
        let cuts = [
            cut(Direction::Feed, true),
            cut(Direction::Return, true),
            cut(Direction::Feed, false),
        ];
        for proposal in [
            vec![],
            vec![vec![0], vec![1]],
            vec![vec![0, 1], vec![2]],
            vec![vec![0, 2], vec![1]],
            vec![vec![]],
            vec![vec![1, 1], vec![2], vec![0]],
            vec![vec![7]],
        ] {
            assert!(verify(&cuts, 10., proposal).is_err());
        }
        let normal = [cut(Direction::Feed, false), cut(Direction::Feed, false)];
        let plan = verify(&normal, 10., shared(&normal)).unwrap();
        assert_eq!(plan[0].minimum_lanes, 2);

        let mut distinct = normal;
        distinct[1].material.points = 4;
        assert_eq!(shared(&distinct).len(), 2);
        assert!(verify(&distinct, 10., vec![vec![0, 1]]).is_err());
    }
}
