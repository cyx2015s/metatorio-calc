//! Search installed working points and authored presets using the same
//! visible names, typed prototype references and gross material ports.
use crate::editor::form;
use metatorio_core::{
    Fuel, IdWithQuality, Location, ProcessKey, Processes, ResourceId,
    dual_var::role,
    process::{FrozenProcess, PortBinding, TileProducts},
};
use metatorio_data::locale::{self as rich_text, normalize_for_match};
use metatorio_factorio_catalog::preset::{
    MechanicAction as Edit, ModuleAction as Module, SelectionEdit, Suggestion, TemperatureEdit,
};
use metatorio_factorio_catalog::processes::{CatalogAxis, CatalogValue};
use std::collections::HashMap;

/// Resolve references by their own namespace, including pollutants. Cache
/// common names for this scan only. Distinct modes can share all their ports.
struct Term<'s> {
    needle: String,
    names: HashMap<(&'static str, &'s str), bool>,
}

impl<'s> Term<'s> {
    fn text(&self, s: &str) -> bool {
        !self.needle.is_empty() && rich_text::plain_contains(s, &self.needle)
    }

    fn named(&self, labels: &HashMap<String, String>, kind: &str, name: &str) -> bool {
        self.text(name)
            || labels.get(&format!("{kind}/{name}")).is_some_and(|label| {
                if !label.contains('[') {
                    return self.text(label);
                }
                self.text(&rich_text::plain_text_with(label, |kind, id| {
                    labels
                        .get(&format!("{kind}/{id}"))
                        .map(|s| rich_text::plain_text(s))
                }))
            })
    }

    fn reference(
        &mut self,
        labels: &HashMap<String, String>,
        kind: &'static str,
        name: &'s str,
    ) -> bool {
        if let Some(&hit) = self.names.get(&(kind, name)) {
            return hit;
        }
        let hit = self.named(labels, kind, name);
        self.names.insert((kind, name), hit);
        hit
    }

    fn contract(&self, id: &ResourceId) -> bool {
        self.text(id.namespace()) || self.text(id.id())
    }

    fn place(&self, modes: &Processes, site: &Location) -> bool {
        site.custom_id().is_some_and(|id| {
            self.contract(id)
                || modes
                    .place(id)
                    .is_some_and(|place| self.text(&place.title) || self.contract(&place.class))
        })
    }

    // A bound suggestion can have a shorter lifetime than the catalog.
    // Never keep a borrowed name from it in the scan's prototype cache.
    fn placement(&self, modes: &Processes, site: &Location) -> bool {
        self.place(modes, site) || self.text(&site.to_string())
    }

    fn point(
        &mut self,
        labels: &HashMap<String, String>,
        modes: &Processes,
        key: &ProcessKey,
        mode: Option<&'s FrozenProcess>,
    ) -> bool {
        if self.text(&key.provider)
            || self.text(&key.id)
            || (self.needle.contains(['/', '@']) && self.text(&key.to_string()))
            || (self.needle.contains('@')
                && self.text(&format!("{}@{}", key.provider, key.revision)))
            || (self.needle.as_bytes().iter().all(u8::is_ascii_digit)
                && !self.needle.is_empty()
                && key.revision.to_string().contains(&self.needle))
        {
            return true;
        }
        let Some(mode) = mode else {
            return false;
        };
        self.text(mode.title())
            || mode.machine().is_some_and(|device| {
                self.reference(labels, "entity", &device.id)
                    || self.reference(labels, "quality", &device.quality)
            })
            || mode
                .required_tile()
                .is_some_and(|v| self.reference(labels, "tile", v))
            || mode
                .required_technology()
                .is_some_and(|v| self.reference(labels, "technology", v))
            || mode.declared_sites().any(|site| {
                self.place(modes, site)
                    || site.site().is_some_and(|name| self.text(name))
                    || site
                        .environment()
                        .0
                        .is_some_and(|name| self.reference(labels, "space-location", name))
            })
            || mode
                .declared_dimensions()
                .any(|v| self.contract(&v.axis) || self.text(&v.member))
            || mode.facets().any(|f| {
                f.catalog
                    .is_some_and(|g| self.reference(labels, g.key(), &f.value))
                    || [&f.key, &f.value, &f.label, &f.text]
                        .into_iter()
                        .any(|s| self.text(s))
            })
            || mode.port_keys().any(|port| {
                port.access_prototype()
                    .is_some_and(|(group, name)| self.reference(labels, group.key(), name))
                    || port
                        .item_id()
                        .is_some_and(|i| self.reference(labels, "quality", &i.quality))
                    || port
                        .get::<role::Pollution>()
                        .is_some_and(|p| self.reference(labels, "airborne-pollutant", &p.name))
                    || port.resource_id().is_some_and(|id| self.contract(id))
            })
    }
}

/// Text lookup shared by the native picker, desktop pages and MCP.
/// The cache borrows both this installation's labels and candidate IDs.
pub struct ProcessSearch<'l, 's> {
    modes: &'s Processes,
    store: &'s metatorio_data::store::PrototypeStore,
    labels: &'l HashMap<String, String>,
    terms: Vec<Term<'s>>,
}

impl<'l, 's> ProcessSearch<'l, 's> {
    pub fn processes(&self) -> &'s Processes {
        self.modes
    }

    pub fn new<'t>(
        store: &'s metatorio_data::store::PrototypeStore,
        labels: &'l HashMap<String, String>,
        terms: impl IntoIterator<Item = &'t str>,
    ) -> Self {
        Self {
            modes: Processes::active(store),
            store,
            labels,
            terms: terms
                .into_iter()
                .filter(|s| !s.trim().is_empty())
                .map(|s| Term {
                    needle: normalize_for_match(s),
                    names: HashMap::new(),
                })
                .collect(),
        }
    }

    pub fn words(
        store: &'s metatorio_data::store::PrototypeStore,
        labels: Option<&'l HashMap<String, String>>,
        text: &str,
    ) -> Self {
        static EMPTY: std::sync::LazyLock<HashMap<String, String>> =
            std::sync::LazyLock::new(HashMap::new);
        let mut search = Self::new(store, labels.unwrap_or(&EMPTY), text.split_whitespace());
        search.terms.retain(|term| !term.needle.is_empty());
        search
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    pub fn matches_preset(&mut self, row: &Suggestion) -> bool {
        self.terms
            .iter_mut()
            .all(|term| term.preset(self.labels, self.modes, self.store, row))
    }

    /// A match must use one real assignment for all the search words.
    /// Do not satisfy the tile on one shore and the product on another.
    fn tiles<'q>(
        &'q mut self,
        key: &'q ProcessKey,
        mode: &'s FrozenProcess,
    ) -> impl Iterator<Item = &'s str> + 'q {
        self.store
            .projection::<metatorio_core::process::TileProducts>()
            .all()
            .filter_map(move |(tile, flow)| {
                let fluid = &flow.get::<role::Fluid>()?.name;
                self.terms
                    .iter_mut()
                    .all(|term| {
                        term.point(self.labels, self.modes, key, Some(mode))
                            || term.reference(self.labels, "tile", tile)
                            || term.reference(self.labels, "fluid", fluid)
                    })
                    .then_some(tile)
            })
    }

    pub fn matches(&mut self, key: &ProcessKey, mode: Option<&'s FrozenProcess>) -> bool {
        if let Some(mode) = mode.filter(|m| m.needs_tile()) {
            return self.tiles(key, mode).next().is_some();
        }
        self.terms
            .iter_mut()
            .all(|term| term.point(self.labels, self.modes, key, mode))
    }

    pub fn unique_tile(&mut self, key: &ProcessKey, mode: &'s FrozenProcess) -> Option<&'s str> {
        if !mode.needs_tile() {
            return None;
        }
        let mut hits = self.tiles(key, mode);
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    }

    /// Include the exact assignment, so that a delivered fluid, endpoint, and
    /// temperature must all belong to this same row.
    pub fn matches_binding(&mut self, key: &ProcessKey, binding: &PortBinding<'_>) -> bool {
        self.matches_at(
            Some(key),
            binding.host,
            binding.peer,
            binding.tile,
            binding.item,
            binding.input,
        )
    }

    pub fn matches_row(&mut self, row: crate::state::read::ReadRow<'_>) -> bool {
        let fields = row.content;
        self.matches_at(
            fields.process,
            row.location,
            fields.peer,
            fields.tile.map(String::as_str),
            fields.item,
            fields.input.copied().flatten(),
        )
    }

    fn matches_at(
        &mut self,
        key: Option<&ProcessKey>,
        host: Option<&Location>,
        peer: Option<&Location>,
        tile: Option<&str>,
        item: Option<&IdWithQuality>,
        input: Option<metatorio_core::Temperature>,
    ) -> bool {
        if self.terms.is_empty() {
            return true;
        }
        let mode = key.and_then(|k| self.modes.by_key(k));
        self.terms.iter_mut().all(|term| {
            key.is_some_and(|k| term.point(self.labels, self.modes, k, mode))
                || term.tile(self.labels, self.store, tile)
                || host
                    .into_iter()
                    .chain(peer)
                    .any(|site| term.placement(self.modes, site))
                || input.is_some_and(|t| term.text(&format!("{t} ℃")))
                || item.is_some_and(|i| {
                    term.named(self.labels, "item", &i.id)
                        || term.named(self.labels, "quality", &i.quality)
                })
        })
    }

    pub fn choice(&mut self, axis: &CatalogAxis, choice: &'s CatalogValue) -> bool {
        self.terms.iter_mut().all(|term| {
            choice.text.as_ref().is_some_and(|s| term.text(s))
                || choice.value.as_deref().is_some_and(|s| match axis.catalog {
                    Some(kind) => term.reference(self.labels, kind, s),
                    None => term.text(s),
                })
        })
    }
}

impl<'s> Term<'s> {
    fn tile(
        &mut self,
        labels: &HashMap<String, String>,
        store: &'s metatorio_data::store::PrototypeStore,
        tile: Option<&str>,
    ) -> bool {
        let Some(t) = tile else { return false };
        self.named(labels, "tile", t)
            || store
                .projection::<TileProducts>()
                .get(t)
                .and_then(|flow| flow.get::<role::Fluid>())
                .is_some_and(|f| self.reference(labels, "fluid", &f.name))
    }
    fn preset(
        &mut self,
        labels: &HashMap<String, String>,
        modes: &'s Processes,
        store: &'s metatorio_data::store::PrototypeStore,
        row: &Suggestion,
    ) -> bool {
        if self.text(&row.name)
            || row
                .host
                .as_ref()
                .is_some_and(|site| self.placement(modes, site))
        {
            return true;
        }
        let layout = form(row.preset.kind);
        for field in &row.preset.fields {
            let temperature =
                |value: Option<f64>| value.is_some_and(|v| self.text(&format!("{v} ℃")));
            let graded = |kind: &str, v: &IdWithQuality| {
                self.named(labels, kind, &v.id) || self.named(labels, "quality", &v.quality)
            };
            let hit = match field {
                Edit::SetPeer(peer) => self.placement(modes, peer),
                Edit::Select(SelectionEdit::Process(key)) => {
                    let mode = modes.by_key(&key.key);
                    if self.tile(labels, store, key.tile.as_deref())
                        || self.point(labels, modes, &key.key, mode)
                    {
                        return true;
                    }
                    continue;
                }
                Edit::Select(choice) => layout
                    .and_then(|layout| layout.selectors.iter().find(|s| s.role == choice.role()))
                    .zip(choice.prototype())
                    .is_some_and(|(s, (name, q))| {
                        self.named(labels, s.group().key(), name)
                            || q.is_some_and(|q| self.named(labels, "quality", q))
                    }),
                Edit::SetTemperature(t) => temperature(match t {
                    TemperatureEdit::Input(t)
                    | TemperatureEdit::Output(t)
                    | TemperatureEdit::Fuel(t) => t.map(|v| v.degrees()),
                    TemperatureEdit::Heat(t) => *t,
                }),
                Edit::SetFuel(Some(Fuel::Item { item })) => graded("item", item),
                Edit::SetFuel(Some(Fuel::Fluid {
                    fluid,
                    temperature: value,
                })) => {
                    self.named(labels, "fluid", fluid) || temperature(value.map(|v| v.degrees()))
                }
                Edit::SetLaunch(launch) => launch
                    .silo()
                    .is_some_and(|v| self.named(labels, "entity", v)),
                Edit::Module(op) => match op {
                    Module::ReplaceConfig { config } => {
                        config.modules.iter().any(|m| graded("item", m))
                            || config.beacons.iter().any(|b| {
                                graded("entity", &b.beacon)
                                    || b.modules.iter().any(|(m, _)| graded("item", m))
                            })
                    }
                    Module::AddBeacon { beacon: value } | Module::SetBeacon { value, .. } => {
                        graded("entity", value)
                    }
                    Module::SetModuleSlot {
                        module: Some(value),
                        ..
                    }
                    | Module::AddBeaconModule { module: value, .. }
                    | Module::SetBeaconModule { value, .. } => graded("item", value),
                    _ => false,
                },
                Edit::SetNeighbours(n) => n.is_some_and(|v| self.text(&v.to_string())),
                Edit::SetFuel(None) | Edit::Inherit(_) => false,
            };
            if hit {
                return true;
            }
        }
        false
    }
}
