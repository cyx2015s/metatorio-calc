//! The host pins the installation and locale around an off-lock query.
use super::*;
use metatorio_core::Resource;
use metatorio_runtime::suggestion::{RecommendationQuery, Recommendations};
pub use metatorio_runtime::suggestion::{SuggestionEntry, SuggestionPage};

pub async fn suggest(
    state: &FactorioEditor,
    context_id: &str,
    resource: impl Into<Resource>,
    provider: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<SuggestionPage, String> {
    read(
        state,
        context_id,
        None,
        provider,
        RecommendationQuery {
            resource: resource.into(),
            search: String::new(),
            offset,
        },
        limit,
    )
    .await
}

pub async fn suggest_page(
    state: &FactorioEditor,
    pin: CatalogPin,
    resource: impl Into<Resource>,
    provider: Option<&str>,
    search: String,
    offset: usize,
) -> Result<SuggestionPage, String> {
    read(
        state,
        &pin.context_id,
        Some(&pin),
        provider,
        RecommendationQuery {
            resource: resource.into(),
            search,
            offset,
        },
        PAGE,
    )
    .await
}

async fn read(
    state: &FactorioEditor,
    id: &str,
    pin: Option<&CatalogPin>,
    provider: Option<&str>,
    query: RecommendationQuery,
    limit: usize,
) -> Result<SuggestionPage, String> {
    let provider = state.games()?.select::<Recommendations>(provider)?.shared();
    read_catalog(state, id, pin, move |store, labels| {
        query.page(provider.as_ref(), store, Some(labels), limit)
    })
    .await
}
