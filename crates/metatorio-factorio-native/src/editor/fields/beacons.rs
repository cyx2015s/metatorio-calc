//! One guarded draft for the selected tower or module group. Even very
//! large installations have one counter per group, never one row per slot.
use super::{Number, NumberField, WARN, editor_qualities, module_choice};
use crate::editor::catalog::show_results;
use egui::Ui;
use metatorio_core::{BeaconConfig, IdWithQuality, mechanic::MechanicComponents};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::{MechanicAction, ModuleAction as Action};
use metatorio_factorio_project::validate::{ModuleOptions, beacon_options, module_options};

#[derive(Clone, Copy)]
pub(super) enum Amount {
    Towers(usize, usize),
    Share(usize, f64),
    Modules(usize, usize, usize),
}

impl Amount {
    pub(super) fn original(self) -> String {
        match self {
            Self::Towers(_, n) | Self::Modules(_, _, n) => n.to_string(),
            Self::Share(_, share) => share.to_string(),
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Towers(..) => "插件塔座数",
            Self::Share(..) => "共享比例",
            Self::Modules(..) => "插件总数",
        }
    }

    pub(super) fn parse(self, text: &str) -> Result<Action, &'static str> {
        Ok(match self {
            Self::Towers(beacon, _) => Action::SetBeaconCount {
                beacon,
                count: text
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("座数应为正整数")?,
            },
            Self::Share(beacon, _) => Action::SetBeaconShare {
                beacon,
                share: text
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite() && *n > 0.)
                    .ok_or("共享比例应为正的有限数值")?,
            },
            Self::Modules(beacon, module, _) => Action::SetBeaconModuleCount {
                beacon,
                module,
                count: text.parse().map_err(|_| "插件总数应为非负整数")?,
            },
        })
    }
}

struct Pairs {
    beacon: Option<usize>,
    current: Option<IdWithQuality>,
    choices: Vec<IdWithQuality>,
    search: String,
    matches: Vec<usize>,
}

impl Pairs {
    fn action(&self, index: usize) -> Option<Action> {
        let value = self.choices.get(index)?;
        if self.current.as_ref() == Some(value) {
            return None;
        }
        Some(match self.beacon {
            Some(beacon) => Action::SetBeacon {
                beacon,
                value: value.clone(),
            },
            None => Action::AddBeacon {
                beacon: value.clone(),
            },
        })
    }

    fn show(&mut self, ui: &mut Ui) -> Option<Action> {
        if self.choices.is_empty() {
            ui.weak("当前配置没有可选的插件塔。");
            return None;
        }
        let changed = ui
            .add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("搜索插件塔或品质")
                    .desired_width(ui.available_width()),
            )
            .changed();
        if changed {
            let search = self.search.trim().to_lowercase();
            self.matches.clear();
            self.matches
                .extend(self.choices.iter().enumerate().filter_map(|(i, value)| {
                    (value.id.to_lowercase().contains(&search)
                        || value.quality.to_lowercase().contains(&search))
                    .then_some(i)
                }));
        }
        let mut action = None;
        let verb = if self.beacon.is_some() {
            "换为"
        } else {
            "添加"
        };
        show_results(ui, &self.matches, changed, |ui, index| {
            let value = &self.choices[index];
            let text = format!("{verb} {} · {}", value.id, value.quality);
            let current = Some(value) == self.current.as_ref();
            ui.add_enabled_ui(!current, |ui| {
                let button = egui::Button::new(&text).selected(current).truncate();
                if ui
                    .add_sized([ui.available_width(), 25.], button)
                    .on_hover_text(&text)
                    .clicked()
                {
                    action = self.action(index);
                }
            });
        });
        action
    }
}

struct Module {
    beacon: usize,
    module: Option<usize>,
    original: Option<IdWithQuality>,
    chosen: Option<IdWithQuality>,
    options: ModuleOptions,
    qualities: Vec<String>,
}

impl Module {
    fn action(&self) -> Option<Action> {
        let value = self.chosen.as_ref()?;
        if self.original.as_ref() == Some(value) {
            return None;
        }
        Some(match self.module {
            Some(module) => Action::SetBeaconModule {
                beacon: self.beacon,
                module,
                value: value.clone(),
            },
            None => Action::AddBeaconModule {
                beacon: self.beacon,
                module: value.clone(),
            },
        })
    }

    fn show(&mut self, ui: &mut Ui) -> Option<Action> {
        ui.weak(format!(
            "塔组已用槽位 {} / {}",
            self.options.used, self.options.slots
        ));
        if self.options.names.is_empty() {
            ui.weak("当前配置没有可选的塔内插件。");
            return None;
        }
        let valid = module_choice(
            ui,
            &mut self.chosen,
            &self.options.names,
            &self.qualities,
            false,
        );
        let caption = if self.module.is_none() {
            ui.weak("添加后请设置这组塔的插件总数，初始为 0。");
            "添加塔内插件"
        } else {
            "更换塔内插件"
        };
        if ui
            .add_enabled(
                valid && self.chosen != self.original,
                egui::Button::new(caption),
            )
            .clicked()
        {
            return self.action();
        }
        None
    }
}

enum Field {
    Amount(NumberField),
    Tower(Pairs),
    Module(Module),
    Unavailable(String),
}

pub(super) struct Edit {
    title: String,
    field: Field,
}

impl Edit {
    fn tower(store: &PrototypeStore, row: MechanicComponents<'_>, beacon: Option<usize>) -> Self {
        let current = beacon
            .and_then(|i| row.modules?.beacons.get(i))
            .map(|b| b.beacon.clone());
        let title = match &current {
            Some(v) => format!("更换插件塔 {} · {}", v.id, v.quality),
            None => "添加插件塔".into(),
        };
        let field = match beacon_options(store, row, beacon) {
            Ok(choices) => Field::Tower(Pairs {
                beacon,
                current,
                matches: (0..choices.len()).collect(),
                choices,
                search: String::new(),
            }),
            Err(error) => Field::Unavailable(error.to_string()),
        };
        Self { title, field }
    }

    fn module(
        store: &PrototypeStore,
        row: MechanicComponents<'_>,
        beacon: usize,
        module: Option<usize>,
    ) -> Self {
        let original = module
            .and_then(|i| row.modules?.beacons.get(beacon)?.modules.get(i))
            .map(|(m, _)| m.clone());
        let field = match module_options(store, row, Some(beacon)) {
            Ok(Some(options)) => Field::Module(Module {
                beacon,
                module,
                chosen: original.clone(),
                original,
                options,
                qualities: editor_qualities(Some(store)),
            }),
            Ok(None) => Field::Unavailable("当前塔组没有可用的插件配置。".into()),
            Err(error) => Field::Unavailable(error.to_string()),
        };
        Self {
            title: format!("第 {} 组塔内插件", beacon + 1),
            field,
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui) -> Option<MechanicAction> {
        ui.separator();
        ui.strong(&self.title);
        match &mut self.field {
            Field::Amount(input) => {
                return ui.push_id("tower-amount", |ui| input.show(ui, 0)).inner;
            }
            Field::Tower(pairs) => pairs.show(ui),
            Field::Module(module) => module.show(ui),
            Field::Unavailable(reason) => {
                ui.colored_label(WARN, reason.as_str());
                None
            }
        }
        .map(MechanicAction::Module)
    }
}

fn number(ui: &mut Ui, draft: &mut Option<Edit>, name: &IdWithQuality, amount: Amount) {
    if ui
        .button(format!("{} {}", amount.label(), amount.original()))
        .clicked()
    {
        *draft = Some(Edit {
            title: format!("{} · {}", name.id, name.quality),
            field: Field::Amount(NumberField::new(Number::Tower(amount))),
        });
    }
}

pub(super) fn show(
    ui: &mut Ui,
    source: Option<(&PrototypeStore, MechanicComponents<'_>)>,
    offline: &[BeaconConfig],
    draft: &mut Option<Edit>,
) -> Option<Action> {
    let towers = match source {
        Some((_, row)) => &row.modules?.beacons[..],
        None if offline.is_empty() => return None,
        None => offline,
    };
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.strong(format!("插件塔 · {} 组", towers.len()));
        if let Some((store, row)) = source {
            if ui.button("添加插件塔").clicked() {
                *draft = Some(Edit::tower(store, row, None));
            }
        } else {
            ui.weak("目录不可用，仅可移除。");
        }
    });
    let mut action = None;
    for (beacon, tower) in towers.iter().enumerate() {
        ui.group(|ui| {
            ui.strong(format!(
                "{}. {} · {}",
                beacon + 1,
                tower.beacon.id,
                tower.beacon.quality
            ));
            ui.horizontal_wrapped(|ui| {
                if let Some((store, row)) = source {
                    number(
                        ui,
                        draft,
                        &tower.beacon,
                        Amount::Towers(beacon, tower.count),
                    );
                    number(ui, draft, &tower.beacon, Amount::Share(beacon, tower.share));
                    if ui.button("更换塔").clicked() {
                        *draft = Some(Edit::tower(store, row, Some(beacon)));
                    }
                } else {
                    ui.label(format!("{} 座 · 共享比例 {}", tower.count, tower.share));
                }
                if ui.button("移除塔组").clicked() {
                    action = Some(Action::RemoveBeacon { beacon });
                }
            });
            for (module, (value, count)) in tower.modules.iter().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("{} · {}", value.id, value.quality));
                    if let Some((store, row)) = source {
                        number(ui, draft, value, Amount::Modules(beacon, module, *count));
                        if ui.button("更换插件").clicked() {
                            *draft = Some(Edit::module(store, row, beacon, Some(module)));
                        }
                    } else {
                        ui.label(format!("×{count}"));
                    }
                    if ui.button("移除插件").clicked() {
                        action = Some(Action::RemoveBeaconModule { beacon, module });
                    }
                });
            }
            if let Some((store, row)) = source
                && ui.button("添加塔内插件").clicked()
            {
                *draft = Some(Edit::module(store, row, beacon, None));
            }
        });
    }
    if draft.is_some() {
        ui.ctx().request_repaint();
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::RecipeMechanic;
    use serde_json::json;

    #[test]
    fn tower_amounts_are_compact_and_validate_their_distinct_domains() {
        let towers = Amount::Towers(3, 1);
        let modules = Amount::Modules(3, 7, usize::MAX);
        assert_eq!(modules.original(), usize::MAX.to_string());
        assert_eq!(
            modules.parse("0"),
            Ok(Action::SetBeaconModuleCount {
                beacon: 3,
                module: 7,
                count: 0,
            })
        );
        assert!(towers.parse("0").is_err());
        assert_eq!(
            towers.parse("12"),
            Ok(Action::SetBeaconCount {
                beacon: 3,
                count: 12
            })
        );
        for invalid in ["", "-1", "1.5", "18446744073709551616"] {
            assert!(towers.parse(invalid).is_err());
            assert!(modules.parse(invalid).is_err());
        }
        for invalid in ["0", "-0.5", "inf", "NaN", "1e999", ""] {
            assert!(Amount::Share(3, 1.).parse(invalid).is_err());
        }
    }

    #[test]
    fn tower_modules_use_the_current_group_not_the_machine_or_first_matching_name() {
        let store = PrototypeStore::load(&json!({
            "module":{"gain":{"category":"boost","effect":{"speed":1.0}}},
            "assembling-machine":{"press":{"allowed_effects":["speed"],"allowed_module_categories":["different"]}},
            "beacon":{"wide":{"module_slots":2,"allowed_effects":["speed"],"distribution_effectivity":1}}
        }))
        .unwrap();
        let mut recipe = RecipeMechanic {
            machine: "press".into(),
            ..Default::default()
        };
        let tower = BeaconConfig {
            beacon: "wide".into(),
            count: 1,
            share: 1.,
            modules: vec![("gain".into(), 1)],
        };
        recipe.module_config.beacons = vec![
            tower.clone(),
            BeaconConfig {
                count: 3,
                modules: vec![("gain".into(), 1), ("lost".into(), 2)],
                ..tower
            },
        ];
        let row = MechanicComponents::recipe(&recipe);
        for index in [Some(1), None] {
            let Field::Module(mut group) = Edit::module(&store, row, 1, index).field else {
                panic!("tower should accept speed modules");
            };
            assert_eq!(group.options.names, ["gain"]);
            assert_eq!((group.options.used, group.options.slots), (3, 6));
            assert_eq!(group.qualities, ["normal"]);
            assert_eq!(group.action(), None);
            group.chosen = Some("gain".into());
            assert_eq!(
                group.action(),
                Some(match index {
                    Some(module) => Action::SetBeaconModule {
                        beacon: 1,
                        module,
                        value: "gain".into()
                    },
                    None => Action::AddBeaconModule {
                        beacon: 1,
                        module: "gain".into()
                    },
                })
            );
        }
    }
}
