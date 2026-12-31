//! Local drafts survive redraws and failed validations. No view can hold
//! a mutable reference into the document or apply a stale draft.
use super::{ACCENT, WARN};
use crate::project::{Content, Row, RowText, Rows, Scope};
use egui::{ComboBox, RichText, TextEdit, Ui};
use metatorio_core::{IdWithQuality, Temperature, mechanic::MechanicComponents};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppMessage, EditGuard, MechanicAction, MechanicId, ModuleAction, TemperatureEdit,
    validate::module_options,
};

mod beacons;
mod fuel;
pub(super) mod production;
pub(super) mod routes;
use fuel::FuelDraft;

enum Number {
    Temperature(TemperatureEdit),
    Neighbours(Option<u8>),
    Tower(beacons::Amount),
}

struct NumberField {
    kind: Number,
    original: String,
    text: String,
}

impl NumberField {
    fn new(kind: Number) -> Self {
        use TemperatureEdit::*;
        let original = match kind {
            Number::Temperature(Input(n) | Output(n) | Fuel(n)) => n.map(|n| n.to_string()),
            Number::Temperature(Heat(n)) => n.map(|n| n.to_string()),
            Number::Neighbours(n) => n.map(|n| n.to_string()),
            Number::Tower(n) => Some(n.original()),
        }
        .unwrap_or_default();
        Self {
            kind,
            text: original.clone(),
            original,
        }
    }

    fn label(&self) -> &'static str {
        use TemperatureEdit::*;
        match self.kind {
            Number::Temperature(Input(_)) => "输入温度",
            Number::Temperature(Output(_)) => "输出温度",
            Number::Temperature(Heat(_)) => "热源温度",
            Number::Temperature(Fuel(_)) => "燃料温度",
            Number::Neighbours(_) => "相邻数量",
            Number::Tower(n) => n.label(),
        }
    }

    fn parse(&self) -> Result<MechanicAction, &'static str> {
        use TemperatureEdit::*;
        let s = self.text.trim();
        let kind = match self.kind {
            Number::Tower(n) => return n.parse(s).map(MechanicAction::Module),
            Number::Neighbours(_) => {
                let n = (!s.is_empty())
                    .then(|| s.parse::<u8>())
                    .transpose()
                    .map_err(|_| "请输入 0 到 255 的整数，或留空继承项目估计。")?;
                return Ok(MechanicAction::SetNeighbours(n));
            }
            Number::Temperature(kind) => kind,
        };
        let value = (!s.is_empty())
            .then(|| s.parse::<Temperature>())
            .transpose()
            .map_err(|_| "请输入可表示的有限温度，或留空恢复默认。")?;
        Ok(MechanicAction::SetTemperature(match kind {
            Input(_) => Input(value),
            Output(_) => Output(value),
            Fuel(_) => Fuel(value),
            Heat(_) => Heat(value.map(Temperature::degrees)),
        }))
    }

    fn show(&mut self, ui: &mut Ui, id: usize) -> Option<MechanicAction> {
        let result = ui
            .horizontal(|ui| {
                ui.label(self.label());
                let hint = if matches!(self.kind, Number::Tower(_)) {
                    "必填"
                } else {
                    "默认"
                };
                let input = ui.add(
                    TextEdit::singleline(&mut self.text)
                        .id_salt(id)
                        .hint_text(hint)
                        .desired_width(86.),
                );
                let active = self.text != self.original;
                // Disabling a field can also surrender focus. A key sent to
                // the modal or a newer row must not apply this draft.
                let enter = input.enabled()
                    && input.lost_focus()
                    && ui.memory(|m| m.allows_interaction(input.layer_id))
                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let edit = self.parse();
                let clicked = ui
                    .add_enabled(active && edit.is_ok(), egui::Button::new("应用"))
                    .clicked();
                edit.map(|value| (active && (clicked || enter)).then_some(value))
            })
            .inner;
        match result {
            Ok(action) => action,
            Err(e) => {
                ui.colored_label(WARN, e);
                None
            }
        }
    }
}

// A minimal catalogue may omit qualities altogether. Both editors still
// need the default quality when creating a new item reference.
pub(super) fn editor_qualities(store: Option<&PrototypeStore>) -> Vec<String> {
    match store.map_or(&[][..], |s| s.quality_order()) {
        [] => vec![metatorio_core::NORMAL_QUALITY.to_owned()],
        names => names.to_vec(),
    }
}

// An empty slot has no meaningful grade. Once a name is bound, keep its
// grade across name changes. A retired grade needs an explicit repair.
fn reference_quality<'a>(current: Option<&'a IdWithQuality>, qualities: &'a [String]) -> &'a str {
    if let Some(value) = current.filter(|v| !v.id.is_empty()) {
        &value.quality
    } else {
        qualities
            .first()
            .map_or(metatorio_core::NORMAL_QUALITY, String::as_str)
    }
}

// Both machine slots and tower module groups use the recipient's allowed
// names. Tower bodies have a different contract: a list of complete pairs.
fn module_choice(
    ui: &mut Ui,
    chosen: &mut Option<IdWithQuality>,
    choices: &[String],
    qualities: &[String],
    removable: bool,
) -> bool {
    ComboBox::from_id_salt("module")
        .width(ui.available_width())
        .truncate()
        .selected_text(
            chosen
                .as_ref()
                .map_or(if removable { "空槽" } else { "选择插件" }, |m| &m.id),
        )
        .show_ui(ui, |ui| {
            if removable {
                ui.selectable_value(chosen, None, "空槽");
            }
            for name in choices {
                if ui
                    .selectable_label(chosen.as_ref().is_some_and(|v| v.id == *name), name)
                    .clicked()
                {
                    let quality = reference_quality(chosen.as_ref(), qualities);
                    *chosen = Some(IdWithQuality::new(name, quality));
                }
            }
        });
    let Some(module) = chosen else {
        return removable;
    };
    if choices.is_empty() {
        ui.weak(format!("品质 {}", module.quality));
    } else {
        ComboBox::from_id_salt("quality")
            .width(ui.available_width())
            .selected_text(&module.quality)
            .show_ui(ui, |ui| {
                for q in qualities {
                    ui.selectable_value(&mut module.quality, q.clone(), q);
                }
            });
    }
    choices.contains(&module.id) && qualities.contains(&module.quality)
}

struct Slots {
    installed: Vec<IdWithQuality>,
    capacity: usize,
    index: usize,
    choices: Vec<String>,
    qualities: Vec<String>,
    chosen: Option<IdWithQuality>,
}

impl Slots {
    fn read(store: Option<&PrototypeStore>, m: MechanicComponents<'_>) -> Option<Self> {
        let installed = m.modules?.modules.clone();
        // Removing a saved module only needs its position. Installing a
        // replacement requires a known recipient in a loaded catalogue.
        let options = store.and_then(|s| module_options(s, m, None).ok().flatten());
        let capacity = options.as_ref().map_or(0, |options| options.slots);
        if capacity == 0 && installed.is_empty() {
            return None;
        }
        let choices = options.map_or_else(Vec::new, |o| o.names);
        Some(Self {
            capacity,
            index: 0,
            choices,
            qualities: editor_qualities(store),
            chosen: installed.first().cloned(),
            installed,
        })
    }

    fn changed(&self) -> bool {
        self.chosen.as_ref() != self.installed.get(self.index)
    }

    fn show(&mut self, ui: &mut Ui) -> Option<MechanicAction> {
        ui.separator();
        if self.capacity == 0 {
            ui.strong(format!("已装插件   {} · 仅可移除", self.installed.len()));
        } else {
            ui.strong(format!(
                "插件   {} / {}",
                self.installed.len(),
                self.capacity
            ));
        }
        ui.horizontal_wrapped(|ui| {
            if self.changed() {
                ui.disable();
            }
            // The next empty slot is editable. Adding it never implicitly
            // fills another slot or erases a later module.
            for i in 0..(self.installed.len() + usize::from(self.installed.len() < self.capacity)) {
                if ui
                    .selectable_label(self.index == i, (i + 1).to_string())
                    .clicked()
                    && self.index != i
                {
                    self.index = i;
                    self.chosen = self.installed.get(i).cloned();
                }
            }
        });
        let available = module_choice(ui, &mut self.chosen, &self.choices, &self.qualities, true)
            && (self.chosen.is_none() || self.index < self.capacity);
        if !available && self.capacity > 0 {
            ui.colored_label(WARN, "当前原型不支持此插件、槽位或品质。");
        }
        if ui
            .add_enabled(self.changed() && available, egui::Button::new("应用插件"))
            .clicked()
        {
            let edit = ModuleAction::SetModuleSlot {
                slot: self.index,
                module: self.chosen.clone(),
            };
            return Some(MechanicAction::Module(edit));
        }
        None
    }
}

pub(super) struct Draft {
    pub scope: Scope,
    pub id: MechanicId,
    pub base: EditGuard,
    fields: Vec<NumberField>,
    heat_min: Option<f64>,
    sites: routes::Sites,
    slots: Option<Slots>,
    fuel: Option<FuelDraft>,
    picker: Option<production::Picker>,
    tower: Option<beacons::Edit>,
    offline_towers: Vec<metatorio_core::BeaconConfig>,
    title: String,
    detail: String,
}

impl Draft {
    pub(super) fn browsing_processes(&self) -> bool {
        self.picker
            .as_ref()
            .is_some_and(production::Picker::browsing_processes)
    }

    pub fn current(&self, view: &crate::project::View, index: usize) -> bool {
        view.current_row(&self.base, self.scope, self.id, index)
    }

    pub fn read(
        scope: Scope,
        row: Row<'_>,
        base: EditGuard,
        store: Option<&PrototypeStore>,
    ) -> Self {
        let mut fields = Vec::new();
        let mut heat_min = None;
        let mut slots = None;
        let mut fuel = None;
        let mut offline_towers = Vec::new();
        if let Content::Local(m) = row.content {
            // One editable row, only when selected or changed. Use exactly
            // the same capability check as the reducer, including fuel mode.
            let supported = m.temperature_fields(store);
            let mut temperature = |edit| fields.push(NumberField::new(Number::Temperature(edit)));
            if let Some(v) = supported.input {
                temperature(TemperatureEdit::Input(*v));
            }
            if let Some(v) = supported.output {
                temperature(TemperatureEdit::Output(*v));
            }
            if let Some(v) = supported.fuel {
                temperature(TemperatureEdit::Fuel(*v));
            }
            if let Some((v, min)) = supported.heat {
                heat_min = Some(min);
                temperature(TemperatureEdit::Heat(*v));
            }
            if let Some(n) = m.neighbours {
                fields.push(NumberField::new(Number::Neighbours(*n)));
            }
            slots = Slots::read(store, m);
            if store.is_none()
                && let Some(config) = m.modules
            {
                offline_towers = config.beacons.clone();
            }
            fuel = FuelDraft::read(store, m, supported.fuel.is_some());
        }
        Self {
            scope,
            id: row.id,
            base,
            fields,
            sites: routes::Sites::default(),
            picker: None,
            tower: None,
            offline_towers,
            slots,
            fuel,
            heat_min,
            title: row.title().to_owned(),
            detail: row.detail(store),
        }
    }

    pub fn dirty(&self) -> bool {
        self.picker.is_some()
            || self.tower.is_some()
            || self.fields.iter().any(|f| f.original != f.text)
            || self.slots.as_ref().is_some_and(Slots::changed)
            || self.fuel.as_ref().is_some_and(FuelDraft::changed)
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        source: Option<(&PrototypeStore, Rows<'_>, Row<'_>)>,
        labels: Option<&metatorio_shell::app::CatalogLabels>,
    ) -> Option<AppMessage> {
        let mut action = None;
        ui.colored_label(ACCENT, RichText::new(&self.title).strong().size(17.));
        ui.weak(&self.detail);
        if let Some(edit) = &mut self.tower {
            // The dialog was populated from one guarded catalogue. A
            // missing source here means the draft has since gone stale.
            source?;
            return edit.show(ui).map(|op| self.scope.edit(self.id, op));
        }
        if let Some(picker) = &mut self.picker {
            let (store, rows, row) = source?;
            return picker
                .show(ui, store, rows, row, labels)
                .map(|edit| self.scope.edit(self.id, edit));
        }
        if let Some((store, rows, row)) = source {
            if let Some(message) = ui
                .add_enabled_ui(!self.dirty(), |ui| {
                    routes::show(ui, store, self.scope, rows, row, &mut self.sites)
                })
                .inner
            {
                return Some(message);
            }
            self.picker = ui
                .add_enabled_ui(!self.dirty(), |ui| production::Picker::open(ui, store, row))
                .inner;
            if self.picker.is_some() {
                ui.ctx().request_repaint();
                return None;
            }
        } else if self.fields.is_empty()
            && self.slots.is_none()
            && self.fuel.is_none()
            && self.offline_towers.is_empty()
        {
            ui.label("当前没有可用的游戏数据。");
        }
        if !self.fields.is_empty() {
            ui.add_space(5.);
            if self
                .fields
                .iter()
                .any(|f| matches!(f.kind, Number::Temperature(_)))
            {
                ui.weak("温度单位为 °C，留空恢复默认。");
                if let Some((store, _, row)) = source
                    && let Some(local) = row.local()
                {
                    match local.working_window(store) {
                        Ok(Some(window)) => {
                            let [lo, hi] = window.grades;
                            let default = window
                                .default_input
                                .map_or_else(|| "全温区".to_owned(), |t| format!("{t} °C"));
                            let fixed = window
                                .separate
                                .map(|t| format!(" · 固定出口 {t} °C"))
                                .unwrap_or_default();
                            ui.weak(format!("入口 {lo}–{hi} °C · 默认 {default}{fixed}"));
                        }
                        Err(e) => {
                            ui.weak(e.reason);
                        }
                        Ok(None) => {}
                    }
                }
            }
        }
        let pending = self.fields.iter().position(|f| f.text != f.original);
        let module_pending = self.slots.as_ref().is_some_and(Slots::changed);
        let fuel_pending = self.fuel.as_ref().is_some_and(FuelDraft::changed);
        let busy = module_pending || fuel_pending;
        for (i, field) in self.fields.iter_mut().enumerate() {
            ui.add_enabled_ui(!busy && pending.is_none_or(|j| i == j), |ui| {
                if let Some(op) = field.show(ui, i) {
                    action = Some(op);
                }
                if let Number::Neighbours(_) = field.kind {
                    ui.weak("相邻数量留空时继承项目估计。");
                }
                if let Number::Temperature(TemperatureEdit::Heat(_)) = field.kind
                    && let Some(min) = self.heat_min
                {
                    ui.weak(format!("运行温度需高于 {min} °C。"));
                }
            });
        }
        if let Some(fuel) = &mut self.fuel {
            ui.add_enabled_ui(!module_pending && pending.is_none(), |ui| {
                if let Some(op) = fuel.show(ui) {
                    action = Some(op);
                }
            });
        }
        if let Some(slots) = &mut self.slots {
            ui.add_enabled_ui(!fuel_pending && pending.is_none(), |ui| {
                if let Some(op) = slots.show(ui) {
                    action = Some(op);
                }
            });
        }
        let local = source.and_then(|(store, _, row)| Some((store, row.local()?)));
        let enabled = !self.dirty() && action.is_none();
        ui.add_enabled_ui(enabled, |ui| {
            if let Some(op) = beacons::show(ui, local, &self.offline_towers, &mut self.tower) {
                action = Some(MechanicAction::Module(op));
            }
        });
        action.map(|a| self.scope.edit(self.id, a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::RecipeMechanic;
    use serde_json::json;

    #[test]
    fn module_picker_offers_normal_when_a_minimal_dump_has_no_qualities() {
        let recipe = RecipeMechanic {
            recipe: "plain".into(),
            machine: "free".into(),
            ..Default::default()
        };
        let row = MechanicComponents::recipe(&recipe);
        let mut raw = json!({
            "item":{"part":{}},
            "module":{"gain":{"category":"boost","effect":{"speed":1.0}}},
            "recipe":{"plain":{"results":[{"type":"item","name":"part","amount":1}],"energy_required":1}},
            "assembling-machine":{"free":{"crafting_categories":["crafting"],"crafting_speed":1,
                "module_slots":1,"allowed_effects":["speed"],"energy_source":{"type":"void"}}}
        });
        let store = PrototypeStore::load(&raw).unwrap();
        assert!(store.quality_order().is_empty());
        let slots = Slots::read(Some(&store), row).unwrap();
        assert_eq!(slots.capacity, 1);
        assert_eq!(slots.choices, ["gain"]);
        assert_eq!(slots.qualities, ["normal"]);

        raw["quality"] = json!({"normal":{"level":0,"next":"rare"},"rare":{"level":1}});
        let store = PrototypeStore::load(&raw).unwrap();
        let slots = Slots::read(Some(&store), row).unwrap();
        assert_eq!(slots.qualities, ["normal", "rare"]);
    }
}
