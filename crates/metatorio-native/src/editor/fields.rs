//! Local drafts survive redraws and failed validations. No view can hold
//! a mutable reference into the document or apply a stale draft.
use super::{ACCENT, WARN};
use crate::project::{Content, Row, RowText, Rows, Scope};
use egui::{ComboBox, RichText, TextEdit, Ui};
use metatorio_core::{IdWithQuality, mechanic::MechanicComponents};
use metatorio_data::store::PrototypeStore;
use metatorio_runtime::{
    AppMessage, EditGuard, MechanicAction, MechanicId, ModuleAction, TemperatureEdit,
    validate::module_options,
};

mod fuel;
mod production;
use fuel::FuelDraft;

struct Temperature {
    kind: TemperatureEdit,
    original: String,
    text: String,
}

impl Temperature {
    fn new(kind: TemperatureEdit) -> Self {
        use TemperatureEdit::*;
        let original = match kind {
            Input(n) | Output(n) | Fuel(n) => n.map(|n| n.to_string()),
            Heat(n) => n.map(|n| n.to_string()),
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
            Input(_) => "输入温度",
            Output(_) => "输出温度",
            Heat(_) => "热源温度",
            Fuel(_) => "燃料温度",
        }
    }

    fn parse(&self) -> Result<TemperatureEdit, &'static str> {
        use TemperatureEdit::*;
        let s = self.text.trim();
        let integer = || {
            (!s.is_empty())
                .then(|| s.parse::<i32>())
                .transpose()
                .map_err(|_| "流体温度需要整数")
        };
        Ok(match self.kind {
            Input(_) => Input(integer()?),
            Output(_) => Output(integer()?),
            Fuel(_) => Fuel(integer()?),
            Heat(_) => Heat(if s.is_empty() {
                None
            } else {
                Some(
                    s.parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .ok_or("热源温度需要有限数值")?,
                )
            }),
        })
    }
}

// A minimal catalogue may omit qualities altogether. Both editors still
// need the default quality when creating a new item reference.
fn editor_qualities(store: Option<&PrototypeStore>) -> Vec<String> {
    match store.map_or(&[][..], |s| s.quality_order()) {
        [] => vec![metatorio_core::NORMAL_QUALITY.to_owned()],
        names => names.to_vec(),
    }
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
        ComboBox::from_id_salt("module")
            .width(ui.available_width())
            .truncate()
            .selected_text(self.chosen.as_ref().map_or("空槽", |m| m.id.as_str()))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.chosen, None, "空槽");
                for name in &self.choices {
                    let quality = self
                        .chosen
                        .as_ref()
                        .map_or_else(|| self.qualities[0].as_str(), |m| m.quality.as_str())
                        .to_string();
                    ui.selectable_value(
                        &mut self.chosen,
                        Some(IdWithQuality::new(name, quality)),
                        name,
                    );
                }
            });
        if self.capacity == 0 {
            if let Some(module) = &self.chosen {
                ui.weak(format!("品质 {}", module.quality));
            }
        } else if let Some(module) = &mut self.chosen {
            ComboBox::from_id_salt("quality")
                .width(ui.available_width())
                .selected_text(&module.quality)
                .show_ui(ui, |ui| {
                    for q in &self.qualities {
                        ui.selectable_value(&mut module.quality, q.clone(), q);
                    }
                });
        }
        let available = self.chosen.as_ref().is_none_or(|v| {
            self.index < self.capacity
                && self.choices.contains(&v.id)
                && self.qualities.contains(&v.quality)
        });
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
    fields: Vec<Temperature>,
    heat_min: Option<f64>,
    slots: Option<Slots>,
    fuel: Option<FuelDraft>,
    picker: Option<production::Picker>,
    title: String,
    detail: String,
}

impl Draft {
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
        if let Content::Local(m) = row.content {
            // One editable row, only when selected or changed. Use exactly
            // the same capability check as the reducer, including fuel mode.
            let supported = m.temperature_fields(store);
            if let Some(v) = supported.input {
                fields.push(Temperature::new(TemperatureEdit::Input(*v)))
            }
            if let Some(v) = supported.output {
                fields.push(Temperature::new(TemperatureEdit::Output(*v)))
            }
            if let Some(v) = supported.fuel {
                fields.push(Temperature::new(TemperatureEdit::Fuel(*v)))
            }
            if let Some((v, min)) = supported.heat {
                heat_min = Some(min);
                fields.push(Temperature::new(TemperatureEdit::Heat(*v)));
            }
            slots = Slots::read(store, m);
            fuel = FuelDraft::read(store, m, supported.fuel.is_some());
        }
        Self {
            scope,
            id: row.id,
            base,
            fields,
            picker: None,
            slots,
            fuel,
            heat_min,
            title: row.title().to_owned(),
            detail: row.detail(),
        }
    }

    pub fn dirty(&self) -> bool {
        self.picker.is_some()
            || self.fields.iter().any(|f| f.original != f.text)
            || self.slots.as_ref().is_some_and(Slots::changed)
            || self.fuel.as_ref().is_some_and(FuelDraft::changed)
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        source: Option<(&PrototypeStore, Rows<'_>, MechanicComponents<'_>)>,
    ) -> Option<AppMessage> {
        let mut action = None;
        ui.colored_label(ACCENT, RichText::new(&self.title).strong().size(17.));
        ui.weak(&self.detail);
        if let Some(picker) = &mut self.picker {
            let (store, rows, row) = source?;
            return picker
                .show(ui, store, rows, self.id, row)
                .map(|edit| self.scope.edit(self.id, edit));
        }
        if let Some((store, _, row)) =
            source.filter(|(_, _, m)| m.recipe.is_some() || m.resource.is_some())
        {
            self.picker = ui
                .add_enabled_ui(!self.dirty(), |ui| production::Picker::open(ui, store, row))
                .inner;
            if self.picker.is_some() {
                ui.ctx().request_repaint();
                return None;
            }
        } else if self.fields.is_empty() && self.slots.is_none() && self.fuel.is_none() {
            ui.label("此行没有可用的温度、燃料或插件设置。");
        }
        if !self.fields.is_empty() {
            ui.add_space(5.);
            ui.weak("单位为 °C，留空恢复默认。");
        }
        let pending = self.fields.iter().position(|f| f.text != f.original);
        let module_pending = self.slots.as_ref().is_some_and(Slots::changed);
        let fuel_pending = self.fuel.as_ref().is_some_and(FuelDraft::changed);
        let busy = module_pending || fuel_pending;
        for (i, field) in self.fields.iter_mut().enumerate() {
            ui.add_enabled_ui(!busy && pending.is_none_or(|j| i == j), |ui| {
                ui.horizontal(|ui| {
                    ui.label(field.label());
                    let input = ui.add(
                        TextEdit::singleline(&mut field.text)
                            .id_salt(i)
                            .hint_text("默认")
                            .desired_width(86.),
                    );
                    let active = field.text != field.original;
                    // Disabling a field can also surrender focus. A key sent
                    // to the modal or a newer row must not apply this draft.
                    let enter = input.enabled()
                        && input.lost_focus()
                        && ui.memory(|m| m.allows_interaction(input.layer_id))
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let edit = field.parse();
                    let clicked = ui
                        .add_enabled(active && edit.is_ok(), egui::Button::new("应用"))
                        .clicked();
                    if active
                        && (clicked || enter)
                        && let Ok(value) = edit
                    {
                        action = Some(MechanicAction::SetTemperature(value));
                    }
                });
                if let Err(e) = field.parse() {
                    ui.colored_label(WARN, e);
                }
                if let TemperatureEdit::Heat(_) = field.kind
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
        action.map(|a| self.scope.edit(self.id, a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{Mechanic, RecipeMechanic};
    use serde_json::json;

    #[test]
    fn module_picker_offers_normal_when_a_minimal_dump_has_no_qualities() {
        let row = Mechanic::Recipe(RecipeMechanic {
            recipe: "plain".into(),
            machine: "free".into(),
            ..Default::default()
        });
        let mut raw = json!({
            "item":{"part":{}},
            "module":{"gain":{"category":"boost","effect":{"speed":1.0}}},
            "recipe":{"plain":{"results":[{"type":"item","name":"part","amount":1}],"energy_required":1}},
            "assembling-machine":{"free":{"crafting_categories":["crafting"],"crafting_speed":1,
                "module_slots":1,"energy_source":{"type":"void"}}}
        });
        let store = PrototypeStore::load(&raw).unwrap();
        assert!(store.quality_order().is_empty());
        let slots = Slots::read(Some(&store), row.components()).unwrap();
        assert_eq!(slots.capacity, 1);
        assert_eq!(slots.choices, ["gain"]);
        assert_eq!(slots.qualities, ["normal"]);

        raw["quality"] = json!({"normal":{"level":0,"next":"rare"},"rare":{"level":1}});
        let store = PrototypeStore::load(&raw).unwrap();
        let slots = Slots::read(Some(&store), row.components()).unwrap();
        assert_eq!(slots.qualities, ["normal", "rare"]);
    }
}
