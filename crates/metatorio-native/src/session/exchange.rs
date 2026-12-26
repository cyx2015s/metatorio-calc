//! Explicit, read-only connection between the active factory and a model.
//! Closing this panel drops its worker and its receiver. Late results cannot
//! re-enter a different editor, even if the previous contents are restored.
use super::{EditGuard, NativeHost, Scope, View};
use crate::{
    process::{ExchangeSource, ProcessPanel},
    solution::label,
};
use egui::{Button, Context, Ui};
use metatorio_runtime::{
    FactoryId,
    analysis::{
        AnalysisScope,
        exchange::{Direction, Port},
    },
};
use metatorio_shell::app::exchange::{self, Input, Output};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
};
use tokio::{runtime::Handle, task::JoinHandle};

#[derive(PartialEq, Eq)]
struct Selection {
    factory: FactoryId,
    guard: EditGuard,
    version: u64,
    approved: bool,
}

enum Done {
    Ports(Vec<Port>),
    Report(Box<Output>),
}

struct Task {
    handle: JoinHandle<()>,
    result: mpsc::Receiver<Result<Done, String>>,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Default)]
pub(super) struct Panel {
    pub open: bool,
    selection: Option<Selection>,
    ports: Vec<Port>,
    result: Option<Box<Output>>,
    task: Option<Task>,
    error: Option<String>,
    serial: u64,
}

impl Panel {
    pub fn close(&mut self) {
        self.open = false;
        self.select(None);
    }

    fn select(&mut self, next: Option<Selection>) {
        if self.selection != next {
            self.selection = next;
            self.task = None;
            self.result = None;
            self.ports.clear();
            self.error = None;
        }
    }

    fn launch(
        &mut self,
        workers: &Handle,
        ctx: &Context,
        run: impl Future<Output = Result<Done, String>> + Send + 'static,
    ) {
        self.error = None;
        self.result = None;
        let (tx, result) = mpsc::channel();
        let ctx = ctx.clone();
        let handle = workers.spawn(async move {
            let _ = tx.send(run.await);
            ctx.request_repaint();
        });
        self.task = Some(Task { handle, result });
    }

    pub fn read(&mut self, workers: &Handle, path: PathBuf, ctx: &Context) {
        if self.selection.is_none() {
            return;
        }
        self.ports.clear();
        self.launch(workers, ctx, async move {
            tokio::task::spawn_blocking(move || {
                let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
                exchange::parse_ports(&text).map(Done::Ports)
            })
            .await
            .map_err(|e| e.to_string())?
        });
    }

    fn solve(&mut self, workers: &Handle, host: Arc<NativeHost>, source: &ExchangeSource<'_>) {
        let Some(selection) = &self.selection else {
            return;
        };
        if self.task.is_some()
            || self.ports.is_empty()
            || !selection.approved
            || !source.approved
            || selection.version != source.version
        {
            return;
        }
        let factory = selection.factory;
        let guard = selection.guard.clone();
        self.serial = self.serial.wrapping_add(1);
        let run_id = format!("native-exchange-{}", self.serial);
        let revision = source.revision.to_owned();
        let text = source.document.clone();
        let loader = source.loader.to_owned();
        let ports = self.ports.clone();
        let allow_approximate = source.approximate;
        let ctx = host.ctx.clone();
        self.launch(workers, &ctx, async move {
            let input = Input {
                loader,
                json: (*text).clone(),
                ports,
                expected_revision: Some(revision),
                allow_approximate,
            };
            exchange::analyze(
                &host.state,
                run_id,
                guard.project,
                factory,
                input,
                Some(guard),
            )
            .await
            .map(|result| Done::Report(Box::new(result)))
        });
    }

    fn poll(&mut self) {
        let Some(task) = &self.task else { return };
        let value = match task.result.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("试算任务异常结束".into()),
        };
        self.task = None;
        match value {
            Err(error) => self.error = Some(error),
            Ok(Done::Ports(ports)) => self.ports = ports,
            Ok(Done::Report(result)) => self.result = Some(result),
        }
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        view: &View,
        scope: Option<Scope>,
        panel: &ProcessPanel,
        host: Arc<NativeHost>,
        workers: &Handle,
    ) -> bool {
        let Some(source) = panel.exchange_source().filter(|_| self.open) else {
            self.close();
            return false;
        };
        let target = scope.and_then(|scope| {
            let AnalysisScope::Factory(factory) = scope.target else {
                return None;
            };
            let doc = view
                .project(scope.project)?
                .factories
                .iter()
                .find(|f| f.id == factory)?;
            let guard = view.guard(scope.project)?.clone();
            Some((
                Selection {
                    factory,
                    guard,
                    version: source.version,
                    approved: source.approved,
                },
                doc,
            ))
        });
        let mut opened = true;
        let mut load = false;
        egui::Window::new("工厂联合试算")
            .id(egui::Id::new("exchange"))
            .open(&mut opened)
            .default_width(425.)
            .default_height(470.)
            .vscroll(true)
            .show(ctx, |ui| {
                let Some((key, doc)) = target else {
                    self.select(None);
                    ui.label("请先在生产工程中选择普通工厂。");
                    return;
                };
                self.select(Some(key));
                self.poll();
                ui.heading(&doc.name);
                ui.label("只使用已启用的机制和当前模型。保留外供价格与预算，不写回工程。");
                if !doc.strict_source {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "请先启用严格供给，明确原料与电力来源。",
                    );
                    return;
                }
                if !source.approved {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "请先在模型窗口核对并接受近似假设。",
                    );
                    return;
                }
                ui.separator();
                if self.task.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        if ui.small_button("取消").clicked() {
                            self.task = None;
                        }
                    });
                    ctx.request_repaint_after(std::time::Duration::from_millis(80));
                } else {
                    ui.horizontal(|ui| {
                        load = ui.button("选择端口文件…").clicked();
                        if ui
                            .add_enabled(!self.ports.is_empty(), Button::new("联合求解"))
                            .clicked()
                        {
                            self.solve(workers, host, &source);
                        }
                    });
                }
                if let Some(error) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                if self.ports.is_empty() {
                    ui.weak(
                        "导入 JSON 端口列表，核对活动行、品质及流向。物品用 item/s，电力用 W。",
                    );
                }
                for (i, port) in self.ports.iter().enumerate() {
                    let arrow = match port.direction {
                        Direction::ToFactory => "→",
                        Direction::FromFactory => "←",
                    };
                    let resource = label(&port.flow);
                    let amount = self
                        .result
                        .as_ref()
                        .map(|r| {
                            format!(
                                "   {:.5} {}",
                                r.report.ports[i].amount,
                                port.expected_unit().unwrap_or("")
                            )
                        })
                        .unwrap_or_default();
                    ui.label(format!("{} {arrow} 工厂 · {resource}{amount}", port.row));
                }
                if let Some(output) = &self.result {
                    summary(ui, output);
                }
            });
        if !opened {
            self.close();
        }
        load && opened
    }
}

fn summary(ui: &mut Ui, output: &Output) {
    let r = &output.report;
    ui.separator();
    ui.horizontal(|ui| {
        ui.strong(format!("总成本 {:.6}", r.cost));
        ui.weak(r.solver.label());
        if ui.button("复制完整报告").clicked()
            && let Ok(text) = serde_json::to_string_pretty(output)
        {
            ui.ctx().copy_text(text);
        }
    });
    ui.weak("以下为连续稳态用量，未验证开机库存与实际布局。");
    for m in r.mechanics.iter().take(10) {
        ui.label(format!("原厂 #{}  ×  {:.6}", m.id.0, m.amount));
    }
    for (a, unit) in r.activities.iter().zip(&output.activity_units).take(10) {
        ui.label(format!("{}  ×  {:.6} {unit}", a.id, a.amount));
    }
    for s in r.supplies.iter().take(10) {
        ui.label(format!(
            "购入 {}   {:.6} {} · 成本 {:.6}",
            label(&s.resource.flow),
            s.amount,
            crate::solution::unit(&s.resource.flow),
            s.cost
        ));
    }
    for (i, b) in r.limits.iter().enumerate().take(10) {
        ui.label(format!(
            "预算 #{}  {:.6} · 超额 {:.6} · 罚值 {:.6}",
            i + 1,
            b.value,
            b.excess,
            b.charge
        ));
    }
    ui.separator();
    ui.strong("模型约束");
    for (row, unit) in r.rows.iter().zip(&output.row_units).take(10) {
        ui.label(format!(
            "{}   {:.6} {unit} · 违反量 {:.2e}",
            row.id, row.total, row.violation
        ));
    }
    if [
        r.mechanics.len(),
        r.activities.len(),
        r.supplies.len(),
        r.limits.len(),
        r.rows.len(),
    ]
    .into_iter()
    .any(|n| n > 10)
    {
        ui.weak("每组只列前 10 项，完整数据请复制报告。");
    }
}
