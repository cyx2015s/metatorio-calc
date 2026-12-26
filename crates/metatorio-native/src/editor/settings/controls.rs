use super::{
    ACCENT, Button, Color32, Key, Label, ProjectAction as Edit, ResolvedSettings, RichText, Ui,
    WARN, picker::Picker,
};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    BeaconLayoutStrategy as Strategy, InfiniteTechLevel, LpSolver, PlanningAction as Plan,
    RecipeProductivity, TimeScale,
};

#[derive(Default)]
pub(super) struct Form {
    number: Option<Number>,
    picker: Option<Picker>,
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
            Amount::Mining => Edit::SetMiningProductivity {
                productivity: real()?,
            },
            Amount::Alternatives => Edit::Planning(Plan::SetAlternativeCount {
                count: raw
                    .parse()
                    .ok()
                    .filter(|&x| x > 0)
                    .ok_or("请输入正整数。")?,
            }),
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
                Edit::SetReactorNeighbours { estimates }
            }
            Amount::Cost(kind) => {
                let mut costs = active.settings.orbital_transport_costs;
                match kind {
                    Cost::Launch => costs.rocket_export_per_kg = real()?,
                    Cost::Drop => costs.orbital_drop_per_stack = real()?,
                    Cost::Spoil => costs.orbital_drop_spoil_penalty = real()?,
                    Cost::Flow => costs.item_flow_penalty_per_sec = real()?,
                }
                Edit::SetOrbitalTransportCosts { costs }
            }
        })
    }

    fn label(&self) -> &str {
        match &self.kind {
            Amount::Mining => "采矿产能加成",
            Amount::Alternatives => "每种配方的候选机器数",
            Amount::Research(tech) => tech,
            Amount::Recipe(recipe) => recipe,
            Amount::Neighbours(id) => id,
            Amount::Cost(Cost::Launch) => "火箭发射 / kg",
            Amount::Cost(Cost::Drop) => "轨道投送 / 堆叠",
            Amount::Cost(Cost::Spoil) => "变质惩罚系数",
            Amount::Cost(Cost::Flow) => "单机物品流速惩罚 / (件/s)",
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
            Amount::Neighbours(_) => {
                ui.weak("邻居数");
            }
            _ => {}
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.value)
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
        self.number.is_some()
    }
    fn number(&mut self, ui: &mut Ui, n: Number, active: &ResolvedSettings) -> Option<Edit> {
        ui.horizontal(|ui| {
            ui.add_sized(
                [ui.available_width() - 260., 25.],
                Label::new(n.label()).truncate(),
            )
            .on_hover_text(n.label());
            ui.add_sized(
                [120., 25.],
                Label::new(RichText::new(&n.value).monospace()).truncate(),
            )
            .on_hover_text(&n.value);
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
                    Some(Edit::SetReactorNeighbours { estimates })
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
        let p = &active.planning;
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
        match key {
            Key::MajorQuality | Key::QualityLimit => return quality(ui, key, active, store),
            Key::AllAccessible => {
                let mut enabled = s.all_accessible;
                if ui.checkbox(&mut enabled, "全部原型可用").changed() {
                    result = Some(Edit::SetAllAccessible { enabled });
                }
                ui.weak("开启后绕过科技与里程碑限制，并可使用全部品质。已配置的进度会保留。");
            }
            Key::Milestones => return self.milestones(ui, active, store),
            Key::InfiniteLevels => {
                ui.label("研究次数直接控制科技产能贡献。移除后按可达性自动推算。");
                self.add(ui, key, store, "添加研究次数");
                for t in &s.infinite_levels {
                    let n = Number::new(Amount::Research(t.tech.clone()), t.level);
                    if let Some(remove) = self.number(ui, n, active) {
                        return Some(remove);
                    }
                }
            }
            Key::IgnoreProductivity => {
                let mut ignore = s.ignore_productivity;
                if ui.checkbox(&mut ignore, "忽略自动推算的产能加成").changed() {
                    result = Some(Edit::SetIgnoreProductivity { ignore });
                }
                ui.weak("手动设置的配方产能、采矿产能与无限科技研究次数仍然生效。");
            }
            Key::MiningProductivity => {
                ui.weak("使用小数，例如 0.1 表示 10%。设为 0 恢复自动推算。");
                self.number(
                    ui,
                    Number::new(Amount::Mining, s.mining_productivity),
                    active,
                );
            }
            Key::RecipeProductivity => {
                ui.label("手动值替换配方自动推算的产能加成。0.1 表示 10%。");
                self.add(ui, key, store, "添加配方加成");
                for r in &s.recipe_productivity {
                    let n = Number::new(Amount::Recipe(r.recipe.clone()), r.productivity);
                    if let Some(remove) = self.number(ui, n, active) {
                        return Some(remove);
                    }
                }
            }
            Key::TimeScale => {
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
                            result = Some(Edit::SetTimeScale { time_scale });
                        }
                    }
                });
                ui.weak("设置工程显示单位。当前原生流量预览仍使用每秒。");
            }
            Key::Solver => {
                ui.label(format!("当前后端  {}", s.solver.label()));
                for solver in LpSolver::ALL.into_iter().filter(|v| v.is_available()) {
                    if ui
                        .selectable_label(solver == s.solver, solver.label())
                        .clicked()
                        && solver != s.solver
                    {
                        result = Some(Edit::SetSolver { solver });
                    }
                }
                ui.weak("仅列出本次构建可用的后端。");
            }
            Key::ReactorNeighbours => {
                ui.label("核反应堆与聚变反应堆按原型分别设置，未指定时估算为 3。");
                self.add(ui, key, store, "添加反应堆");
                for (id, count) in &s.reactor_neighbours {
                    let n = Number::new(Amount::Neighbours(id.clone()), count);
                    if let Some(remove) = self.number(ui, n, active) {
                        return Some(remove);
                    }
                }
            }
            Key::OrbitalTransportCosts => {
                let c = s.orbital_transport_costs;
                for (kind, amount) in [
                    (Cost::Launch, c.rocket_export_per_kg),
                    (Cost::Drop, c.orbital_drop_per_stack),
                    (Cost::Spoil, c.orbital_drop_spoil_penalty),
                    (Cost::Flow, c.item_flow_penalty_per_sec),
                ] {
                    self.number(ui, Number::new(Amount::Cost(kind), amount), active);
                }
            }
            Key::PreserveExistingMechanics => {
                let mut preserve = p.preserve_existing_mechanics;
                if ui
                    .checkbox(&mut preserve, "保留已启用的手动机制并追加规划结果")
                    .changed()
                {
                    result = Some(Edit::Planning(Plan::SetPreserveExistingMechanics {
                        preserve,
                    }));
                }
            }
            Key::IgnoreSurfaceConditions => {
                let mut ignore = p.ignore_surface_conditions;
                if ui.checkbox(&mut ignore, "放宽地表条件和地格限制").changed() {
                    result = Some(Edit::Planning(Plan::SetIgnoreSurfaceConditions { ignore }));
                }
                ui.weak("当地矿藏、科技依赖、设备兼容性、日照与供暖仍然生效。");
            }
            Key::AlternativeCount => {
                ui.label("增加候选数可保留运行条件不同的替代设备，但会增加规划规模。");
                self.number(
                    ui,
                    Number::new(Amount::Alternatives, p.alternative_count),
                    active,
                );
            }
            Key::MachinePreferences | Key::EnumerateModules => {
                return self.preferences(ui, key, active, store);
            }
            Key::EnumerateBeacons => return beacons(ui, active),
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
        self.add(ui, Key::Milestones, store, "添加里程碑");
        if ui
            .add_enabled(store.is_some(), Button::new("用默认科技瓶替换列表"))
            .clicked()
        {
            return Some(Edit::SetDefaultMilestones);
        }
        ui.separator();
        for m in &s.milestones {
            let (kind, name) = m.node.category_name();
            ui.horizontal(|ui| {
                let mut unlocked = m.unlocked;
                if ui.checkbox(&mut unlocked, "解锁").changed() {
                    result = Some(Edit::SetMilestoneUnlocked {
                        node: m.node.clone(),
                        unlocked,
                    });
                }
                title(ui, format!("{kind}  ·  {name}"), 60.);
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
        let machines = key == Key::MachinePreferences;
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
    let limit = key == Key::QualityLimit;
    let selected = if limit {
        s.quality_limit.as_deref()
    } else {
        Some(s.major_quality.as_str())
    };
    let qualities = store.map_or(&[][..], PrototypeStore::quality_order);
    ui.horizontal(|ui| {
        ui.strong(if limit { "上限设置" } else { "当前值" });
        ui.colored_label(ACCENT, selected.unwrap_or("默认（最低品质）"));
    });
    ui.add_space(3.);
    ui.horizontal_wrapped(|ui| {
        if limit && ui.selectable_label(selected.is_none(), "默认").clicked() && selected.is_some()
        {
            result = Some(Edit::SetQualityLimit { quality: None });
        }
        for name in qualities {
            let on = selected == Some(name);
            if ui.selectable_label(on, name).clicked() && !on {
                result = Some(if limit {
                    Edit::SetQualityLimit {
                        quality: Some(name.clone()),
                    }
                } else {
                    Edit::SetMajorQuality {
                        quality: name.clone(),
                    }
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
