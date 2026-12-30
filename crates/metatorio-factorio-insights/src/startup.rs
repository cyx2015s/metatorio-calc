//! Optional first-use analysis of a *realized* Factorio point. No recipe
//! lookups and no candidate enumeration. A transfer is an activity too.
use metatorio_core::{AIndexMap, DualVar};
use metatorio_factorio_output::{FlowChannel, Port, Settlement, SolvedActivity, flow::FlowKey};
use metatorio_games::{Capability, Empty, Operation, Provider, ReportView, Selected, Service};
use metatorio_runtime::{
    MechanicId, SolveStatus, UniverseSolveStatus,
    analysis::{AnalysisSnapshot, Resource},
    factorio::{self, Project, labels},
};
use serde::Serialize;
use std::sync::Arc;

pub struct Startup;

impl Capability for Startup {
    const GAME: &'static str = factorio::ID;
    const ID: &'static str = "startup";
    type Provider = dyn Fn(&Project) -> Result<Report, String> + Send + Sync;
}

impl Operation for Startup {
    type Document = Project;
    type Input = Empty;

    fn invoke<'a>(
        doc: &'a Project,
        selected: Selected<'a, Self>,
        _: Empty,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let report = (selected.provider)(doc)?;
        Ok(metatorio_games::present(doc.answer(report), |answer| {
            answer.result().view()
        }))
    }
}

pub fn install(app: &mut ecs_app::App) {
    app.provide::<Service>(Service::command::<Startup>(
        "检查首批进料",
        "按当前工厂实际用量和外部供给，查找空库存时等待进料的工序",
    ));
    app.provide::<Provider>(
        Provider::new::<Startup>(
            "gross",
            "按实际端口检查",
            "保留回流、品质、温区和跨地点转运",
            Arc::new(analyze),
        )
        .preferred(),
    );
}

#[derive(Serialize)]
pub struct Report {
    pub active: usize,
    pub blocked: usize,
    pub missing: Vec<Missing>,
    pub inputs: Vec<Inlet>,
}

#[derive(Serialize)]
pub struct Missing {
    pub mechanic: MechanicId,
    pub channel: FlowChannel,
    pub resource: Resource,
    /// Gross rates per second, not the size of an initial stockpile.
    pub intake: f64,
    pub returned: f64,
}

#[derive(Serialize)]
pub struct Inlet {
    pub resource: Resource,
    pub purchased: f64,
    pub open: f64,
    pub negative_order: f64,
}

impl Missing {
    fn label(&self) -> String {
        let mut name = labels::resource(&self.resource);
        match self.channel {
            FlowChannel::Shared => (),
            FlowChannel::Batch(size) => {
                let unit = if matches!(self.resource.flow, DualVar::RocketSlotCapacity) {
                    "槽"
                } else {
                    "g"
                };
                name.push_str(&format!(" · {size} {unit} 批次"));
            }
            FlowChannel::Freight(size) => name.push_str(&format!(" · 单次载重至少 {size} g")),
            FlowChannel::Fuel(group) => name.push_str(&format!(" · 燃料组 {group}")),
            FlowChannel::Outlet => unreachable!("outlets have no consumer"),
        }
        name
    }
}

impl Report {
    fn view(&self) -> ReportView {
        let mut view = ReportView::default();
        view.fact("有负荷的工序", self.active);
        view.fact("等待进料的工序", self.blocked);
        view.notes.push(
            "从空库存出发，只使用当前解的进料和转移。表内是每秒速率，无法据此推算首批库存件数。"
                .into(),
        );
        if self.blocked != 0 {
            view.notes
                .push("先检查同一工序返还的物料。上游开始后，下游等待可能一起解除。".into());
        }
        view.notes.push(
            "同组燃料可互换，火箭按本次分配的运力档位检查。未模拟整批装箱、时序、预热和设备布局。"
                .into(),
        );
        view.table(
            "等待的入口",
            ["工序", "资源", "毛输入", "本行返还", "单位"],
            &self.missing,
            |m| {
                [
                    format!("#{}", m.mechanic.0),
                    m.label(),
                    m.intake.to_string(),
                    m.returned.to_string(),
                    labels::unit(&m.resource.flow).into(),
                ]
            },
        );
        view.table(
            "实际外部来源",
            ["资源", "外购", "开放输入", "反向目标", "单位"],
            &self.inputs,
            |e| {
                [
                    labels::resource(&e.resource),
                    e.purchased.to_string(),
                    e.open.to_string(),
                    e.negative_order.to_string(),
                    labels::unit(&e.resource.flow).into(),
                ]
            },
        );
        view
    }
}

fn analyze(doc: &Project) -> Result<Report, String> {
    match doc
        .runtime()
        .analysis_snapshot(doc.id(), doc.scope())
        .map_err(|e| e.to_string())?
    {
        AnalysisSnapshot::Factory(snapshot) => {
            let result = metatorio_runtime::solve_snapshot(&snapshot).map_err(|e| e.to_string())?;
            if let SolveStatus::NotSolved { description, .. } = &result.status {
                return Err(description.clone());
            }
            let point = snapshot.delivery(&result)?;
            Ok(inspect(&point.activities, &point.settlement))
        }
        AnalysisSnapshot::Universe(snapshot) => {
            let result = snapshot.solve().map_err(|e| e.to_string())?;
            if let UniverseSolveStatus::NotSolved { description, .. } = &result.status {
                return Err(description.clone());
            }
            let point = snapshot.delivery(&result)?;
            Ok(inspect(&point.activities, &point.settlement))
        }
    }
}

fn split<'a, K: FlowKey>(
    row: Option<usize>,
    ports: impl Iterator<Item = (Port<'a, K>, f64)>,
) -> (Option<usize>, Vec<Port<'a, K>>, Vec<Port<'a, K>>) {
    let mut needs = Vec::new();
    let mut gives = Vec::new();
    for (port, rate) in ports {
        // Pollution is an indicator, not stock required by a machine.
        if matches!(port.key.flow(), DualVar::Pollution { .. }) {
            continue;
        }
        if rate < 0. {
            needs.push(port);
        } else if rate > 0. {
            gives.push(port);
        }
    }
    (row, needs, gives)
}

/// Both game scopes use their native resource keys throughout. A row's
/// owner is not necessarily the location of its first input (orbital drop).
pub fn inspect<D, K: FlowKey>(rows: &[SolvedActivity<'_, D, K>], point: &Settlement<K>) -> Report {
    let mut inputs = Vec::new();
    let mut sources = Vec::new();
    for (key, port) in point.ports() {
        let e = &port.exchange;
        let negative_order = (-port.goal.unwrap_or_default()).max(0.);
        if e.purchase > 0. || e.open_input > 0. || negative_order > 0. {
            inputs.push(Inlet {
                resource: key.resource(),
                purchased: e.purchase,
                open: e.open_input,
                negative_order,
            });
            sources.push(Port::shared(key));
        }
    }
    let mut active = 0;
    let work = rows
        .iter()
        .enumerate()
        .filter(|(_, a)| a.row.amount > 0.)
        .map(|(i, a)| {
            active += 1;
            split(Some(i), a.routed_ports())
        });
    let transfers = point
        .transfers
        .iter()
        .map(|t| split(None, t.routed_ports()));
    let waits = metatorio_reachability::blocked_inputs(work.chain(transfers), sources);
    let mut missing = Vec::new();
    let mut blocked = 0;
    for (i, keys) in waits {
        let Some(i) = i else {
            continue;
        };
        let activity = &rows[i];
        blocked += 1;
        let mut amounts: AIndexMap<_, _> = keys.into_iter().map(|key| (key, [0., 0.])).collect();
        for (port, rate) in activity.routed_ports() {
            if let Some(pair) = amounts.get_mut(&port) {
                pair[usize::from(rate > 0.)] += rate.abs();
            }
        }
        missing.extend(
            amounts
                .into_iter()
                .map(|(port, [intake, returned])| Missing {
                    mechanic: activity.row.mechanic,
                    resource: port.key.resource(),
                    channel: port.channel,
                    intake,
                    returned,
                }),
        );
    }
    Report {
        active,
        blocked,
        missing,
        inputs,
    }
}
