use super::{
    ACCENT, Button, Color32, Key, Label, ResolvedSettings, RichText, SettingAction as Edit, Ui,
    WARN, picker::Picker,
};
use crate::editor::fields::production::PlanningFilters;
use metatorio_core::beacon::BeaconLayoutStrategy as Strategy;
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_project::settings::{SettingField as _, fields};
use metatorio_factorio_project::{
    InfiniteTechLevel, PlanningAction as Plan, RecipeProductivity, TimeScale,
};
use metatorio_solver::LpSolver;

#[derive(Default)]
pub(super) struct Form {
    number: Option<Number>,
    picker: Option<Picker>,
    processes: PlanningFilters,
}

#[derive(Hash)]
pub(super) enum Amount {
    Mining,
    Alternatives,
    Research(String),
    Recipe(String),
    Neighbours(String),
    Cost(Cost),
}

#[derive(Hash)]
pub(super) enum Cost {
    Launch,
    Drop,
    Spoil,
    Flow,
}

const ITEM_FLOW_HELP: &str = "按本地活动的物品输入与输出之和（件/秒）计费，包括采矿、种植和手动或自动供给的物品燃料。返还物进出各计一次。跨地点运输、外供和目标不计入此项。费率默认为 0，不限制单机速度。";

pub(super) struct Number {
    kind: Amount,
    value: String,
}

impl Number {
    pub(super) fn new(kind: Amount, value: impl ToString) -> Self {
        Self {
            kind,
            value: value.to_string(),
        }
    }

    fn edit(&self, active: &ResolvedSettings) -> Result<Edit, &'static str> {
        let raw = self.value.trim();
        let real = || {
            let x = raw
                .parse::<f64>()
                .ok()
                .filter(|x| x.is_finite() && *x >= 0.);
            let significant = raw.split(['e', 'E']).next().unwrap_or_default();
            x.filter(|&x| x != 0. || !significant.bytes().any(|b| matches!(b, b'1'..=b'9')))
                .ok_or("请输入范围内的非负数。")
        };
        Ok(match &self.kind {
            Amount::Mining => Edit::replace::<fields::MiningProductivity>(real()?),
            Amount::Alternatives => {
                let limit = if raw.is_empty() {
                    None
                } else {
                    Some(
                        raw.parse()
                            .ok()
                            .filter(|&x| x > 0)
                            .ok_or("请输入正整数或留空。")?,
                    )
                };
                Edit::replace::<fields::AlternativeCount>(limit)
            }
            Amount::Research(tech) => Edit::SetInfiniteTechLevel {
                level: InfiniteTechLevel {
                    tech: tech.clone(),
                    level: raw.parse().map_err(|_| "研究次数需要非负整数。")?,
                },
            },
            Amount::Recipe(recipe) => Edit::SetRecipeProductivity {
                productivity: RecipeProductivity {
                    recipe: recipe.clone(),
                    productivity: real()?,
                },
            },
            Amount::Neighbours(id) => {
                let mut estimates = active.settings.reactor_neighbours.clone();
                estimates.insert(
                    id.clone(),
                    raw.parse().map_err(|_| "请输入 0 到 255 之间的整数。")?,
                );
                Edit::replace::<fields::ReactorNeighbours>(estimates)
            }
            Amount::Cost(kind) => {
                let mut costs = active.settings.orbital_transport_costs;
                match kind {
                    Cost::Launch => costs.rocket_export_per_kg = real()?,
                    Cost::Drop => costs.orbital_drop_per_stack = real()?,
                    Cost::Spoil => costs.orbital_drop_spoil_penalty = real()?,
                    Cost::Flow => costs.item_flow_penalty_per_sec = real()?,
                }
                Edit::replace::<fields::OrbitalTransportCosts>(costs)
            }
        })
    }

    fn label(&self) -> &str {
        match &self.kind {
            Amount::Mining => "采矿产能加成",
            Amount::Alternatives => "每项操作补选至几种机型",
            Amount::Research(tech) => tech,
            Amount::Recipe(recipe) => recipe,
            Amount::Neighbours(id) => id,
            Amount::Cost(Cost::Launch) => "火箭发射 / kg",
            Amount::Cost(Cost::Drop) => "轨道投送 / 堆叠",
            Amount::Cost(Cost::Spoil) => "变质惩罚系数",
            Amount::Cost(Cost::Flow) => "本地物品流量费率 / (件/秒)",
        }
    }

    fn placeholder(&self) -> &'static str {
        match self.kind {
            Amount::Alternatives => "不限",
            _ => "",
        }
    }

    fn show(&mut self, ui: &mut Ui, active: &ResolvedSettings) -> (Option<Edit>, bool) {
        ui.strong(self.label());
        match self.kind {
            Amount::Recipe(_) | Amount::Mining => {
                ui.weak("产能加成填小数，0.1 表示 10%。");
            }
            Amount::Research(_) => {
                ui.weak("研究次数（0 表示无贡献）");
            }
            Amount::Alternatives => {
                ui.weak("留空表示不限。填写正整数时，仍会保留全部符合条件的机器偏好。");
            }
            Amount::Neighbours(_) => {
                ui.weak("邻居数");
            }
            Amount::Cost(Cost::Flow) => {
                ui.weak(ITEM_FLOW_HELP);
            }
            _ => {}
        }
        ui.horizontal(|ui| {
            let hint = self.placeholder();
            ui.add(
                egui::TextEdit::singleline(&mut self.value)
                    .hint_text(hint)
                    .id_salt(&self.kind)
                    .desired_width(165.),
            );
            let action = self.edit(active);
            let apply = Button::new(RichText::new("应用数值").color(Color32::WHITE)).fill(ACCENT);
            let accepted = ui.add_enabled(action.is_ok(), apply).clicked();
            let cancelled = ui.button("取消输入").clicked();
            if let Err(error) = &action {
                ui.colored_label(WARN, *error);
            }
            (action.ok().filter(|_| accepted), cancelled)
        })
        .inner
    }
}

impl Form {
    pub(super) fn dirty(&self) -> bool {
        self.number.is_some() || self.processes.dirty()
    }
    fn number(&mut self, ui: &mut Ui, n: Number, active: &ResolvedSettings) -> Option<Edit> {
        ui.horizontal(|ui| {
            ui.add_sized(
                [ui.available_width() - 260., 25.],
                Label::new(n.label()).truncate(),
            )
            .on_hover_text(n.label());
            let display = if n.value.is_empty() {
                n.placeholder()
            } else {
                &n.value
            };
            ui.add_sized(
                [120., 25.],
                Label::new(RichText::new(display).monospace()).truncate(),
            )
            .on_hover_text(display);
            if ui.button("修改").clicked() {
                self.number = Some(n);
                return None;
            }
            match n.kind {
                Amount::Research(tech) if ui.button("移除").clicked() => {
                    Some(Edit::RemoveInfiniteTechLevel { tech })
                }
                Amount::Recipe(recipe) if ui.button("移除").clicked() => {
                    Some(Edit::RemoveRecipeProductivity { recipe })
                }
                Amount::Neighbours(id) if ui.button("移除").clicked() => {
                    let mut estimates = active.settings.reactor_neighbours.clone();
                    estimates.remove(&id);
                    Some(Edit::replace::<fields::ReactorNeighbours>(estimates))
                }
                _ => None,
            }
        })
        .inner
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        key: Key,
        active: &ResolvedSettings,
        store: Option<&PrototypeStore>,
    ) -> Option<Edit> {
        let s = &active.settings;
        let mut result = None;
        if let Some(n) = &mut self.number {
            let (command, cancel) = n.show(ui, active);
            if cancel {
                self.number = None;
            }
            return command;
        }
        if let Some(picker) = &mut self.picker {
            let (command, close) = picker.show(ui, store, active, &mut self.number);
            if close {
                self.picker = None;
            }
            return command;
        }
        if let Some(toggle) = super::fields::CATALOG
            .iter()
            .find(|entry| entry.field == key)
            .and_then(|entry| entry.toggle.as_ref())
        {
            let mut value = (toggle.read)(active);
            let changed = ui.checkbox(&mut value, toggle.title).changed();
            if !toggle.help.is_empty() {
                ui.weak(toggle.help);
            }
            return changed.then(|| (toggle.edit)(value));
        }
        match key {
            fields::MajorQuality::KEY | fields::QualityLimit::KEY => {
                return quality(ui, key, active, store);
            }
            fields::Milestones::KEY => return self.milestones(ui, active, store),
            fields::InfiniteLevels::KEY => {
                ui.label("研究次数直接控制科技产能贡献。移除后按可达性自动推算。");
                self.add(ui, key, store, "添加研究次数");
                for t in &s.infinite_levels {
                    let n = Number::new(Amount::Research(t.tech.clone()), t.level);
                    if let Some(remove) = self.number(ui, n, active) {
                        return Some(remove);
                    }
                }
            }
            fields::MiningProductivity::KEY => {
                ui.weak("使用小数，例如 0.1 表示 10%。设为 0 恢复自动推算。");
                self.number(
                    ui,
                    Number::new(Amount::Mining, s.mining_productivity),
                    active,
                );
            }
            fields::RecipeProductivity::KEY => {
                ui.label("手动值替换配方自动推算的产能加成。0.1 表示 10%。");
                self.add(ui, key, store, "添加配方加成");
                for r in &s.recipe_productivity {
                    let n = Number::new(Amount::Recipe(r.recipe.clone()), r.productivity);
                    if let Some(remove) = self.number(ui, n, active) {
                        return Some(remove);
                    }
                }
            }
            fields::TimeScale::KEY => {
                ui.horizontal(|ui| {
                    for (time_scale, label) in [
                        (TimeScale::Seconds, "秒"),
                        (TimeScale::Minutes, "分钟"),
                        (TimeScale::Hours, "小时"),
                    ] {
                        if ui
                            .selectable_label(time_scale == s.time_scale, label)
                            .clicked()
                            && time_scale != s.time_scale
                        {
                            result = Some(Edit::replace::<fields::TimeScale>(time_scale));
                        }
                    }
                });
                ui.weak("设置工程显示单位。当前原生流量预览仍使用每秒。");
            }
            fields::Solver::KEY => {
                ui.label(format!("当前后端  {}", s.solver.label()));
                for solver in LpSolver::ALL.into_iter().filter(|v| v.is_available()) {
                    if ui
                        .selectable_label(solver == s.solver, solver.label())
                        .clicked()
                        && solver != s.solver
                    {
                        result = Some(Edit::replace::<fields::Solver>(solver));
                    }
                }
                ui.weak("仅列出本次构建可用的后端。");
            }
            fields::ReactorNeighbours::KEY => {
                ui.label("核反应堆与聚变反应堆按原型分别设置，未指定时估算为 3。");
                self.add(ui, key, store, "添加反应堆");
                for (id, count) in &s.reactor_neighbours {
                    let n = Number::new(Amount::Neighbours(id.clone()), count);
                    if let Some(remove) = self.number(ui, n, active) {
                        return Some(remove);
                    }
                }
            }
            fields::OrbitalTransportCosts::KEY => {
                let c = s.orbital_transport_costs;
                for (kind, amount) in [
                    (Cost::Launch, c.rocket_export_per_kg),
                    (Cost::Drop, c.orbital_drop_per_stack),
                    (Cost::Spoil, c.orbital_drop_spoil_penalty),
                    (Cost::Flow, c.item_flow_penalty_per_sec),
                ] {
                    self.number(ui, Number::new(Amount::Cost(kind), amount), active);
                }
                ui.weak(ITEM_FLOW_HELP);
            }
            fields::AlternativeCount::KEY => {
                ui.label("默认不限机型。设置数量后，符合条件的偏好全部保留，同机型不同品质各自参选，只占一个名额。限制数量可能漏掉可行方案。");
                self.number(
                    ui,
                    Number {
                        kind: Amount::Alternatives,
                        value: active
                            .planning
                            .alternative_count
                            .map(|n| n.to_string())
                            .unwrap_or_default(),
                    },
                    active,
                );
            }
            fields::MachinePreferences::KEY | fields::EnumerateModules::KEY => {
                return self.preferences(ui, key, active, store);
            }
            fields::ProcessFilters::KEY => {
                return self
                    .processes
                    .show(ui, store, &active.planning.process_filters)
                    .map(Edit::replace::<fields::ProcessFilters>);
            }
            fields::EnumerateBeacons::KEY => return beacons(ui, active),
            _ => {
                ui.weak("此设置没有可用的专用编辑器。");
            }
        }
        result
    }

    fn milestones(
        &mut self,
        ui: &mut Ui,
        active: &ResolvedSettings,
        store: Option<&PrototypeStore>,
    ) -> Option<Edit> {
        let s = &active.settings;
        let mut result = None;
        if s.all_accessible {
            ui.colored_label(WARN, "已开启无视可达性，里程碑暂不限制规划。");
        }
        ui.label("勾选可强制解锁。取消勾选会锁定该节点，并阻断依赖它的路径。");
        self.add(ui, fields::Milestones::KEY, store, "添加里程碑");
        if let Some(store) = store {
            let resources = metatorio_core::Processes::active(store).resources();
            if resources.len() > 0 {
                ui.menu_button("添加扩展资源", |ui| {
                    for key in resources {
                        if !s
                            .milestones
                            .iter()
                            .any(|m| m.node.resource_id() == Some(key))
                            && ui.button(key.to_string()).clicked()
                        {
                            result = Some(Edit::AddMilestone {
                                node: metatorio_core::Accessible::resource(key.clone()),
                                unlocked: true,
                            });
                            ui.close_menu();
                        }
                    }
                });
            }
        }
        if ui
            .add_enabled(store.is_some(), Button::new("用默认科技瓶替换列表"))
            .clicked()
        {
            return Some(Edit::SetDefaultMilestones);
        }
        ui.separator();
        for m in &s.milestones {
            ui.horizontal(|ui| {
                let mut unlocked = m.unlocked;
                if ui.checkbox(&mut unlocked, "解锁").changed() {
                    result = Some(Edit::SetMilestoneUnlocked {
                        node: m.node.clone(),
                        unlocked,
                    });
                }
                title(ui, m.node.to_string(), 60.);
                if ui.button("移除").clicked() {
                    result = Some(Edit::RemoveMilestone {
                        node: m.node.clone(),
                    });
                }
            });
        }
        if s.milestones.is_empty() {
            ui.weak("还没有里程碑。");
        }
        result
    }
    fn preferences(
        &mut self,
        ui: &mut Ui,
        key: Key,
        active: &ResolvedSettings,
        store: Option<&PrototypeStore>,
    ) -> Option<Edit> {
        let s = &active.settings;
        let p = &active.planning;
        let mut result = None;
        let machines = key == fields::MachinePreferences::KEY;
        let list = if machines {
            &p.machine_preferences
        } else {
            &p.enumerate_modules
        };
        self.add(
            ui,
            key,
            store,
            if machines {
                "添加偏好机器"
            } else {
                "添加枚举插件"
            },
        );
        if !machines
            && ui
                .add_enabled(
                    store.is_some(),
                    Button::new(format!("用最佳插件替换列表 · {}", s.major_quality)),
                )
                .clicked()
        {
            return Some(Edit::Planning(Plan::UseBestModules {
                quality: s.major_quality.clone(),
            }));
        }
        ui.separator();
        if list.is_empty() {
            ui.weak("当前列表为空。");
        }
        for (i, value) in list.iter().enumerate() {
            ui.horizontal(|ui| {
                title(
                    ui,
                    format!("{}  ·  {}", value.id, value.quality),
                    if machines { 188. } else { 64. },
                );
                if machines {
                    for (label, position) in [("上移", i.saturating_sub(1)), ("下移", i + 1)] {
                        if ui
                            .add_enabled(position != i && position < list.len(), Button::new(label))
                            .clicked()
                        {
                            result = Some(Edit::Planning(Plan::ReorderMachinePreference {
                                machine: value.clone(),
                                position,
                            }));
                        }
                    }
                }
                if ui.button("移除").clicked() {
                    result = Some(Edit::Planning(if machines {
                        Plan::RemoveMachinePreference {
                            machine: value.clone(),
                        }
                    } else {
                        Plan::RemoveEnumeratedModule {
                            module: value.clone(),
                        }
                    }));
                }
            });
        }
        result
    }
    fn add(&mut self, ui: &mut Ui, key: Key, store: Option<&PrototypeStore>, label: &str) {
        if ui
            .add_enabled(store.is_some(), Button::new(label))
            .clicked()
        {
            self.picker = Some(Picker::new(key));
        }
    }
}

fn quality(
    ui: &mut Ui,
    key: Key,
    active: &ResolvedSettings,
    store: Option<&PrototypeStore>,
) -> Option<Edit> {
    let s = &active.settings;
    let mut result = None;
    let limit = key == fields::QualityLimit::KEY;
    let selected = if limit {
        s.quality_limit.as_deref()
    } else {
        Some(s.major_quality.as_str())
    };
    let qualities = store.map_or(&[][..], |s| s.quality_order());
    ui.horizontal(|ui| {
        ui.strong(if limit { "上限设置" } else { "当前值" });
        ui.colored_label(ACCENT, selected.unwrap_or("默认（最低品质）"));
    });
    ui.add_space(3.);
    ui.horizontal_wrapped(|ui| {
        if limit && ui.selectable_label(selected.is_none(), "默认").clicked() && selected.is_some()
        {
            result = Some(Edit::replace::<fields::QualityLimit>(None));
        }
        for name in qualities {
            let on = selected == Some(name);
            if ui.selectable_label(on, name).clicked() && !on {
                result = Some(if limit {
                    Edit::replace::<fields::QualityLimit>(Some(name.clone()))
                } else {
                    Edit::replace::<fields::MajorQuality>(name.clone())
                });
            }
        }
    });
    ui.add_space(5.);
    if limit {
        ui.label("已有机制与规划偏好可能自动提升上限。默认值取最低品质。");
        if s.all_accessible {
            ui.colored_label(WARN, "已开启无视可达性，当前可使用全部品质。");
        }
    } else {
        ui.label("自动规划使用主品质选择默认设备。使用最佳插件时也会采用此品质。");
    }
    result
}
fn beacons(ui: &mut Ui, active: &ResolvedSettings) -> Option<Edit> {
    let p = &active.planning;
    let mut result = None;
    ui.label("每个方案包含完整的插件塔与插件配置，可按列表复制或恢复跟随。");
    if p.enumerate_beacons.is_empty() {
        ui.weak("暂无插件塔方案。");
    }
    for (beacon, plan) in p.enumerate_beacons.iter().enumerate() {
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong(format!("方案 {}", beacon + 1));
            if ui.button("移除方案").clicked() {
                result = Some(Edit::Planning(Plan::RemoveEnumeratedBeacon { beacon }));
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (strategy, name) in [
                (Strategy::Custom, "手动"),
                (Strategy::DualColumnSandwich, "双列夹心"),
                (Strategy::SingleColumnDense, "单列密铺"),
                (Strategy::SparseBeaconsDenseMachines, "稀疏覆盖"),
            ] {
                if ui
                    .selectable_label(plan.strategy == strategy, name)
                    .clicked()
                    && plan.strategy != strategy
                {
                    result = Some(Edit::Planning(Plan::SetEnumeratedBeaconStrategy {
                        beacon,
                        strategy,
                    }));
                }
            }
        });
        for b in &plan.module_config.beacons {
            ui.label(format!("{} · {}", b.beacon.id, b.beacon.quality));
            if plan.strategy == Strategy::Custom {
                ui.weak(format!("{} 座，平均覆盖 {} 台", b.count, b.share));
            }
            for (m, n) in &b.modules {
                ui.weak(format!("{} · {} × {n}", m.id, m.quality));
            }
        }
    }
    result
}
pub(super) fn title(ui: &mut Ui, value: String, reserve: f32) {
    ui.add_sized(
        [ui.available_width() - reserve, 25.],
        Label::new(&value).truncate(),
    )
    .on_hover_text(value);
}
