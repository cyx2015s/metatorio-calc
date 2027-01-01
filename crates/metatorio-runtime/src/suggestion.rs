//! Optional, read-only Factorio recommendations. A provider receives the
//! selected prototype catalog and a flow, never an editable workspace.

use crate::{MechanicAction, MechanicKind, NewMechanic, SelectionEdit};
use metatorio_core::{Location, ProcessKey, Resource, process::RouteEnd};
use metatorio_data::store::PrototypeStore;
use serde::Serialize;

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
    type Provider =
        dyn Fn(&PrototypeStore, Resource, &mut dyn Suggestions) -> Result<(), String> + Send + Sync;
}

impl Recommendations {
    /// Collect a complete ordered answer for callers that need every row.
    pub fn collect(
        provider: &<Self as metatorio_games::Capability>::Provider,
        store: &PrototypeStore,
        resource: impl Into<Resource>,
    ) -> Result<Vec<Suggestion>, String> {
        let mut rows = Vec::new();
        provider(store, resource.into(), &mut |row| rows.push(row))?;
        Ok(rows)
    }
}

impl metatorio_games::Operation for Recommendations {
    type Document = crate::factorio::Project;
    type Input = RecommendationQuery;
    fn invoke<'a>(
        document: &'a Self::Document,
        recommend: metatorio_games::Selected<'a, Self>,
        mut query: RecommendationQuery,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        if query.resource.location.is_none() {
            let scope = document
                .runtime()
                .state()
                .read_scope(document.id(), document.scope())
                .ok_or("已选择的工厂不存在")?;
            query.resource.location = scope.factory_environment().default_location();
        }
        Ok(document.answer(query.page(recommend.provider, document.store(), None, PAGE)?))
    }
}

/// Install this command once, alongside the Factorio document. The host
/// chooses its providers separately.
pub fn install_service(app: &mut ecs_app::App) {
    use metatorio_games::Service;
    app.provide::<Service>(Service::command::<Recommendations>(
        "供需推荐",
        "按资源及关键词查找生产和消耗机制。每页最多 40 条，offset 跳过指定数量的匹配结果。",
    ));
}

/// 目录中的候选机制。仅按名称匹配或需要额外编辑、降温时在 note 中说明。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    /// The activity can be inserted into any matching table. Its host
    /// may differ from the queried inventory (e.g. remote production).
    pub preset: NewMechanic,
    /// An installation selected by the binding, which can differ from
    /// the requested inventory. Omitted if inherited or still to be chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<Location>,
    /// The endpoint tied to the inventory in the query, independent of
    /// the final net direction after adding any fixed inputs and outputs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_end: Option<RouteEnd>,
    pub name: String,
    /// 目录中 producer 产出该流，consumer 消耗该流，return 仅表示内部回流。
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Collectors and provider decorators can simply supply a closure. When
/// the entire preset is a single frozen choice, a paged consumer can
/// decide whether to retain it before building a command or its notes.
pub trait Suggestions {
    fn push(&mut self, row: Suggestion);

    fn process(
        &mut self,
        key: &ProcessKey,
        host: Option<&Location>,
        role: &str,
        note: &dyn Fn() -> Option<String>,
    ) {
        self.push(Suggestion::process(key, host, role, note()));
    }
}

impl<F: FnMut(Suggestion)> Suggestions for F {
    fn push(&mut self, row: Suggestion) {
        self(row);
    }
}

impl Suggestion {
    pub fn process(
        key: &ProcessKey,
        host: Option<&Location>,
        role: &str,
        note: Option<String>,
    ) -> Self {
        let choose = MechanicAction::Select(SelectionEdit::Process(key.clone()));
        Self {
            preset: NewMechanic::new(MechanicKind::Process).with(choose),
            host: host.cloned(),
            matched_end: None,
            name: key.to_string(),
            role: role.to_owned(),
            note,
        }
    }
}
