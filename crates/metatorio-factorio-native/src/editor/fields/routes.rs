//! Host placement and an optional peer are edited on the same activity.
//! Selecting a site changes only this row, never the site's other users.
use super::{AppMessage, ComboBox, MechanicAction, PrototypeStore, Row, Rows, Scope, Ui, WARN};
use crate::project::site_name;
use metatorio_core::{LaunchChoice, Location, OrbitalLink, Processes};
use metatorio_factorio_project::validate::{MechanicOptions, MechanicPicker};

fn launch_title(choice: &LaunchChoice) -> &str {
    match choice {
        LaunchChoice::Slots => "按槽位",
        LaunchChoice::Weight => "按重量",
        LaunchChoice::Silo(name) => name,
    }
}

#[derive(Default)]
pub(in crate::editor) struct Sites {
    name: String,
    naming: Option<egui::Id>,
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
        location: Option<&Location>,
        partner: Option<&Location>,
        allow_inherit: bool,
    ) -> Option<Option<Location>> {
        let platform = partner.is_some_and(|other| !other.is_space());
        let label = if platform { "货运平台" } else { "地点" };
        let caption = match location {
            Some(site) => format!("{label} · {}", site_name(store, site)),
            None => format!("{label} · 跟随工厂"),
        };
        let id = ui.make_persistent_id(label);
        let response = ComboBox::from_id_salt(label)
            .width(ui.available_width())
            .truncate()
            .selected_text(&caption)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                if allow_inherit
                    && partner.is_none()
                    && ui
                        .selectable_label(location.is_none(), "跟随工厂")
                        .clicked()
                {
                    return Some(None);
                }
                if let Some(location) = location.filter(|at| at.custom_id().is_none()) {
                    if self.naming != Some(id) {
                        self.name.clear();
                        self.naming = Some(id);
                    }
                    let name = &mut self.name;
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
                        return Some(Some(location.clone().named(std::mem::take(name))));
                    }
                }
                ui.separator();
                if self
                    .choices
                    .as_ref()
                    .is_none_or(|(v, _)| *v != rows.solve_version())
                {
                    let mut choices: Vec<_> = Location::catalog(store).collect();
                    choices.extend(
                        rows.source_sites(store)
                            .mentioned()
                            .filter(|at| {
                                at.site().is_some()
                                    && metatorio_core::process::check_site(store, at).is_ok()
                            })
                            .cloned()
                            .collect::<std::collections::BTreeSet<_>>(),
                    );
                    self.choices = Some((rows.solve_version(), choices));
                }
                let (_, choices) = self.choices.as_ref()?;
                for at in choices {
                    if let Some(other) = partner {
                        let (ground, platform) = if platform { (other, at) } else { (at, other) };
                        if (OrbitalLink { ground, platform }).check().is_err() {
                            continue;
                        }
                    }
                    let mut text = site_name(store, at);
                    if let Some(place) = at
                        .custom_id()
                        .and_then(|id| Processes::active(store).place(id))
                    {
                        text.push_str(&format!(" · {}", place.class));
                        if let Some(body) = &place.requires {
                            text.push_str(&format!(" · 需解锁 {body}"));
                        }
                    }
                    if ui
                        .selectable_label(Some(at) == location, text)
                        .on_hover_text(at.to_string())
                        .clicked()
                    {
                        return Some(Some(at.clone()));
                    }
                }
                None
            });
        response.response.on_hover_ui(|ui| {
            ui.label(caption);
            if location.is_none()
                && let Some(at) = rows.factory_environment().default_location()
            {
                ui.weak(format!("当前工厂地点 · {at}"));
            }
        });
        if response.inner.is_none() && self.naming == Some(id) {
            self.naming = None;
        }
        let chosen = response.inner.flatten()?;
        self.naming = None;
        ui.memory_mut(|m| m.close_popup());
        (chosen.as_ref() != location).then_some(chosen)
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
    let fixed = row
        .content
        .process
        .and_then(|key| key.get(store).ok())
        .and_then(|mode| mode.route())
        .and_then(|r| r.fixed.as_ref());
    if let Some(pair) = fixed {
        ui.label(format!(
            "固定地点 · {}  对端 · {}",
            site_name(store, &pair.host),
            site_name(store, &pair.peer)
        ));
        return None;
    }
    let platform = row.content.peer;
    if let Some(chosen) = sites.choose(ui, store, rows, row.location, platform, true) {
        return Some(AppMessage::edit(
            scope.project,
            scope.target,
            metatorio_factorio_project::ScopeAction::SetMechanicLocation {
                mechanic: row.id,
                location: chosen,
            },
        ));
    }
    if let Some(platform) = platform
        && let Some(chosen) = sites
            .choose(
                ui,
                store,
                rows,
                Some(platform),
                row.location
                    .or(rows.factory_environment().default_location().as_ref()),
                false,
            )
            .flatten()
    {
        return Some(scope.edit(row.id, MechanicAction::SetPeer(chosen)));
    }
    let initial = row.content.launch?;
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
            match MechanicPicker::LaunchSilo.options(store, row.content) {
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
