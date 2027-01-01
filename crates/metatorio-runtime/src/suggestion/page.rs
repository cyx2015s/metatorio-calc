//! Page a provider's actual sequence. Keep duplicate presets and distinct
//! roles. A skipped frozen point need not construct a command or notes.
use super::{Recommendations, Suggestion, Suggestions};
use metatorio_core::{ProcessKey, Resource, process::ProcessOption};
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::{MechanicAction as Edit, SelectionEdit};
use metatorio_factorio_project::editor::ProcessSearch;
use serde::Serialize;
use std::collections::HashMap;

pub const PAGE: usize = 40;

/// Search by prototype ID, visible title or a combination of terms.
/// Offset counts matches, ordinal counts all provider offers.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecommendationQuery {
    pub resource: Resource,
    #[serde(default)]
    pub search: String,
    #[serde(default)]
    pub offset: usize,
}

impl RecommendationQuery {
    pub fn page(
        self,
        provider: &<Recommendations as metatorio_games::Capability>::Provider,
        store: &PrototypeStore,
        labels: Option<&HashMap<String, String>>,
        limit: usize,
    ) -> Result<SuggestionPage, String> {
        let mut rows = Collector {
            page: SuggestionPage::default(),
            search: ProcessSearch::words(store, labels, &self.search),
            seen: std::collections::HashSet::new(),
            offset: self.offset,
            limit,
        };
        provider(store, self.resource, &mut rows)?;
        Ok(rows.page)
    }
}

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

struct Collector<'l, 's> {
    page: SuggestionPage,
    search: ProcessSearch<'l, 's>,
    seen: std::collections::HashSet<usize>,
    offset: usize,
    limit: usize,
}

impl Collector<'_, '_> {
    fn visit(&mut self, hit: bool, build: impl FnOnce() -> Suggestion) {
        let page = &mut self.page;
        let ordinal = page.total;
        page.total += 1;
        if !hit {
            return;
        }
        page.matched += 1;
        if page.matched <= self.offset || page.entries.len() == self.limit {
            return;
        }
        let suggestion = build();
        for edit in &suggestion.preset.fields {
            if let Edit::Select(SelectionEdit::Process(key)) = edit
                && let Some(i) = self.search.processes().position(&key.key)
                && self.seen.insert(i)
                && let Some(pair) = self.search.processes().at(i)
            {
                page.processes.push(pair.into());
            }
        }
        page.entries.push(SuggestionEntry {
            ordinal,
            suggestion,
        });
    }
}

impl Suggestions for Collector<'_, '_> {
    fn push(&mut self, row: Suggestion) {
        let hit = self.search.matches_preset(&row);
        self.visit(hit, || row);
    }

    fn process(
        &mut self,
        key: &ProcessKey,
        tile: Option<&str>,
        host: Option<&metatorio_core::Location>,
        role: &str,
        note: &dyn Fn() -> Option<String>,
    ) {
        let hit = self.search.is_empty() || self.search.matches_at(Some(key), host, None, tile);
        self.visit(hit, || Suggestion::process(key, tile, host, role, note()));
    }
}
