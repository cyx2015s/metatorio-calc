//! Only the selected mode owns editable parameters. Nothing here enumerates
//! the cross product of devices, tiles, connections and inlet grades.
use super::{Edit, FrozenProcess, Location, PrototypeStore, Rows, Ui, WARN, site_name};
use metatorio_core::{
    GameState, Temperature,
    dual_var::role::Fluid,
    process::{Connections, TileProducts},
};
use metatorio_factorio_catalog::preset::{NewMechanic, TemperatureEdit};
use metatorio_factorio_project::{
    editor::{PreviewRows, ProcessSite, UnitExpansion},
    settings::fields,
};

#[derive(Default)]
pub(super) struct Parameters {
    pub tile: Option<String>,
    pub peer: Option<Location>,
    pub input: String,
}

impl Parameters {
    pub fn initial(mode: &FrozenProcess, previous: Option<Temperature>) -> String {
        if let Some(t) = previous.filter(|&t| mode.accepts(t)) {
            return t.to_string();
        }
        if let Some(fluid) = mode.inlet().and_then(|r| r.flow.get::<Fluid>()) {
            let [lo, hi] = fluid.temperature;
            if lo == hi {
                return lo.to_string();
            }
        }
        String::new()
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        rows: Rows<'_>,
        mode: &FrozenProcess,
        host: Option<&Location>,
    ) {
        if mode.needs_tile() {
            let products = store.projection::<TileProducts>();
            egui::ComboBox::from_id_salt("process-tile")
                .selected_text(self.tile.as_deref().unwrap_or("选择抽取地格"))
                .show_ui(ui, |ui| {
                    for (tile, flow) in products.all() {
                        let fluid = &flow.get::<Fluid>().expect("bound tile fluid").name;
                        if ui
                            .selectable_label(
                                self.tile.as_deref() == Some(tile),
                                format!("{tile} → {fluid}"),
                            )
                            .clicked()
                        {
                            self.tile = Some(tile.to_owned());
                        }
                    }
                });
        }
        if let Some(id) = mode.connection() {
            let links = match rows.setting::<fields::Connections>() {
                Ok(edges) => edges,
                Err(e) => {
                    ui.colored_label(WARN, e.to_string());
                    return;
                }
            };
            let matches = || {
                links
                    .iter()
                    .filter(|e| e.relation == *id && Some(&e.from) == host)
                    .map(|e| &e.to)
            };
            let mut destinations = matches();
            if let Some(first) = destinations.next() {
                if self.peer.is_none() && destinations.next().is_none() {
                    self.peer = Some(first.clone());
                }
                egui::ComboBox::from_label("有向连接")
                    .selected_text(
                        self.peer
                            .as_ref()
                            .map(|peer| site_name(store, peer))
                            .unwrap_or_else(|| "选择对端".into()),
                    )
                    .show_ui(ui, |ui| {
                        for target in matches() {
                            if ui
                                .selectable_label(
                                    self.peer.as_ref() == Some(target),
                                    site_name(store, target),
                                )
                                .clicked()
                            {
                                self.peer = Some(target.clone());
                            }
                        }
                    });
            } else {
                ui.colored_label(WARN, "安装地点没有可用连接。请选择其他地点或修改连接设置。");
            }
        }
        if let Some(fluid) = mode.inlet().and_then(|r| r.flow.get::<Fluid>()) {
            let [lo, hi] = fluid.temperature;
            ui.label(format!("入口温度 · {} · {lo}～{hi} ℃", fluid.name));
            ui.add(egui::TextEdit::singleline(&mut self.input).hint_text("输入温度（℃）"));
        }
    }

    pub fn complete(&self, mode: &FrozenProcess, template: &mut NewMechanic) {
        if let Some(peer) = &self.peer
            && mode.connection().is_some()
        {
            template.fields.push(Edit::SetPeer(peer.clone()));
        }
        if mode.inlet().is_some()
            && let Ok(t) = self.input.trim().parse()
        {
            template
                .fields
                .push(Edit::SetTemperature(TemperatureEdit::Input(Some(t))));
        }
    }
}

pub(super) struct Inspection {
    pub location: Option<Location>,
    pub revision: u64,
    pub template: NewMechanic,
    pub point: Result<(ProcessSite, UnitExpansion), String>,
}

/// Use the same configured ECS components and addressed physical expansion
/// as a saved row. A frozen process already contains the device's rated draw;
/// the site can add heating and the project binds its directed links.
pub(super) fn inspect(
    rows: Rows<'_>,
    store: &PrototypeStore,
    mode: &FrozenProcess,
    location: Option<&Location>,
    template: NewMechanic,
) -> Result<(ProcessSite, UnitExpansion), String> {
    rows.inspect_template(store, location, template, |content| {
        let site = rows.process_site(store, mode, content.tile, location)?;
        let mut game = GameState::catalog(store);
        if mode.connection().is_some() {
            game.connections = Connections::compile(
                store,
                rows.setting::<fields::Connections>()
                    .map_err(|e| e.to_string())?,
            )?;
        }
        let env = rows.factory_environment();
        game.bind_environment(store, env.planet.as_deref(), env.surface.as_deref());
        let preview = PreviewRows::new(store, &game)
            .with_home(env.default_location())
            .template(content, location);
        if let Some(e) = preview.error {
            return Err(e);
        }
        if preview.flows.is_none() {
            return Err("尚未形成有效工作点".into());
        }
        Ok((site, preview))
    })
    .map_err(|e| e.to_string())?
}

pub(super) fn operating_point(
    ui: &mut Ui,
    store: &PrototypeStore,
    site: &Result<(ProcessSite, UnitExpansion), String>,
) {
    use crate::{project::resource_name, solution::unit};

    let (site, rated) = match site {
        Ok(pair) => pair,
        Err(error) => {
            ui.colored_label(WARN, error);
            return;
        }
    };
    if let Some(tile) = &site.missing_tile {
        ui.colored_label(WARN, format!("此地点缺少地格 {tile}。"));
    }
    if !site.machine_allowed {
        ui.colored_label(WARN, "此地点不满足设备的建造条件。");
    }
    if site.missing_tile.is_some() || !site.machine_allowed {
        ui.weak(if site.ignore_surface_conditions {
            "自动规划已放宽地表条件。"
        } else {
            "手工可试算，自动规划不会在此新增这个工作点。"
        });
    }
    if site.heating_watts > 0. {
        ui.label(format!("每台已计入供暖 {} W", site.heating_watts));
    }
    ui.collapsing("候选工艺 · 每台流量", |ui| {
        ui.weak("工作点净流量");
        for (port, rate) in rated.flows.iter().flatten() {
            ui.label(format!(
                "{}  {rate:+} {}",
                resource_name(Some(store), port),
                unit(&port.flow)
            ));
        }
        for (port, input, output) in &rated.returns {
            let unit = unit(&port.flow);
            ui.label(format!(
                "{}  输入 {} {unit} · 返还 {output} {unit}",
                resource_name(Some(store), port),
                -input
            ));
        }
    });
}
