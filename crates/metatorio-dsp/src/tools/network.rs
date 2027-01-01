//! Group solved DSP production lines. The registered method may change the
//! grouping, never the installed lines, prices, gross ports or LP result.
//! A route is a proportional estimate between lines, not a belt layout.
use crate::{
    Document, GAME,
    mechanism::Material,
    model::{Answer, Solve},
    report::{IconKind, Images, number},
};
use ecs_app::App;
use metatorio_games::{Capability, Operation, Provider, ReportView, Selected, Service, present};
use metatorio_network::{
    Graph, NodePlacement, Role, Routing, SplitCostConfig, fafp_ns_partition, louvain_baseline,
};
use serde::Serialize;
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Endpoint {
    /// Zero-based index into this result's active lines, not a candidate ID.
    Line(usize),
    Purchase,
    Delivery,
}

pub type MaterialGraph = Graph<Endpoint, Material>;

/// A process can consume and return the same material. Route only its net
/// need **at that coating level**. The gross rates and startup warnings
/// stay available in [Answer], including when the net need is zero.
pub fn graph(plan: &Answer) -> Result<MaterialGraph, String> {
    let mut routing = Routing::default();
    for (line, running) in plan.lines.iter().enumerate() {
        routing.node(
            Endpoint::Line(line),
            Role::Activity,
            running.machines,
            running.activity_per_second,
            running.candidate.process.contributions(),
        )?;
    }
    for balance in &plan.balances {
        let key = balance.material;
        if balance.purchase > 0. {
            routing.node(
                Endpoint::Purchase,
                Role::Boundary,
                0.,
                1.,
                [(key, balance.purchase)],
            )?;
        }
        if balance.target > 0. {
            routing.node(
                Endpoint::Delivery,
                Role::Demand,
                0.,
                1.,
                [(key, -balance.target)],
            )?;
        }
        if balance.surplus > 0. {
            routing.surplus(key, balance.surplus)?;
        }
    }
    // All DSP material rates use cargo units per second. A belt type,
    // stacking or a route length cannot be inferred from the net plan.
    routing.finish(|_, rate| rate)
}

#[derive(Serialize)]
pub struct Shipment {
    pub from: Endpoint,
    pub to: Endpoint,
    pub material: Material,
    pub per_second: f64,
}

#[derive(Serialize)]
pub struct NetworkReport {
    pub plan: Answer,
    /// One entry for each plan line, in the same order. None means shared.
    pub line_zones: Vec<Option<usize>>,
    pub shipments: Vec<Shipment>,
}

/// A provider supplies one whole-line label per active line. Relabelling
/// arbitrary group IDs in first-use order keeps them local to this answer.
pub struct Network;
impl Capability for Network {
    const GAME: &'static str = GAME;
    const ID: &'static str = "network";
    type Provider =
        dyn Fn(&Answer, &MaterialGraph) -> Result<Vec<Option<usize>>, String> + Send + Sync;
}

impl Operation<Document> for Network {
    type Input = Solve;
    fn invoke<'a>(
        doc: &'a Document,
        selected: Selected<'a, Self>,
        input: Solve,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let plan = doc.evaluate(input)?;
        let graph = graph(&plan)?;
        let mut line_zones = (selected.provider)(&plan, &graph)?;
        if line_zones.len() != plan.lines.len() {
            return Err(format!(
                "分区数量与实际产线数不符，每条产线需要一项归属，共 {} 条",
                plan.lines.len()
            ));
        }
        let mut labels = HashMap::new();
        for id in line_zones.iter_mut().flatten() {
            let next = labels.len();
            *id = *labels.entry(*id).or_insert(next);
        }
        let shipments = graph
            .edges
            .into_iter()
            .map(|edge| Shipment {
                from: graph.nodes[edge.from].data,
                to: graph.nodes[edge.to].data,
                material: *edge.material,
                per_second: edge.rate,
            })
            .collect();
        Ok(present(
            NetworkReport {
                plan,
                line_zones,
                shipments,
            },
            |r| r.view(doc),
        ))
    }
}

impl NetworkReport {
    pub fn view(&self, document: &Document) -> ReportView {
        let mut view = document.view(&self.plan);
        view.notes.push("跨产线物流按同物品、同增产点的净需求比例估算。行内回流另见物料平衡，分区不改变矿区选址，也不证明传送带可布置。".into());
        let line = |i: usize| {
            let zone =
                self.line_zones[i].map_or_else(|| "公共".to_string(), |z| format!("{} 区", z + 1));
            format!(
                "{} · #{} {}",
                zone,
                i + 1,
                self.plan.lines[i].candidate.process.title
            )
        };
        let endpoint = |e| match e {
            Endpoint::Line(i) => line(i),
            Endpoint::Purchase => "外购".into(),
            Endpoint::Delivery => "交付".into(),
        };
        let images = if document.owns(&self.plan) {
            &document.images
        } else {
            &Images::None
        };
        view.table_with_icons(
            "物流估算",
            ["来源", "去向", "物品", "件/秒"],
            &self.shipments,
            |r| {
                [
                    endpoint(r.from),
                    endpoint(r.to),
                    r.material
                        .label(document.catalog())
                        .unwrap_or_else(|_| format!("{:?}", r.material)),
                    number(r.per_second),
                ]
            },
            |r| images.get(IconKind::Item, r.material.item),
        );
        view
    }
}

fn attribution(plan: &Answer, graph: &MaterialGraph) -> Result<Vec<Option<usize>>, String> {
    // Score only the observed rate between activities. There is no known
    // per-interface, belt or line duplication cost in a DSP order.
    let config = SplitCostConfig {
        inter_zone_type_cost: 0.,
        shared_impurity_penalty: 0.,
        ..Default::default()
    };
    let grouped = fafp_ns_partition(graph, &config, false)?;
    grouped
        .placements
        .into_iter()
        .take(plan.lines.len())
        .map(|p| match p {
            NodePlacement::SingleZone(z) => Ok(Some(z)),
            NodePlacement::Boundary | NodePlacement::SharedUtility => Ok(None),
            NodePlacement::SplitAcrossZones { .. } => Err("整行分区不能拆分产线".into()),
        })
        .collect()
}

pub fn service() -> Service {
    Service::command::<Document, Network>(
        "产线网络",
        "按实际生产和外购估算跨产线物流，查看分区与回流",
    )
}

pub fn install(app: &mut App) {
    app.provide::<Service>(service());
    app.provide::<Provider>(
        Provider::new::<Network>(
            "attribution",
            "按交付归区",
            "沿实际物料流向上游归因，每条产线只归入一个区域",
            Arc::new(attribution),
        )
        .preferred(),
    );
    app.provide::<Provider>(Provider::new::<Network>(
        "louvain",
        "按交换量归区",
        "按产线间物料交换量发现社区，不计外购与最终交付",
        Arc::new(|plan, graph| {
            Ok(louvain_baseline(graph, 1.)?
                .into_iter()
                .take(plan.lines.len())
                .map(Some)
                .collect())
        }),
    ));
}
