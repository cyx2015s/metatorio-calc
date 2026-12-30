//! Page a provider's actual sequence, keeping duplicate presets and
//! different roles distinct. A skipped preset never becomes a UI row.
use super::*;
use metatorio_core::Fuel;
use metatorio_runtime::{
    MechanicAction as Edit, ModuleAction as Module, SelectionEdit, TemperatureEdit, editor::form,
    suggestion::Recommendations,
};

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct SuggestionEntry {
    /// Ordinal in the unfiltered provider output, independent of the page.
    pub ordinal: usize,
    pub suggestion: Suggestion,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Default, Serialize)]
pub struct SuggestionPage {
    pub total: usize,
    pub matched: usize,
    pub entries: Vec<SuggestionEntry>,
    /// Only the operating points actually referenced by this page.
    pub processes: Vec<ProcessOption>,
}

impl SuggestionPage {
    pub fn into_suggestions(self) -> Vec<Suggestion> {
        self.entries.into_iter().map(|e| e.suggestion).collect()
    }
}

pub async fn suggest(
    state: &AppState,
    context_id: &str,
    flow: DualVar,
    provider: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<SuggestionPage, String> {
    Query {
        pin: None,
        search: String::new(),
        offset,
        limit,
    }
    .read(state, context_id, flow, provider)
    .await
}

pub async fn suggest_page(
    state: &AppState,
    pin: CatalogPin,
    flow: DualVar,
    provider: Option<&str>,
    search: String,
    offset: usize,
) -> Result<SuggestionPage, String> {
    Query {
        pin: Some(&pin),
        search,
        offset,
        limit: PAGE,
    }
    .read(state, &pin.context_id, flow, provider)
    .await
}

struct Query<'a> {
    pin: Option<&'a CatalogPin>,
    search: String,
    offset: usize,
    limit: usize,
}

impl Query<'_> {
    async fn read(
        self,
        state: &AppState,
        id: &str,
        flow: DualVar,
        provider: Option<&str>,
    ) -> Result<SuggestionPage, String> {
        let provider = state.games()?.select::<Recommendations>(provider)?.shared();
        let Self {
            pin,
            search,
            offset,
            limit,
        } = self;
        read_catalog(state, id, pin, move |store, labels| {
            let mut page = SuggestionPage::default();
            let mut search = ProcessSearch::words(labels, &search);
            let modes = Processes::active(store);
            let mut seen = std::collections::HashSet::new();
            provider(store, flow, &mut |suggestion| {
                let ordinal = page.total;
                page.total += 1;
                if !search
                    .terms
                    .iter_mut()
                    .all(|t| t.preset(labels, modes, &suggestion))
                {
                    return;
                }
                page.matched += 1;
                if page.matched <= offset || page.entries.len() == limit {
                    return;
                }
                for edit in &suggestion.preset.fields {
                    if let Edit::Select(SelectionEdit::Process(key)) = edit
                        && let Some(i) = modes.position(key)
                        && seen.insert(i)
                        && let Some(pair) = modes.at(i)
                    {
                        page.processes.push(pair.into());
                    }
                }
                page.entries.push(SuggestionEntry {
                    ordinal,
                    suggestion,
                });
            })?;
            Ok(page)
        })
        .await
    }
}

impl<'s> Term<'s> {
    fn preset(
        &mut self,
        labels: &HashMap<String, String>,
        modes: &'s Processes,
        row: &Suggestion,
    ) -> bool {
        if self.text(&row.name) || row.note.as_deref().is_some_and(|n| self.text(n)) {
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
                Edit::Select(SelectionEdit::Process(key)) => {
                    let mode = modes
                        .position(key)
                        .and_then(|i| modes.at(i))
                        .map(|(_, mode)| mode);
                    if self.point(labels, key, mode) {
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
