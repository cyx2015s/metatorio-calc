//! Display-only projections. Keep the mathematical report in native units
//! and format the requested preview in one place for both UIs.
use crate::{Document, model::Answer};
use ecs_app::Slot;
use metatorio_games::{Editor, ReportView, Selected, Service};
use std::sync::Arc;

type Suggest = dyn Fn(&Document, &Answer, &mut ReportView) -> Result<(), String> + Send + Sync;

#[derive(Clone)]
pub(crate) struct Offer(Arc<Suggest>);
impl Slot for Offer {
    type Item = Self;
}

/// Register a normal editor that can also suggest a change for an existing
/// result. The function sees the selected implementation and borrows the
/// original answer. It cannot change the report or publish an edit itself.
/// No callback runs for a raw solve, a disabled editor or an explicit-only
/// provider. The user still has to apply the change to the original ticket.
pub fn plan_editor<C: Editor<Document = Document>>(
    label: impl Into<String>,
    description: impl Into<String>,
    suggest: impl Fn(
        &Document,
        &Answer,
        &Selected<'_, C>,
    ) -> Result<Option<(String, C::Change)>, String>
    + Send
    + Sync
    + 'static,
) -> Service
where
    C::Change: serde::Serialize,
{
    let offer = Offer(Arc::new(move |doc, plan, view| {
        if let Some(editor) = doc.games.preferred::<C>()?
            && let Some((label, change)) = suggest(doc, plan, &editor)?
        {
            view.propose(editor, label, &change);
        }
        Ok(())
    }));
    Service::editor::<C>(label, description)
        .prepare(move |slots| slots.provide::<Offer>(offer.clone()))
}

impl Document {
    /// Shared by the base solve and analyses of the same native plan.
    pub fn view(&self, plan: &Answer) -> ReportView {
        let mut view = plan.view();
        if !plan.origin.ptr_eq(&Arc::downgrade(&self.project)) {
            view.notes
                .push("方案来自另一份工程快照，请在当前工程重新规划后采用。".into());
            return view;
        }
        for offer in self.offers.iter() {
            if let Err(error) = (offer.0)(self, plan, &mut view) {
                view.notes.push(format!("无法生成建议修改，{error}"));
            }
        }
        view
    }
}

pub fn number(x: f64) -> String {
    if x != 0. && !(0.0001..1e9).contains(&x.abs()) {
        return format!("{x:.5e}");
    }
    if x == 0. {
        return "0".into();
    }
    format!("{x:.6}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

impl Answer {
    pub fn view(&self) -> ReportView {
        let mut v = ReportView::default();
        v.fact("等效设备", number(self.active_machines));
        v.fact("额定工作功率", format!("{} kW", number(self.rated_kw)));
        v.fact("目标成本", number(self.objective));
        v.fact(
            "求解",
            format!(
                "{} · {}",
                self.solver.label(),
                if self.column_generation {
                    "列生成"
                } else {
                    "全量 LP"
                }
            ),
        );
        v.notes.extend(self.approximation.iter().cloned());
        v.notes
            .extend(self.excluded_approximations.iter().map(|e| e.note()));
        v.notes.extend(self.installation_warnings.iter().cloned());
        v.table(
            "生产线",
            ["工艺或地点", "设备", "每秒工作量", "等效台数", "额定 kW"],
            &self.lines,
            |l| {
                [
                    l.candidate.process.title.clone(),
                    l.machine_name.clone(),
                    format!(
                        "{} {}",
                        number(l.activity_per_second),
                        l.candidate.process.unit
                    ),
                    number(l.machines),
                    number(l.candidate.rated_kw * l.machines),
                ]
            },
        );
        v.table(
            "空库存启动 · 等待进料",
            ["产线序号", "工艺或地点", "设备", "未到达的物料"],
            &self.startup_blocked,
            |blocked| {
                let work = &self.lines[blocked.line];
                let names = blocked
                    .missing
                    .iter()
                    .map(|&material| {
                        let i = self
                            .balances
                            .binary_search_by_key(&material, |b| b.material)
                            .expect("every active port has a balance");
                        self.balances[i].name.as_str()
                    })
                    .collect::<Vec<_>>();
                [
                    (blocked.line + 1).to_string(),
                    work.candidate.process.title.clone(),
                    work.machine_name.clone(),
                    names.join("、"),
                ]
            },
        );
        v.table(
            "物料平衡 · 每秒",
            ["物品", "进料", "产出", "回流", "外购", "交付", "余量"],
            &self.balances,
            |b| {
                [
                    b.name.clone(),
                    number(b.feed),
                    number(b.product),
                    number(b.returned),
                    number(b.purchase),
                    number(b.target),
                    number(b.surplus),
                ]
            },
        );
        v.table(
            "矿区占位",
            ["地点", "等效台数", "最少安装", "可用位置", "缺口"],
            &self.sites,
            |s| {
                [
                    s.site.clone(),
                    number(s.active),
                    s.minimum_installed.to_string(),
                    s.positions.to_string(),
                    s.shortfall.to_string(),
                ]
            },
        );
        v.table(
            "共享额度",
            ["名称", "已用", "上限", "单位", "标识"],
            &self.capacities,
            |row| {
                [
                    row.capacity.label.clone(),
                    number(row.used),
                    number(row.capacity.maximum),
                    row.capacity.unit.clone(),
                    row.capacity.key.clone(),
                ]
            },
        );
        v
    }
}
