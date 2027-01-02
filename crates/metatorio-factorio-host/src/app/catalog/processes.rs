//! A page borrows the exact installation that supplied the menu. Never
//! send row membership arrays or construct a ProcessOption for a skipped row.
use super::*;
use metatorio_core::{
    IdWithQuality, ProcessKey, ProcessMechanic, Processes, ResourceId, process::ProcessOption,
};
use metatorio_factorio_catalog::processes::ProcessFilter;
use metatorio_factorio_catalog::processes::{CatalogValue, ProcessCatalog};
use metatorio_factorio_project::editor::ProcessSearch;

mod suggestions;
pub use suggestions::*;

use metatorio_runtime::suggestion::PAGE;

/// Only a project with extra inputs needs its own process menu. Shared
/// prototype information and translations still use the base installation.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogProject {
    pub id: ProjectId,
    pub revision: u64,
}

impl CatalogProject {
    pub(super) fn check(self, runtime: &Runtime, context: &str) -> Result<(), String> {
        let row = runtime.state().read_project(self.id).ok_or("项目已关闭")?;
        if row.context_id().or(runtime.active_context()) != Some(context)
            || row.process_revision() != Some(self.revision)
        {
            return Err("项目的生产方式已更改，请重新选择".into());
        }
        Ok(())
    }
}

pub(super) fn for_project(
    state: &FactorioEditor,
    id: &str,
    base: Arc<PrototypeStore>,
    project: Option<CatalogProject>,
) -> Result<Arc<PrototypeStore>, String> {
    let Some(project) = project else {
        return Ok(base);
    };
    with_runtime(state, |runtime| {
        check_store(runtime, id, &StoreIdentity::of(&base))?;
        project.check(runtime, id)?;
        runtime.context_arc(project.id).map_err(|e| e.to_string())
    })
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Deserialize)]
pub struct CatalogPin {
    pub project: Option<CatalogProject>,
    pub session: String,
    pub context_id: String,
    pub stamp: CatalogStamp,
}

impl CatalogPin {
    /// Resolve the same installation and per-project overlay that the desktop publishes,
    /// without materializing the entire prototype index for an MCP page.
    pub async fn resolve(
        state: &FactorioEditor,
        requested: Option<&str>,
        project: Option<ProjectId>,
    ) -> Result<Self, String> {
        let (context_id, project) = if let Some(id) = project {
            with_runtime(state, |runtime| {
                let row = runtime.state().read_project(id).ok_or("项目已关闭")?;
                let context = row
                    .context_id()
                    .or(runtime.active_context())
                    .ok_or("项目没有可用的游戏数据")?;
                if requested
                    .map(str::trim)
                    .is_some_and(|name| !name.is_empty() && name != context)
                {
                    return Err("项目与指定的游戏数据不匹配".into());
                }
                Ok((
                    context.to_owned(),
                    row.process_revision()
                        .map(|revision| CatalogProject { id, revision }),
                ))
            })?
        } else {
            (resolve_context_id(state, requested)?, None)
        };
        let store = context_store_arc(state, &context_id).await?;
        let slot = Slot::for_store(state, &context_id, &store)?;
        let (session, stamp) = slot.identity(state, project)?;
        Ok(Self {
            session,
            context_id,
            project,
            stamp,
        })
    }
}

/// Read-only worksheet calls use the same pin as the installed choices.
pub async fn query_process_editor(
    state: &FactorioEditor,
    pin: CatalogPin,
    provider: String,
    request: serde_json::Value,
) -> Result<serde_json::Value, String> {
    read_catalog(state, &pin, move |store, _| {
        metatorio_factorio_catalog::processes::query_editor(store, &provider, request)
    })
    .await
}

/// Pin before reading any offset. Check again after working off-lock. A
/// same-name reinstall or locale switch also retires the previous selection.
pub async fn read_catalog<R: Send + 'static>(
    state: &FactorioEditor,
    pin: &CatalogPin,
    read: impl FnOnce(&PrototypeStore, &HashMap<String, String>) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    let id = &pin.context_id;
    let store = with_runtime(state, |rt| {
        rt.context_arc_by_id(id)
            .ok_or_else(|| "工作点目录已移除".to_string())
    })?;
    let slot = Slot::for_store(state, id, &store)?;
    let store = for_project(state, id, store, pin.project)?;
    let verify = || {
        let (session, stamp) = slot.identity(state, pin.project)?;
        if pin.session != session || pin.stamp != stamp {
            return Err("工作点目录已变化，请重新选择".to_string());
        }
        Ok(())
    };
    verify()?;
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
    pub editors: Vec<ProcessEditor>,
    pub count: usize,
    pub machines: Vec<IdWithQuality>,
    /// Declared ports shared by all pages, including circulating resources with zero net flow.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<ResourceId>,
    pub sources: Vec<ProcessSource>,
    pub axes: Vec<ProcessAxis>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessEditor {
    pub provider: String,
    pub revision: u32,
    pub label: String,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessSource {
    pub provider: String,
    pub revision: u32,
    pub filterable: bool,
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
    /// Scoped first pages for shared filters. None hides a constant field.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub by_source: Vec<Option<ProcessValues>>,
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

impl ProcessValues {
    fn first<'a>(choices: impl ExactSizeIterator<Item = &'a CatalogValue>) -> Self {
        Self {
            matched: choices.len(),
            entries: choices.take(PAGE).map(ProcessValue::from).collect(),
        }
    }
}

impl From<&CatalogValue> for ProcessValue {
    fn from(choice: &CatalogValue) -> Self {
        Self {
            value: choice.value.clone(),
            text: choice.text.clone(),
        }
    }
}

impl ProcessDirectory {
    pub(super) fn read(store: &PrototypeStore) -> Self {
        let menu = store.projection::<ProcessCatalog>();
        let mut machines = metatorio_data::store::AIndexMap::default();
        for (_, mode) in Processes::modes(store) {
            if let Some(machine) = mode.machine() {
                machines.insert(machine, ());
            }
        }
        Self {
            editors: metatorio_factorio_catalog::processes::editors(store)
                .map(|f| ProcessEditor {
                    provider: f.id().into(),
                    revision: f.revision(),
                    label: f.label.clone(),
                })
                .collect(),
            count: Processes::modes(store).len(),
            machines: machines.into_keys().cloned().collect(),
            resources: Processes::active(store).resources().cloned().collect(),
            sources: menu
                .sources
                .iter()
                .map(|s| ProcessSource {
                    provider: s.provider.clone(),
                    revision: s.revision,
                    filterable: s.filterable,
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
                    values: ProcessValues::first(axis.choices.iter()),
                    by_source: axis
                        .by_source
                        .iter()
                        .map(|offsets| {
                            (!offsets.is_empty()).then(|| {
                                ProcessValues::first(offsets.iter().map(|&i| &axis.choices[i]))
                            })
                        })
                        .collect(),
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
        menu: &'a ProcessCatalog,
    ) -> Result<metatorio_factorio_catalog::processes::ProcessMatches<'a>, String> {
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

    fn at(menu: &ProcessCatalog, row: usize) -> Self {
        let source = menu
            .sources
            .iter()
            .position(|s| s.rows.binary_search(&row).is_ok());
        let picks = menu
            .axes
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                menu.distinguishes(a)
                    && source.is_none_or(|i| {
                        a.source.is_none_or(|owner| owner == i)
                            && a.by_source.get(i).is_none_or(|offsets| !offsets.is_empty())
                    })
            })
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
    state: &FactorioEditor,
    pin: CatalogPin,
    query: ProcessQuery,
) -> Result<ProcessPage, String> {
    read_catalog(state, &pin, move |store, labels| {
        let menu = store.projection::<ProcessCatalog>();
        let modes = Processes::active(store);
        // Focus the declaration even while editing an incomplete payload.
        // A retired key or mismatched installed device cannot replace it.
        let focus = query.focus.and_then(|m| {
            let row = modes.position(&m.process)?;
            (modes.at(row)?.1.machine() == m.machine.as_ref()).then_some(row)
        });
        let mut selection = query.selection;
        if let Some(row) = focus {
            selection = ProcessSelection::at(menu, row);
        }
        let rows = selection.rows(menu)?;
        let order = focus
            .into_iter()
            .chain(rows.filter(move |i| Some(*i) != focus));
        let mut search = ProcessSearch::words(store, Some(labels), &query.search);
        let mut result = window(modes, order, &mut search, query.offset, PAGE);
        result.selection = selection;
        Ok(result)
    })
    .await
}

pub async fn process_lookup(
    state: &FactorioEditor,
    pin: CatalogPin,
    keys: Vec<ProcessKey>,
) -> Result<Vec<ProcessOption>, String> {
    read_catalog(state, &pin, move |store, _| {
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
    state: &FactorioEditor,
    pin: CatalogPin,
    axis: usize,
    source: Option<usize>,
    search: String,
    offset: usize,
) -> Result<ProcessValues, String> {
    read_catalog(state, &pin, move |store, labels| {
        let menu = store.projection::<ProcessCatalog>();
        let axis = menu.axes.get(axis).ok_or("工作点维度已变化")?;
        let mut filter = ProcessSearch::words(store, Some(labels), &search);
        let mut entries = Vec::new();
        let mut matched = 0;
        let subset = match source {
            Some(i) if i >= menu.sources.len() || axis.source.is_some_and(|s| s != i) => {
                return Err("工作点筛选轴与所选来源不符".into());
            }
            Some(i) => axis.by_source.get(i),
            None => None,
        };
        let choices = (0..subset.map_or(axis.choices.len(), Vec::len))
            .map(|i| &axis.choices[subset.map_or(i, |offsets| offsets[i])]);
        for c in choices.filter(|c| filter.choice(axis, c)) {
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
    state: &FactorioEditor,
    pin: CatalogPin,
    rules: Vec<ProcessFilter>,
) -> Result<Vec<Option<ProcessCoverage>>, String> {
    read_catalog(state, &pin, move |store, _| {
        let menu = store.projection::<ProcessCatalog>();
        Ok(rules
            .iter()
            .map(|rule| {
                let resolved = menu.resolve(rule).ok()?;
                let selected = resolved
                    .picks
                    .into_iter()
                    .map(|(field, index)| {
                        (field, ProcessValue::from(&menu.axes[field].choices[index]))
                    })
                    .collect();
                let count = resolved.rows.count();
                Some(ProcessCoverage { count, selected })
            })
            .collect())
    })
    .await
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
        if search.is_empty() && (matched < offset || entries.len() >= limit) {
            matched += 1;
            continue;
        }
        let (key, mode) = modes.at(index).expect("menu belongs to the pinned catalog");
        if search.matches(key, Some(mode)) {
            if matched >= offset && entries.len() < limit {
                let mut option = ProcessOption::from((key, mode));
                if mode.needs_tile() {
                    option.tile = search.unique_tile(key, mode).map(str::to_owned);
                }
                entries.push(option);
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
pub fn list_processes(
    store: &PrototypeStore,
    labels: &HashMap<String, String>,
    name: Option<&str>,
    offset: usize,
    limit: usize,
) -> ProcessPage {
    let modes = Processes::active(store);
    let mut search = ProcessSearch::new(store, labels, name);
    window(
        modes,
        0..Processes::modes(store).len(),
        &mut search,
        offset,
        limit,
    )
}

#[cfg(test)]
mod tests;
