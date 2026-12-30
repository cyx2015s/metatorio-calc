//! A page borrows the exact installation that supplied the menu. Never
//! send row membership arrays or construct a ProcessOption for a skipped row.
use super::*;
use metatorio_core::{
    IdWithQuality, ProcessKey, ProcessMechanic, Processes,
    process::{FrozenProcess, ProcessOption},
};
use metatorio_runtime::ProcessFilter;
use metatorio_runtime::editor::{ProcessMenu, ProcessMenuAxis, ProcessMenuChoice};

mod suggestions;
pub use suggestions::*;

const PAGE: usize = 40;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Deserialize)]
pub struct CatalogPin {
    pub session: String,
    pub context_id: String,
    pub stamp: CatalogStamp,
}

/// Pin before reading any offset. Check again after working off-lock. A
/// same-name reinstall or locale switch also retires the previous selection.
pub(crate) async fn read_catalog<R: Send + 'static>(
    state: &AppState,
    id: &str,
    expected: Option<&CatalogPin>,
    read: impl FnOnce(&PrototypeStore, &HashMap<String, String>) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    let store = if expected.is_some() {
        with_runtime(state, |rt| {
            rt.context_arc_by_id(id)
                .ok_or_else(|| "工作点目录已移除".to_string())
        })?
    } else {
        context_store_arc(state, id).await?
    };
    let slot = Slot::for_store(state, id, &store)?;
    let verify = || {
        let (session, stamp) = slot.identity(state)?;
        if expected
            .is_some_and(|pin| pin.session != session || pin.stamp != stamp || pin.context_id != id)
        {
            return Err("工作点目录已变化，请重新选择".to_string());
        }
        Ok(())
    };
    if expected.is_some() {
        verify()?;
    }
    let worker = slot.clone();
    let response = tokio::task::spawn_blocking(move || read(&store, worker.labels()))
        .await
        .map_err(|e| e.to_string())??;
    verify()?;
    Ok(response)
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessDirectory {
    pub count: usize,
    pub machines: Vec<IdWithQuality>,
    pub sources: Vec<ProcessSource>,
    pub axes: Vec<ProcessAxis>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessSource {
    pub provider: String,
    pub revision: u32,
    pub count: usize,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessAxis {
    pub source: Option<usize>,
    pub key: String,
    pub label: String,
    pub catalog: Option<&'static str>,
    pub distinguishes: bool,
    pub values: ProcessValues,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessValues {
    pub matched: usize,
    pub entries: Vec<ProcessValue>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessValue {
    pub value: Option<String>,
    pub text: Option<String>,
}

impl From<&ProcessMenuChoice> for ProcessValue {
    fn from(choice: &ProcessMenuChoice) -> Self {
        Self {
            value: choice.value.clone(),
            text: choice.text.clone(),
        }
    }
}

impl ProcessDirectory {
    pub(super) fn read(store: &PrototypeStore) -> Self {
        let menu = store.projection::<ProcessMenu>();
        let mut machines = metatorio_data::store::AIndexMap::default();
        for (_, mode) in Processes::modes(store) {
            machines.insert(mode.machine(), ());
        }
        Self {
            count: Processes::modes(store).len(),
            machines: machines.into_keys().cloned().collect(),
            sources: menu
                .sources
                .iter()
                .map(|s| ProcessSource {
                    provider: s.provider.clone(),
                    revision: s.revision,
                    count: s.rows.len(),
                })
                .collect(),
            axes: menu
                .axes
                .iter()
                .map(|axis| ProcessAxis {
                    source: axis.source,
                    key: axis.key.clone(),
                    label: axis.label.clone(),
                    catalog: axis.catalog,
                    distinguishes: menu.distinguishes(axis),
                    values: ProcessValues {
                        matched: axis.choices.len(),
                        entries: axis
                            .choices
                            .iter()
                            .take(PAGE)
                            .map(ProcessValue::from)
                            .collect(),
                    },
                })
                .collect(),
        }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ProcessSelection {
    pub source: Option<usize>,
    /// Axis number only within this pin. Null is the explicit "no tile"
    /// option. An absent pair imposes no restriction.
    pub picks: Vec<(usize, Option<String>)>,
}

impl ProcessSelection {
    fn rows<'a>(
        &self,
        menu: &'a ProcessMenu,
    ) -> Result<metatorio_runtime::editor::ProcessMatches<'a>, String> {
        let selected = self
            .picks
            .iter()
            .map(|(axis, value)| {
                let field = menu.axes.get(*axis).ok_or("工作点维度已变化")?;
                let index = field
                    .choices
                    .iter()
                    .position(|c| &c.value == value)
                    .ok_or("工作点选项已变化")?;
                Ok((*axis, index))
            })
            .collect::<Result<Vec<_>, String>>()?;
        menu.matches(self.source, selected)
    }

    fn at(menu: &ProcessMenu, row: usize) -> Self {
        let source = menu
            .sources
            .iter()
            .position(|s| s.rows.binary_search(&row).is_ok());
        let picks = menu
            .axes
            .iter()
            .enumerate()
            .filter(|(_, a)| menu.distinguishes(a))
            .filter_map(|(i, a)| {
                let c = a
                    .choices
                    .iter()
                    .find(|c| c.rows.binary_search(&row).is_ok())?;
                Some((i, c.value.clone()))
            })
            .collect();
        Self { source, picks }
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProcessQuery {
    pub selection: ProcessSelection,
    pub search: String,
    pub offset: usize,
    /// Used only when opening an existing row. Derive the filters from
    /// the actual installation and show the saved choice on page one.
    pub focus: Option<ProcessMechanic>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessPage {
    pub selection: ProcessSelection,
    pub matched: usize,
    pub entries: Vec<ProcessOption>,
}

pub async fn process_page(
    state: &AppState,
    pin: CatalogPin,
    query: ProcessQuery,
) -> Result<ProcessPage, String> {
    read_catalog(state, &pin.context_id, Some(&pin), move |store, labels| {
        let menu = store.projection::<ProcessMenu>();
        let modes = Processes::active(store);
        let focus = query
            .focus
            .filter(|m| m.process.check(store, &m.machine).is_ok())
            .and_then(|m| modes.position(&m.process));
        let mut selection = query.selection;
        if let Some(row) = focus {
            selection = ProcessSelection::at(menu, row);
        }
        let rows = selection.rows(menu)?;
        let order = focus
            .into_iter()
            .chain(rows.filter(move |i| Some(*i) != focus));
        let mut search = ProcessSearch::words(labels, &query.search);
        let mut result = window(modes, order, &mut search, query.offset, PAGE);
        result.selection = selection;
        Ok(result)
    })
    .await
}

pub async fn process_lookup(
    state: &AppState,
    pin: CatalogPin,
    keys: Vec<ProcessKey>,
) -> Result<Vec<ProcessOption>, String> {
    read_catalog(state, &pin.context_id, Some(&pin), move |store, _| {
        let modes = Processes::active(store);
        Ok(keys
            .iter()
            .filter_map(|k| modes.at(modes.position(k)?))
            .map(ProcessOption::from)
            .collect())
    })
    .await
}

pub async fn process_values(
    state: &AppState,
    pin: CatalogPin,
    axis: usize,
    search: String,
    offset: usize,
) -> Result<ProcessValues, String> {
    read_catalog(state, &pin.context_id, Some(&pin), move |store, labels| {
        let menu = store.projection::<ProcessMenu>();
        let axis = menu.axes.get(axis).ok_or("工作点维度已变化")?;
        let mut filter = ProcessSearch::words(labels, &search);
        let mut entries = Vec::new();
        let mut matched = 0;
        for c in axis.choices.iter().filter(|c| filter.choice(axis, c)) {
            if matched >= offset && entries.len() < PAGE {
                entries.push(ProcessValue::from(c));
            }
            matched += 1;
        }
        Ok(ProcessValues { entries, matched })
    })
    .await
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessCoverage {
    pub count: usize,
    /// Actual installed values also cover saved choices beyond page one.
    pub selected: Vec<(usize, ProcessValue)>,
}

/// Return null for an unavailable source or vocabulary. A valid set of
/// individual values can also have an empty intersection, which is distinct.
pub async fn process_coverage(
    state: &AppState,
    pin: CatalogPin,
    rules: Vec<ProcessFilter>,
) -> Result<Vec<Option<ProcessCoverage>>, String> {
    read_catalog(state, &pin.context_id, Some(&pin), move |store, _| {
        let menu = store.projection::<ProcessMenu>();
        Ok(rules
            .iter()
            .map(|rule| {
                let source = menu
                    .sources
                    .iter()
                    .position(|s| s.provider == rule.provider && s.revision == rule.revision)?;
                let mut selected = Vec::new();
                let mut picks = Vec::new();
                for (key, value) in &rule.facets {
                    let (axis, a) = menu
                        .axes
                        .iter()
                        .enumerate()
                        .find(|(_, a)| a.source == Some(source) && a.key == *key)?;
                    let (choice, c) = a
                        .choices
                        .iter()
                        .enumerate()
                        .find(|(_, c)| c.value.as_ref() == Some(value))?;
                    selected.push((axis, ProcessValue::from(c)));
                    picks.push((axis, choice));
                }
                let count = menu.matches(Some(source), picks).ok()?.count();
                Some(ProcessCoverage { count, selected })
            })
            .collect())
    })
    .await
}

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

    fn point(
        &mut self,
        labels: &HashMap<String, String>,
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
            || self.reference(labels, "entity", &mode.machine().id)
            || self.reference(labels, "quality", &mode.machine().quality)
            || mode
                .required_tile()
                .is_some_and(|v| self.reference(labels, "tile", v))
            || mode
                .required_technology()
                .is_some_and(|v| self.reference(labels, "technology", v))
            || mode.facets().iter().any(|f| {
                [&f.key, &f.value, &f.label, &f.text]
                    .into_iter()
                    .any(|s| self.text(s))
            })
            || mode.port_keys().any(|k| match k {
                DualVar::Item(i) => {
                    self.reference(labels, "item", &i.id)
                        || self.reference(labels, "quality", &i.quality)
                }
                DualVar::Fluid { name, .. } => self.reference(labels, "fluid", name),
                DualVar::Pollution { name } => self.reference(labels, "airborne-pollutant", name),
                _ => false,
            })
    }
}

/// Text lookup shared by the native picker, desktop pages and MCP.
/// The cache borrows both this installation's labels and candidate IDs.
pub struct ProcessSearch<'l, 's> {
    labels: &'l HashMap<String, String>,
    terms: Vec<Term<'s>>,
}

impl<'l, 's> ProcessSearch<'l, 's> {
    fn new<'t>(
        labels: &'l HashMap<String, String>,
        terms: impl IntoIterator<Item = &'t str>,
    ) -> Self {
        Self {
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

    fn words(labels: &'l HashMap<String, String>, text: &str) -> Self {
        let mut search = Self::new(labels, text.split_whitespace());
        search.terms.retain(|term| !term.needle.is_empty());
        search
    }

    pub fn interactive(labels: Option<&'l CatalogLabels>, text: &str) -> Self {
        static EMPTY: std::sync::LazyLock<HashMap<String, String>> =
            std::sync::LazyLock::new(HashMap::new);
        let labels = labels.map_or(&*EMPTY, |l| l.names.as_ref());
        Self::words(labels, text)
    }

    pub fn matches(&mut self, key: &ProcessKey, mode: Option<&'s FrozenProcess>) -> bool {
        self.terms
            .iter_mut()
            .all(|term| term.point(self.labels, key, mode))
    }

    fn choice(&mut self, axis: &ProcessMenuAxis, choice: &'s ProcessMenuChoice) -> bool {
        self.terms.iter_mut().all(|term| {
            choice.text.as_ref().is_some_and(|s| term.text(s))
                || choice.value.as_deref().is_some_and(|s| match axis.catalog {
                    Some(kind) => term.reference(self.labels, kind, s),
                    None => term.text(s),
                })
        })
    }
}

fn window<'s>(
    modes: &'s Processes,
    rows: impl Iterator<Item = usize>,
    search: &mut ProcessSearch<'_, 's>,
    offset: usize,
    limit: usize,
) -> ProcessPage {
    let mut matched = 0;
    let mut entries = Vec::new();
    for index in rows {
        if search.terms.is_empty() && (matched < offset || entries.len() >= limit) {
            matched += 1;
            continue;
        }
        let (key, mode) = modes.at(index).expect("menu belongs to the pinned catalog");
        if search.matches(key, Some(mode)) {
            if matched >= offset && entries.len() < limit {
                entries.push(ProcessOption::from((key, mode)));
            }
            matched += 1;
        }
    }
    ProcessPage {
        entries,
        matched,
        selection: ProcessSelection::default(),
    }
}

/// The MCP name filter is a single normalized substring. Interactive
/// searches can additionally combine separate terms across multiple fields.
pub(crate) fn list_processes(
    store: &PrototypeStore,
    labels: &HashMap<String, String>,
    name: Option<&str>,
    offset: usize,
    limit: usize,
) -> ProcessPage {
    let mut search = ProcessSearch::new(labels, name);
    window(
        Processes::active(store),
        0..Processes::modes(store).len(),
        &mut search,
        offset,
        limit,
    )
}

#[cfg(test)]
mod tests;
