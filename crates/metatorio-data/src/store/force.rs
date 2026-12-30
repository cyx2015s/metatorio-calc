//! Force-specific rules. The JSON projection is a transfer format, not
//! a second catalog. Mark retired identities and keep their columns out
//! of public queries. Machine effects live on the surviving receiver.
use super::{PrototypeCatalog, PrototypeGroup as Group};
use crate::profile::{ProfileId, Projection, channels::check_channels};
use metatorio_ecs::Entity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retired {
    Disabled,
    ReplacedBy(Entity),
    ScriptOnly,
    /// A temperature bound in a partial dump mentions an absent fluid.
    ReferenceOnly,
}

#[derive(Debug, Clone)]
pub struct ScriptedBeacon(pub crate::ModuleComponent);
#[derive(Clone, Default)]
struct Channels(Vec<(usize, Vec<String>)>);
#[derive(Clone, Default)]
struct Exempt(Vec<usize>);

impl PrototypeCatalog {
    pub(super) fn install_force(&mut self, profile: Projection<'_>) -> Result<(), String> {
        let limits = profile.restrictions;
        for (group, replacements) in [
            (Group::Recipe, profile.replacements),
            (Group::Entity, limits.machine_replacements),
        ] {
            for (from, to) in replacements {
                let target = self
                    .get(group, &to)
                    .ok_or_else(|| format!("缺少替换目标 {group:?}/{to}"))?
                    .id();
                let old = self.intern(group, &from, "archive");
                self.retire(old, Retired::ReplacedBy(target));
            }
        }
        for (group, names) in [
            (Group::Item, limits.reserved_modules),
            (Group::Entity, limits.reserved_beacons),
        ] {
            for name in names {
                let id = self.intern(group, &name, "archive");
                self.retire(id, Retired::ScriptOnly);
            }
        }
        for (name, module) in profile.scripted {
            let id = self
                .entity(&name)
                .ok_or_else(|| format!("缺少效果接收器 {name}"))?
                .id();
            self.world.insert(id, ScriptedBeacon(module));
        }
        for (i, policy) in limits.channels.into_iter().enumerate() {
            for (name, channels) in policy.channels {
                let id = self
                    .entity(&name)
                    .ok_or_else(|| format!("缺少频道设备 {name}"))?
                    .id();
                let mut current = self.world.remove::<Channels>(id).unwrap_or_default();
                current.0.push((i, channels));
                self.world.insert(id, current);
            }
            for name in policy.exempt {
                let id = self
                    .find(Group::Entity, &name)
                    .ok_or_else(|| format!("缺少频道豁免对象 {name}"))?;
                let mut current = self.world.remove::<Exempt>(id).unwrap_or_default();
                current.0.push(i);
                self.world.insert(id, current);
            }
        }
        Ok(())
    }

    pub fn profile_id(&self) -> Option<ProfileId> {
        self.profile
    }

    pub fn restrictions(&self) -> Option<ForceRules<'_>> {
        self.profile.map(|_| ForceRules(self))
    }

    /// Lookup for diagnostics only. Never rewrite a saved reference.
    pub fn retired(&self, group: Group, name: &str) -> Option<Retired> {
        self.profile?;
        self.world.get::<Retired>(self.find(group, name)?).copied()
    }

    pub fn replacement(&self, group: Group, name: &str) -> Option<&str> {
        let Retired::ReplacedBy(id) = self.retired(group, name)? else {
            return None;
        };
        Some(&self.borrow(id).identity().name)
    }
    pub fn recipe_replacement(&self, name: &str) -> Option<&str> {
        self.replacement(Group::Recipe, name)
    }
    pub fn has_recipe_replacements(&self) -> bool {
        self.profile.is_some()
            && self.world.iter::<Retired>().any(|(id, reason)| {
                matches!(reason, Retired::ReplacedBy(_)) && self.borrow(id).group == Group::Recipe
            })
    }
    pub fn has_scripted_modules(&self) -> bool {
        self.profile.is_some()
            && self.world.iter::<Retired>().any(|(id, reason)| {
                *reason == Retired::ScriptOnly && self.borrow(id).group == Group::Item
            })
    }
    pub fn recipe_retired(&self, name: &str) -> bool {
        self.retired(Group::Recipe, name).is_some()
    }

    pub fn scripted_beacon_module(&self, machine: &str) -> Option<&crate::ModuleComponent> {
        self.profile?;
        Some(&self.entity(machine)?.component::<ScriptedBeacon>()?.0)
    }
}

/// Borrow the force policy. No cloned maps on the candidate/validation path.
#[derive(Clone, Copy)]
pub struct ForceRules<'a>(&'a PrototypeCatalog);
impl ForceRules<'_> {
    pub fn has_beacon_channels(self) -> bool {
        self.0.world.iter::<Channels>().next().is_some()
    }
    pub fn has_channel_beacon(self, name: &str) -> bool {
        self.0
            .entity(name)
            .and_then(|r| r.component::<Channels>())
            .is_some()
    }
    pub fn check_beacon_channels<'a>(
        self,
        receiver: &str,
        beacons: impl IntoIterator<Item = (&'a str, usize)>,
    ) -> Result<(), String> {
        if !self.has_beacon_channels() {
            return Ok(());
        }
        // A frozen profile can exempt an archived receiver. Look it up
        // even when the active catalog no longer offers it for selection.
        let exempt = self
            .0
            .find(Group::Entity, receiver)
            .and_then(|id| self.0.world.get::<Exempt>(id));
        check_channels(receiver, beacons, |name| {
            self.0
                .entity(name)
                .and_then(|r| r.component::<Channels>())
                .into_iter()
                .flat_map(|channels| channels.0.iter())
                .filter_map(move |(i, channels)| {
                    (!exempt.is_some_and(|e| e.0.contains(i))).then_some((*i, channels.as_slice()))
                })
        })
    }
}
