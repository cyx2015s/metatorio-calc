use super::{
    ComboBox, IdWithQuality, MechanicAction, MechanicComponents, PrototypeStore, Ui, WARN,
};
use metatorio_core::Fuel;
use metatorio_runtime::prototype::{AllowedFuels, allowed_fuels};

pub(super) struct FuelDraft {
    original: Option<Fuel>,
    chosen: Option<Fuel>,
    choices: Option<AllowedFuels>,
    qualities: Vec<String>,
    reads_temperature: bool,
}

impl FuelDraft {
    pub(super) fn read(
        store: Option<&PrototypeStore>,
        m: MechanicComponents<'_>,
        reads_temperature: bool,
    ) -> Option<Self> {
        let original = m.fuel?;
        let choices = store.and_then(|s| allowed_fuels(s, m.kind, &m.machine?.id));
        // An inactive or missing inlet must not hide the saved selection.
        if original.is_none() && choices.is_none() {
            return None;
        }
        let qualities = store.map_or(&[][..], |s| s.quality_order());
        Some(Self {
            original: original.clone(),
            chosen: original.clone(),
            choices,
            qualities: if qualities.is_empty() {
                vec!["normal".to_owned()]
            } else {
                qualities.to_vec()
            },
            reads_temperature,
        })
    }

    pub(super) fn changed(&self) -> bool {
        self.original != self.chosen
    }

    pub(super) fn show(&mut self, ui: &mut Ui) -> Option<MechanicAction> {
        ui.separator();
        let reset = ui
            .horizontal(|ui| {
                ui.strong("燃料");
                self.original.is_some() && !self.changed() && ui.button("恢复自动").clicked()
            })
            .inner;
        if reset {
            return Some(MechanicAction::SetFuel(None));
        }
        let name: &str = match &self.chosen {
            Some(Fuel::Item { item }) => &item.id,
            Some(Fuel::Fluid { fluid, .. }) => fluid,
            None => "自动",
        };
        if let Some(choices) = &self.choices {
            let names = match choices {
                AllowedFuels::Item(names) | AllowedFuels::Fluid(names) => names,
            };
            if names.is_empty() {
                ui.label(name);
                ui.colored_label(WARN, "当前目录没有符合设备要求的燃料。");
            } else {
                let selected = ComboBox::from_id_salt("fuel")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(name)
                    .show_ui(ui, |ui| {
                        for id in names {
                            if ui.selectable_label(name == id, id).clicked() {
                                return Some(id);
                            }
                        }
                        None
                    })
                    .inner
                    .flatten();
                if let Some(id) = selected {
                    self.chosen = Some(match choices {
                        AllowedFuels::Item(_) => {
                            let quality = match &self.chosen {
                                Some(Fuel::Item { item })
                                    if self.qualities.contains(&item.quality) =>
                                {
                                    &item.quality
                                }
                                _ => &self.qualities[0],
                            };
                            Fuel::Item {
                                item: IdWithQuality::new(id, quality),
                            }
                        }
                        AllowedFuels::Fluid(_) => {
                            // Reselecting the original fluid keeps its temperature, even
                            // after trying another option in an uncommitted draft.
                            let temperature = match &self.original {
                                Some(Fuel::Fluid { fluid, temperature }) if fluid == id => {
                                    *temperature
                                }
                                _ => None,
                            };
                            Fuel::Fluid {
                                fluid: id.clone(),
                                temperature,
                            }
                        }
                    });
                }
            }
        } else {
            ui.label(name);
        }
        let available = match (&mut self.chosen, &self.choices) {
            (Some(Fuel::Item { item }), Some(AllowedFuels::Item(names))) => {
                ComboBox::from_id_salt("fuel-quality")
                    .width(ui.available_width())
                    .selected_text(&item.quality)
                    .show_ui(ui, |ui| {
                        for q in &self.qualities {
                            ui.selectable_value(&mut item.quality, q.clone(), q);
                        }
                    });
                names.contains(&item.id) && self.qualities.contains(&item.quality)
            }
            (Some(Fuel::Item { item }), _) => {
                ui.label(&item.quality);
                false
            }
            (Some(Fuel::Fluid { fluid, .. }), Some(AllowedFuels::Fluid(names))) => {
                names.contains(fluid)
            }
            (Some(Fuel::Fluid { .. }), _) => false,
            (None, _) => true,
        };
        if !available {
            ui.colored_label(WARN, "当前设备或目录无法确认这项燃料配置。");
        }
        if let Some(Fuel::Fluid {
            fluid,
            temperature: Some(t),
        }) = &self.chosen
            && !self.reads_temperature
        {
            ui.weak(format!("保留的温度 {t} °C 未用于当前燃料。"));
            if available && ui.button("清除温度").clicked() {
                return Some(MechanicAction::SetFuel(Some(Fuel::Fluid {
                    fluid: fluid.clone(),
                    temperature: None,
                })));
            }
        }
        if self.changed()
            && ui
                .add_enabled(available, egui::Button::new("应用燃料"))
                .clicked()
        {
            return Some(MechanicAction::SetFuel(self.chosen.clone()));
        }
        None
    }
}
