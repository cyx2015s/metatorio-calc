use super::*;

/// Editor data only. The workspace owns file status, tab stamps and close.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct FactorioSync {
    #[serde(flatten)]
    pub snapshot: metatorio_factorio_project::DocumentSync,
    /// Read with project bindings, not from the independent context list.
    pub active_context: Option<String>,
    pub catalog_stamps: Vec<(String, CatalogStamp)>,
}

pub async fn sync_document(
    host: &Arc<FactorioEditor>,
    base: Option<u64>,
) -> Result<FactorioSync, String> {
    host.resume().await;
    let host = host.clone();
    tokio::task::spawn_blocking(move || {
        let state = &host;
        let (task, active_context, catalog_stamps) = with_runtime(state, |runtime| {
            Ok((
                runtime.sync_task(base),
                runtime.active_context().map(str::to_owned),
                catalog::stamps(state, runtime)?,
            ))
        })?;
        Ok(FactorioSync {
            snapshot: task(),
            active_context,
            catalog_stamps,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}
