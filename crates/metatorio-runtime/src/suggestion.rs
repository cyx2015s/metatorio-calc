//! Optional, read-only Factorio recommendations. A provider receives the
//! selected prototype catalog and a flow, never an editable workspace.

use metatorio_core::Resource;
use metatorio_data::store::PrototypeStore;
use metatorio_factorio_catalog::preset::{Suggestion, Suggestions};

mod page;
pub use page::{PAGE, RecommendationQuery, SuggestionEntry, SuggestionPage};

/// The provider emits suggestions in its chosen order. One preset may
/// serve several roles. For the same installation and input, emit the
/// same sequence on every call so different pages refer to the same
/// occurrences. Discard any partial result if the provider fails.
pub struct Recommendations;

impl metatorio_games::Capability for Recommendations {
    const GAME: &'static str = metatorio_factorio_catalog::ID;
    const ID: &'static str = "recommend";
    type Provider = metatorio_factorio_catalog::preset::Recommender;
}

impl Recommendations {
    /// Collect a complete ordered answer for callers that need every row.
    pub fn collect(
        provider: &<Self as metatorio_games::Capability>::Provider,
        store: &PrototypeStore,
        resource: impl Into<Resource>,
    ) -> Result<Vec<Suggestion>, String> {
        let mut rows = Vec::new();
        provider(store.into(), resource.into(), &mut |row| rows.push(row))?;
        Ok(rows)
    }
}

impl metatorio_games::Operation<crate::factorio::Project> for Recommendations {
    type Input = RecommendationQuery;
    fn invoke<'a>(
        document: &'a crate::factorio::Project,
        recommend: metatorio_games::Selected<'a, Self>,
        query: RecommendationQuery,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        let task = document
            .runtime()
            .factory_task(document.id(), document.scope())
            .map_err(|e| e.to_string())?;
        Ok(document.answer(query.in_factory(recommend.provider, task, None, PAGE)?))
    }
}

/// Install this command once, alongside the Factorio document. The host
/// chooses its providers separately.
pub fn install_service(app: &mut ecs_app::App) {
    use metatorio_games::Service;
    app.provide::<Service>(
        Service::command::<crate::factorio::Project, Recommendations>(
            "供需推荐",
            "按资源及关键词查找生产和消耗机制。每页最多 40 条，offset 跳过指定数量的匹配结果。",
        ),
    );
}
