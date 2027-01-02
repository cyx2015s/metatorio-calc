//! The host pins the installation and locale around an off-lock query.
use super::*;
use crate::app::PreviewRequest;
use metatorio_core::Resource;
use metatorio_runtime::solve::FactoryTask;
use metatorio_runtime::suggestion::{RecommendationQuery, Recommendations};
pub use metatorio_runtime::suggestion::{SuggestionEntry, SuggestionPage};

pub async fn suggest(
    state: &FactorioEditor,
    pin: &CatalogPin,
    resource: impl Into<Resource>,
    provider: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<SuggestionPage, String> {
    read(
        state,
        pin,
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
    request: Option<PreviewRequest>,
    resource: impl Into<Resource>,
    provider: Option<&str>,
    search: String,
    offset: usize,
) -> Result<SuggestionPage, String> {
    let task = request
        .as_ref()
        .map(|r| {
            with_runtime(state, |runtime| {
                let guard = runtime.edit_guard(r.project).map_err(|e| e.to_string())?;
                if r.session != pin.session
                    || guard.session != r.session
                    || guard.revision != r.revision
                    || Some(guard.context_generation) != r.context_generation
                {
                    return Err("工程或游戏数据已更改，请重新请求供需建议".into());
                }
                let task = runtime
                    .factory_task(r.project, r.scope)
                    .map_err(|e| e.to_string())?;
                if let Some(project) = pin.project {
                    if project.id != r.project {
                        return Err("当前项目与生产方式目录不匹配".into());
                    }
                    project.check(runtime, &pin.context_id)?;
                } else {
                    check_store(runtime, &pin.context_id, &StoreIdentity::of(task.store()))?;
                }
                Ok(task)
            })
        })
        .transpose()?;
    read(
        state,
        &pin,
        task,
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
    pin: &CatalogPin,
    task: Option<FactoryTask>,
    provider: Option<&str>,
    query: RecommendationQuery,
    limit: usize,
) -> Result<SuggestionPage, String> {
    let provider = state.games()?.select::<Recommendations>(provider)?.shared();
    read_catalog(state, pin, move |store, labels| match task {
        Some(task) => query.in_factory(provider.as_ref(), task, Some(labels), limit),
        None => query.page(provider.as_ref(), store.into(), Some(labels), limit),
    })
    .await
}
