//! The local launch conversion is distinct from interplanetary cargo.
//! The former spends a whole batch and yields launch products. Capacity
//! is matched by site, unit and whole rocket size, independently of silo name.
use super::*;
use metatorio_core::{
    GameState, LaunchChoice,
    context::LaunchSite,
    expand::{launch_batch, launch_capacity},
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Only a legacy row without a silo needs a default. This is a preference,
/// not a filter on manually configured machines. A normal catalog with one
/// silo per mode needs no extra snapshots or surface lookups.
pub(crate) fn preferences(
    store: &PrototypeStore,
    game: &mut GameState,
    access: &Accessibility,
    ignore_surface: bool,
) {
    let mut seen = [false; 2];
    if !store.query::<RocketSiloComponent>().any(|(_, silo)| {
        std::mem::replace(&mut seen[usize::from(silo.launch_to_space_platforms)], true)
    }) {
        return;
    }
    for (record, _) in store.query::<RocketSiloComponent>() {
        game.launch_silos.insert(
            record.name.clone(),
            LaunchSite {
                unlocked: access.is_accessible(&Accessible::Entity(record.name.clone())),
                local: (!ignore_surface).then_some(true),
            },
        );
    }
}

/// Apply the same surface and tile filters when replaying an old unbound row.
pub(crate) fn apply_site(
    store: &PrototypeStore,
    game: &mut GameState,
    planet: Option<&str>,
    surface: Option<&str>,
) {
    if !game.launch_silos.values().any(|site| site.local.is_some()) {
        return;
    }
    let env = SurfaceEnvironment::at(store, planet, surface, false);
    for (name, site) in &mut game.launch_silos {
        site.local = Some(
            store
                .entity(name)
                .is_some_and(|r| buildable_on_surface(store, r, &env)),
        );
    }
}

struct Group<'a> {
    silo: &'a RocketSiloComponent,
    names: Vec<&'a str>,
}

// A rocket slot and the same numeric lift are unrelated capacities.
// Both the number of items per launch and the cost of one launch matter.
// Do not rank different batches by load utilization or nominal lift.
fn groups<'a>(
    store: &'a PrototypeStore,
    env: &SurfaceEnvironment<'_>,
    access: Option<&Accessibility>,
) -> Vec<Group<'a>> {
    let mut groups = BTreeMap::new();
    for (r, silo) in store.query::<RocketSiloComponent>() {
        if !buildable_on_surface(store, r, env)
            || access.is_some_and(|a| !a.is_accessible(&Accessible::Entity(r.name.clone())))
        {
            continue;
        }
        let capacity = launch_capacity(store, silo);
        if capacity.is_finite() && capacity > 0. {
            groups
                .entry((silo.launch_to_space_platforms, capacity.to_bits()))
                .or_insert_with(|| Group {
                    silo,
                    names: Vec::new(),
                })
                .names
                .push(r.identity().name.as_str());
        }
    }
    groups
        .into_values()
        .map(|mut group| {
            group.names.sort_unstable();
            group
        })
        .collect()
}

fn uses_weight(store: &PrototypeStore, launch: &LaunchChoice) -> Option<bool> {
    match launch {
        LaunchChoice::Weight => Some(true),
        LaunchChoice::Slots => Some(false),
        LaunchChoice::Silo(id) => Some(
            store
                .entity(id)?
                .component::<RocketSiloComponent>()?
                .launch_to_space_platforms,
        ),
    }
}

/// Apply enabled/disabled policy to physical names before taking an alias.
/// An old disabled row with no silo excluded the whole mode for this item.
pub(super) struct Batches<'a> {
    groups: Vec<Group<'a>>,
    denied: HashMap<(&'a IdWithQuality, bool), HashSet<Option<&'a str>>>,
    exhaustive: bool,
    pub aliases: usize,
}

impl<'a> Batches<'a> {
    pub(super) fn new(
        store: &'a PrototypeStore,
        options: &EnumerateOptions,
        env: &SurfaceEnvironment<'_>,
        disabled: impl Iterator<Item = &'a LocalActivity>,
        exhaustive: bool,
    ) -> Self {
        let mut batches = Self {
            groups: groups(store, env, options.accessibility.as_ref()),
            denied: HashMap::new(),
            exhaustive,
            aliases: 0,
        };
        if !batches.groups.is_empty() {
            for m in disabled {
                let fields = m.components();
                if let (Some(item), Some(launch)) = (fields.item, fields.launch)
                    && let Some(weight) = uses_weight(store, launch)
                {
                    batches
                        .denied
                        .entry((item, weight))
                        .or_default()
                        .insert(launch.silo());
                }
            }
        }
        batches
    }

    pub(super) fn emit(
        &mut self,
        store: &PrototypeStore,
        item: &IdWithQuality,
        out: &mut Vec<LocalActivity>,
    ) {
        for group in &self.groups {
            let weight_mode = group.silo.launch_to_space_platforms;
            let banned = self.denied.get(&(item, weight_mode));
            if banned.is_some_and(|ids| ids.contains(&None))
                || launch_batch(store, &item.id, group.silo).is_none()
            {
                continue;
            }
            let mut admitted = false;
            for &name in &group.names {
                if banned.is_some_and(|ids| ids.contains(&Some(name))) {
                    continue;
                }
                if !self.exhaustive && admitted {
                    self.aliases = self.aliases.saturating_add(1);
                    continue;
                }
                admitted = true;
                out.push(LocalActivity::item_launch(
                    metatorio_core::ItemLaunchMechanic {
                        item: item.clone(),
                        launch: LaunchChoice::Silo(name.into()),
                    },
                ));
            }
        }
    }
}
