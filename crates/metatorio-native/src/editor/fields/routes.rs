//! A local row has a site. Cargo has a ground site and a platform.
//! Selecting a site changes only this row, never the site's other users.
use super::{
    AppMessage, ComboBox, Content, MechanicAction, PrototypeStore, Row, Rows, Scope, Ui, WARN,
};
use metatorio_core::{LaunchChoice, Location, OrbitalLink};
use metatorio_data::store::PrototypeGroup;
use metatorio_runtime::{
    analysis::AnalysisScope,
    validate::{MechanicOptions, MechanicPicker},
};

fn launch_title(choice: &LaunchChoice) -> &str {
    match choice {
        LaunchChoice::Slots => "按槽位",
        LaunchChoice::Weight => "按重量",
        LaunchChoice::Silo(name) => name,
    }
}

#[derive(Default)]
pub(in crate::editor) struct Sites {
    location_name: String,
    platform_name: String,
    choices: Option<(u64, Vec<Location>)>,
}

impl Sites {
    // Build the menu only when opened. Typing a station name should not
    // scan every production row again on each frame.
    pub(in crate::editor) fn choose(
        &mut self,
        ui: &mut Ui,
        store: &PrototypeStore,
        rows: Rows<'_>,
        location: &Location,
        partner: Option<&Location>,
    ) -> Option<Location> {
        let platform = partner.is_some_and(|other| !other.is_space());
        let (label, name) = if platform {
            ("货运平台", &mut self.platform_name)
        } else {
            ("地点", &mut self.location_name)
        };
        let response = ComboBox::from_id_salt(label)
            .width(ui.available_width())
            .truncate()
            .selected_text(format!("{label} · {location}"))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                let apply = ui
                    .horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(name)
                                .desired_width((ui.available_width() - 90.).max(80.))
                                .hint_text("当前环境中的站点名"),
                        );
                        ui.add_enabled(!name.trim().is_empty(), egui::Button::new("使用站点"))
                            .on_hover_text("在当前环境中使用此站点，仅更改这一行")
                            .clicked()
                    })
                    .inner;
                if apply {
                    return Some(location.clone().named(std::mem::take(name)));
                }
                ui.separator();
                if self
                    .choices
                    .as_ref()
                    .is_none_or(|(v, _)| *v != rows.solve_version())
                {
                    let mut choices = std::collections::BTreeSet::from([Location::space()]);
                    for p in store.group(PrototypeGroup::Planet) {
                        choices.insert(Location::planet(&p.name));
                        choices.insert(Location::orbit(&p.name));
                    }
                    for p in store.group(PrototypeGroup::SpaceLocation) {
                        choices.insert(Location::orbit(&p.name));
                    }
                    if let Some(sites) = rows.universe_sites() {
                        choices.extend(sites.mentioned().filter(|at| at.site().is_some()).cloned());
                    }
                    self.choices = Some((rows.solve_version(), choices.into_iter().collect()));
                }
                let (_, choices) = self.choices.as_ref()?;
                for at in choices {
                    if let Some(other) = partner {
                        let (ground, platform) = if platform { (other, at) } else { (at, other) };
                        if (OrbitalLink { ground, platform }).check().is_err() {
                            continue;
                        }
                    }
                    let text = if at.is_shared_space() {
                        "太空".to_owned()
                    } else {
                        at.to_string()
                    };
                    if ui.selectable_label(at == location, text).clicked() {
                        return Some(at.clone());
                    }
                }
                None
            });
        response
            .response
            .on_hover_text(format!("{label} · {location}"));
        if response.inner.is_none() {
            name.clear();
        }
        let chosen = response.inner.flatten()?;
        ui.memory_mut(|m| m.close_popup());
        (chosen != *location).then_some(chosen)
    }
}

pub(super) fn show(
    ui: &mut Ui,
    store: &PrototypeStore,
    scope: Scope,
    rows: Rows<'_>,
    row: Row<'_>,
    sites: &mut Sites,
) -> Option<AppMessage> {
    if let (AnalysisScope::Universe(universe), Some(location)) = (scope.target, row.location) {
        let platform = match row.content {
            Content::Cargo(_, _, platform) => Some(platform),
            Content::Local(_) => None,
        };
        if let Some(chosen) = sites.choose(ui, store, rows, location, platform) {
            return Some(AppMessage::edit(
                scope.project,
                universe,
                metatorio_runtime::ScopeAction::SetMechanicLocation {
                    mechanic: row.id,
                    location: chosen,
                },
            ));
        }
        if let Some(platform) = platform
            && let Some(chosen) = sites.choose(ui, store, rows, platform, Some(location))
        {
            return Some(scope.edit(row.id, MechanicAction::SetPlatform(chosen)));
        }
    }
    let initial = row.local()?.launch?;
    let choice = ComboBox::from_id_salt("launch")
        .width(ui.available_width())
        .truncate()
        .selected_text(format!("发射 · {}", launch_title(initial)))
        .show_ui(ui, |ui| {
            let mut selected = None;
            for mode in [LaunchChoice::Slots, LaunchChoice::Weight] {
                if ui
                    .selectable_label(initial == &mode, launch_title(&mode))
                    .clicked()
                {
                    selected = Some(mode);
                }
            }
            match MechanicPicker::LaunchSilo.for_content(store, row.content) {
                Ok(Some(MechanicOptions::LaunchSilo { names })) => {
                    for name in names {
                        if ui
                            .selectable_label(initial.silo() == Some(name.as_str()), &name)
                            .clicked()
                        {
                            selected = Some(LaunchChoice::Silo(name));
                        }
                    }
                }
                Err(e) => {
                    ui.colored_label(WARN, e.to_string());
                }
                Ok(_) => {}
            }
            selected
        })
        .inner
        .flatten();
    choice
        .filter(|v| v != initial)
        .map(|chosen| scope.edit(row.id, MechanicAction::SetLaunch(chosen)))
}
