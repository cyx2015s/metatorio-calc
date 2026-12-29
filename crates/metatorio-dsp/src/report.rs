//! Display-only projections. Keep the mathematical report in native units
//! and format the requested preview in one place for both UIs.
use crate::model::Answer;
use metatorio_games::ReportView;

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
