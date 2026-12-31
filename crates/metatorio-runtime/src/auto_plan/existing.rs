//! Match physical configurations without serializing every candidate.
//! Index only the (small) requested or saved set. A bucket is a lookup
//! hint. Defaults may alias explicit values on the same machine and site.
//! Fuel choices, beacon shares and every other physical role still count.
use crate::{
    analysis::{Candidate, PlanEntry},
    state::read::ReadContent,
};
use metatorio_core::mechanic::{MechanicComponents, MechanicKind};
use std::collections::HashMap;

use metatorio_core::{Context, GameState, IdWithQuality, LocalActivity, LocatedMechanic, Location};
use metatorio_data::store::{PrototypeGroup, PrototypeRecord, PrototypeStore};

// Ranking and fuel discovery can run while the site's thermal grades are
// growing. Share only the immutable membership index, not the mutable grades.
#[derive(Clone, Default)]
pub(super) struct Exclusions<'a>(Option<std::sync::Arc<Blocked<'a>>>);

struct Blocked<'a> {
    rows: Index<'a, LocalActivity>,
    families: std::collections::HashSet<(PrototypeGroup, &'a str, &'a str, &'a str)>,
}

impl<'a> Exclusions<'a> {
    pub(super) fn new(
        store: &'a PrototypeStore,
        disabled: impl Iterator<Item = &'a LocalActivity>,
    ) -> Self {
        let mut rows = Index::new();
        let mut families = std::collections::HashSet::new();
        for row in disabled {
            let choice = Indexed::physical(store, row, true);
            // The catalogue walk runs before the site's game state is
            // available. Keep distinct settings until the candidate probe.
            let index =
                rows.insert_at(row.candidate().bucket().saved(store), choice, PartialEq::eq);
            let fields = row.components();
            // A family always admits empty slots and no beacons. Without a
            // disabled bare variant it cannot possibly be fully excluded.
            if let (Some(config), Some(machine)) = (
                rows.items[index].value().references().modules,
                fields.machine,
            ) && config.modules.is_empty()
                && config.beacons.is_empty()
            {
                let (group, operation) = if let Some(work) = fields.recipe {
                    (PrototypeGroup::Recipe, &work.id)
                } else if let Some(work) = fields.resource {
                    (PrototypeGroup::Entity, work)
                } else {
                    continue;
                };
                families.insert((
                    group,
                    operation.as_str(),
                    machine.id.as_str(),
                    machine.quality.as_str(),
                ));
            }
        }
        if rows.items.is_empty() {
            return Self::default();
        }
        Self(Some(std::sync::Arc::new(Blocked { rows, families })))
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &LocalActivity> + Clone {
        self.0
            .iter()
            .flat_map(|blocked| blocked.rows.items.iter().map(Indexed::value))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub(super) fn find(&self, ctx: &Context<'_>, row: &LocalActivity) -> Option<usize> {
        self.0.as_ref()?.rows.find(ctx, row)
    }

    /// A constant panel has no storage port at this site. A dormant
    /// accumulator from a ground configuration cannot distinguish it.
    pub(super) fn blocks_solar(
        &self,
        panel: &IdWithQuality,
        storage: Option<&IdWithQuality>,
    ) -> bool {
        let Some(blocked) = &self.0 else { return false };
        let bucket = Bucket::Local {
            location: None,
            kind: MechanicKind::Solar,
            machine: Some(panel),
            recipe: None,
            item: None,
            modules: &[],
        };
        blocked
            .rows
            .find_by(bucket, |m| {
                let row = m.references();
                row.machine == Some(panel) && storage.is_none_or(|s| row.accumulator == Some(s))
            })
            .is_some()
    }

    pub(super) fn blocks_process(&self, key: &metatorio_core::ProcessKey) -> bool {
        self.0.as_ref().is_some_and(|blocked| {
            blocked
                .rows
                .find_by(Bucket::Process(None, key), |_| true)
                .is_some()
        })
    }

    pub(super) fn affects(&self, op: PrototypeRecord<'_>, machine: &str, quality: &str) -> bool {
        self.0.as_ref().is_some_and(|blocked| {
            blocked
                .families
                .contains(&(op.group, op.name.as_str(), machine, quality))
        })
    }
}

#[derive(PartialEq, Eq, Hash)]
pub(crate) enum Bucket<'a> {
    Local {
        location: Option<&'a Location>,
        kind: MechanicKind,
        machine: Option<&'a IdWithQuality>,
        recipe: Option<&'a IdWithQuality>,
        item: Option<&'a IdWithQuality>,
        modules: &'a [IdWithQuality],
    },
    Process(Option<&'a Location>, &'a metatorio_core::ProcessKey),
    Cargo(
        metatorio_core::Transport,
        metatorio_core::OrbitalLink<&'a Location>,
        &'a IdWithQuality,
    ),
}

impl Bucket<'_> {
    /// Indexing and equality must agree. Resolve only saved or proposed
    /// rows. The generated side of a catalogue scan already uses the
    /// physical loadout, even in a million-column enumeration.
    pub(crate) fn saved(mut self, store: &PrototypeStore) -> Self {
        if let Self::Local {
            machine: Some(device),
            modules,
            ..
        } = &mut self
            && !modules.is_empty()
            && !metatorio_core::modules::ModuleReception::on(store, &device.id).modules
        {
            *modules = &[];
        }
        self
    }
}

pub(crate) fn local<'a>(
    mechanic: MechanicComponents<'a>,
    location: Option<&'a Location>,
) -> Bucket<'a> {
    if let Some(key) = mechanic.process {
        return Bucket::Process(location, key);
    }
    let refs = mechanic.references();
    Bucket::Local {
        location,
        kind: mechanic.kind,
        machine: refs.machine,
        recipe: refs.recipe,
        item: refs.item,
        modules: refs.modules.map_or(&[], |m| m.modules.as_slice()),
    }
}

impl<'a> Candidate<'a> {
    fn bucket(self) -> Bucket<'a> {
        let (site, content) = self.parts();
        content.bucket(site)
    }
    fn same_operation(self, other: Candidate<'_>, ctx: &Context<'_>) -> bool {
        let (site, content) = other.parts();
        self.matches(ctx, site, content)
    }
}

impl<'a> ReadContent<'a> {
    pub(crate) fn bucket(self, site: Option<&'a Location>) -> Bucket<'a> {
        match self {
            Self::Local(row) => local(row, site),
            Self::Cargo(direction, item, platform) => Bucket::Cargo(
                direction,
                metatorio_core::OrbitalLink {
                    ground: site.expect("cargo site"),
                    platform,
                },
                item,
            ),
        }
    }
}

impl Candidate<'_> {
    /// Same comparison for two candidates and for matching a live ECS row.
    pub(crate) fn matches(
        self,
        ctx: &Context<'_>,
        site: Option<&Location>,
        content: ReadContent<'_>,
    ) -> bool {
        let (at, selected) = self.parts();
        if site != at {
            return false;
        }
        match (content, selected) {
            (ReadContent::Local(a), ReadContent::Local(b)) => match at {
                Some(site) => same_at(ctx, site, a, b),
                None => a.same_operation(b, ctx),
            },
            _ => content == selected,
        }
    }
}

/// Located indices span several sites. Only a differing storage choice
/// needs a local surface. Avoid cloning the full productivity/launch state
/// or resolving a planet on every hash collision in the equipment search.
fn same_at(
    ctx: &Context<'_>,
    location: &Location,
    a: MechanicComponents<'_>,
    b: MechanicComponents<'_>,
) -> bool {
    if a.accumulator.is_some() && a.accumulator != b.accumulator {
        let (planet, surface) = location.environment();
        let mut game = GameState::default();
        crate::solve::apply_environment_to_game_state(ctx.prototype, &mut game, planet, surface);
        a.same_operation(b, &Context::new(ctx.prototype, &game))
    } else {
        a.same_operation(b, ctx)
    }
}

// Keep the ordered sequence and lookup together. Box only a legacy
// adjustment, never copy module arrays for normal rows or large plans.
pub(super) enum Indexed<'a, M> {
    Borrowed(&'a M),
    Adjusted(Box<M>),
}
impl<M> Indexed<'_, M> {
    pub(super) fn value(&self) -> &M {
        match self {
            Self::Borrowed(m) => m,
            Self::Adjusted(m) => m,
        }
    }
}

fn installed(store: &PrototypeStore, row: &LocalActivity) -> Option<LocalActivity> {
    let fields = row.references();
    let std::borrow::Cow::Owned(config) = fields.modules?.installed(store, &fields.machine?.id)
    else {
        return None;
    };
    row.with_loadout(config, fields.fuel.cloned())
}

pub(crate) fn manual(store: &PrototypeStore, row: &LocalActivity) -> LocalActivity {
    installed(store, row).unwrap_or_else(|| row.clone())
}

impl<'a> Indexed<'a, LocalActivity> {
    /// Project once for all visitors (availability, ordinal filtering,
    /// quote windows and delayed pricing). Keep intact rows borrowed.
    pub(super) fn physical(store: &PrototypeStore, row: &'a LocalActivity, disabled: bool) -> Self {
        let fields = row.components();
        let mut choice = match installed(store, row) {
            Some(m) => Self::Adjusted(Box::new(m)),
            None => Self::Borrowed(row),
        };
        // Only disabled legacy rows may discard an impossible fuel. An
        // enabled choice must still pass ordinary production validation.
        if disabled && fields.fuel.is_some_and(Option::is_some) && fields.excludes_fuel(store) {
            let mut owned = match choice {
                Self::Borrowed(m) => Box::new(m.clone()),
                Self::Adjusted(m) => m,
            };
            *owned.fuel_mut().expect("configured fuel role") = None;
            choice = Self::Adjusted(owned);
        }
        choice
    }
}

pub(crate) struct Index<'a, M> {
    buckets: HashMap<Bucket<'a>, Vec<usize>>,
    items: Vec<Indexed<'a, M>>,
}

impl<'a, M: PlanEntry> Index<'a, M> {
    fn new() -> Self {
        Self {
            buckets: HashMap::new(),
            items: Vec::new(),
        }
    }

    fn insert(&mut self, ctx: &Context<'_>, m: &'a M) -> usize {
        self.insert_at(
            m.candidate().bucket().saved(ctx.prototype),
            Indexed::Borrowed(m),
            |a, b| a.candidate().same_operation(b.candidate(), ctx),
        )
    }

    fn insert_at(
        &mut self,
        key: Bucket<'a>,
        choice: Indexed<'a, M>,
        same: impl Fn(&M, &M) -> bool,
    ) -> usize {
        let entries = self.buckets.entry(key).or_default();
        if let Some(&id) = entries
            .iter()
            .find(|&&i| same(self.items[i].value(), choice.value()))
        {
            return id;
        }
        let id = self.items.len();
        entries.push(id);
        self.items.push(choice);
        id
    }

    pub(crate) fn find(&self, ctx: &Context<'_>, m: &M) -> Option<usize> {
        self.find_by(m.candidate().bucket(), |item| {
            item.candidate().same_operation(m.candidate(), ctx)
        })
    }

    /// A borrowed component row can use the same index as a complete
    /// configuration. A bucket hit still requires a complete comparison.
    pub(crate) fn find_by(&self, key: Bucket<'_>, equal: impl Fn(&M) -> bool) -> Option<usize> {
        self.buckets
            .get(&key)?
            .iter()
            .copied()
            .find(|&i| equal(self.items[i].value()))
    }
}

/// First occurrences in request order. Scan the enumerator's output without
/// retaining a key per generated column, even on the full-enumeration path.
pub(crate) fn additions<'a, 'b, M: PlanEntry + 'a + 'b>(
    ctx: &Context<'_>,
    requested: impl IntoIterator<Item = &'a M>,
    existing: impl IntoIterator<Item = &'b M>,
) -> Vec<&'a M> {
    missing(
        ctx,
        requested.into_iter().map(|m| (m, m)),
        existing,
        |index, m| index.find(ctx, m),
    )
}

/// Share the append policy between the frozen candidate list and live
/// component rows. Return a reference or a position chosen by the caller.
pub(crate) fn missing<'a, M: PlanEntry + 'a, T, R>(
    ctx: &Context<'_>,
    requested: impl IntoIterator<Item = (&'a M, T)>,
    existing: impl IntoIterator<Item = R>,
    lookup: impl Fn(&Index<'_, M>, R) -> Option<usize>,
) -> Vec<T> {
    let mut index = Index::new();
    let mut missing = Vec::new();
    for (m, value) in requested {
        if index.insert(ctx, m) == missing.len() {
            missing.push(Some(value));
        }
    }
    let mut left = missing.len();
    if left != 0 {
        for m in existing {
            if let Some(i) = lookup(&index, m)
                && missing[i].take().is_some()
            {
                left -= 1;
                if left == 0 {
                    break;
                }
            }
        }
    }
    missing.into_iter().flatten().collect()
}

/// One FIFO per distinct request without allocating a vector per occurrence.
/// The same policy matches frozen records and directly borrowed World rows.
pub(crate) fn reservations<'a, M: PlanEntry, R>(
    ctx: &Context<'_>,
    planned: &'a [M],
    lookup: impl Fn(&Index<'_, M>, R) -> Option<usize>,
) -> impl FnMut(R) -> Option<usize> {
    let mut index = Index::new();
    let mut heads: Vec<Option<usize>> = Vec::new();
    let mut next = vec![None; planned.len()];
    for (i, item) in planned.iter().enumerate().rev() {
        let slot = index.insert(ctx, item);
        if slot == heads.len() {
            heads.push(None);
        }
        next[i] = heads[slot].replace(i);
    }
    move |row| {
        let slot = lookup(&index, row)?;
        let request = heads[slot]?;
        heads[slot] = next[request];
        Some(request)
    }
}

#[cfg(all(test, feature = "highs"))]
pub(crate) fn assignments<'a, M: PlanEntry + 'a>(
    ctx: &Context<'_>,
    original: impl Iterator<Item = Option<&'a M>>,
    planned: &[M],
) -> Vec<Option<usize>> {
    let mut take = reservations(ctx, planned, |index, m| index.find(ctx, m));
    let mut selected = vec![None; planned.len()];
    for (i, entry) in original.enumerate() {
        if let Some(request) = entry.and_then(&mut take) {
            selected[request] = Some(i);
        }
    }
    selected
}

/// Exact disabled matches have been removed from generated candidates.
/// An enabled twin is still a valid manual input. It keeps its entity on commit.
pub(crate) fn additional_located<'a>(
    ctx: &Context<'a>,
    universe: &'a crate::UniverseFrame,
    generated: &[crate::document::UniverseMechanicEntry],
) -> impl Iterator<Item = LocatedMechanic> + use<'a> {
    let store = ctx.prototype;
    additions(
        ctx,
        universe
            .mechanics
            .iter()
            .filter(|e| e.enabled)
            .map(|e| &e.mechanic),
        generated.iter().map(|e| &e.mechanic),
    )
    .into_iter()
    .map(move |row| match row {
        LocatedMechanic::Local(m) => LocatedMechanic::Local(metatorio_core::LocalLocatedMechanic {
            location: m.location.clone(),
            mechanic: manual(store, &m.mechanic),
        }),
        LocatedMechanic::Cargo(_) => row.clone(),
    })
}

#[cfg(all(test, feature = "highs"))]
mod tests {
    use super::*;
    use metatorio_core::{BeaconConfig, LocalLocatedMechanic, RecipeMechanic};

    fn row(n: u32) -> LocatedMechanic {
        let mut r = RecipeMechanic {
            recipe: IdWithQuality::new(format!("item-{}", n % 2), "normal"),
            ..Default::default()
        };
        let beacon = BeaconConfig {
            share: 1. + ((n / 2) % 4) as f64 / 16.,
            ..Default::default()
        };
        r.module_config.beacons.push(beacon);
        LocatedMechanic::Local(LocalLocatedMechanic {
            location: Location::planet(if n % 16 < 8 { "a" } else { "b" }),
            mechanic: LocalActivity::recipe(r),
        })
    }

    #[test]
    fn matching_agrees_with_direct_comparisons_including_disabled_duplicates_and_bucket_collisions()
    {
        let store = PrototypeStore::load(&serde_json::json!({})).unwrap();
        let game = GameState::default();
        let ctx = Context::new(&store, &game);
        let mut state = 41u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state >> 12
        };
        for _ in 0..256 {
            let old: Vec<_> = (0..next() % 64)
                .map(|_| (next() % 4 != 0).then(|| row(next())))
                .collect();
            let requested: Vec<_> = (0..next() % 64).map(|_| row(next())).collect();
            let mut available: Vec<_> = old.iter().map(Option::as_ref).collect();
            let expected: Vec<_> = requested
                .iter()
                .map(|request| {
                    let i = available.iter().position(|&m| m == Some(request))?;
                    available[i] = None;
                    Some(i)
                })
                .collect();
            assert_eq!(
                assignments(&ctx, old.iter().map(Option::as_ref), &requested),
                expected
            );
            let mut extra = Vec::new();
            for m in &requested {
                if !old.iter().flatten().any(|e| e == m) && !extra.contains(&m) {
                    extra.push(m);
                }
            }
            assert_eq!(additions(&ctx, &requested, old.iter().flatten()), extra);
        }
    }
}
