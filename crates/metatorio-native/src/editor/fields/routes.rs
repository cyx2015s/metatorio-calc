//! Both cargo directions name the planet end of a route. A local
//! production row can also be on a space platform. These are direct
//! commands, guarded by the same row version as the prototype picker.
use super::{AppMessage, ComboBox, MechanicAction, PrototypeStore, Row, Scope, Ui, WARN};
use metatorio_core::{LaunchChoice, Location};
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

pub(in crate::editor) fn choose_location(
    ui: &mut Ui,
    store: &PrototypeStore,
    location: &Location,
    allow_space: bool,
) -> Option<Location> {
    ComboBox::from_id_salt("location")
        .width(ui.available_width())
        .truncate()
        .selected_text(format!("地点 · {location}"))
        .show_ui(ui, |ui| {
            let mut planet = None;
            if allow_space
                && ui
                    .selectable_label(location == &Location::space(), "太空")
                    .clicked()
            {
                planet = Some(Location::space());
            }
            for p in store.group(PrototypeGroup::Planet) {
                let active =
                    location.site().is_none() && location.planet_name() == Some(p.name.as_str());
                if ui.selectable_label(active, &p.name).clicked() {
                    planet = Some(Location::planet(p.name.clone()));
                }
            }
            planet
        })
        .inner
        .flatten()
}

pub(super) fn show(
    ui: &mut Ui,
    store: &PrototypeStore,
    scope: Scope,
    row: Row<'_>,
) -> Option<AppMessage> {
    if let (AnalysisScope::Universe(universe), Some(location)) = (scope.target, row.location) {
        let choice = choose_location(ui, store, location, row.local().is_some());
        if let Some(chosen) = choice.filter(|v| v != location) {
            return Some(AppMessage::edit(
                scope.project,
                universe,
                metatorio_runtime::ScopeAction::SetMechanicLocation {
                    mechanic: row.id,
                    location: chosen,
                },
            ));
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
