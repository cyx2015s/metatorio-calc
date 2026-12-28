//! Resolve cached ports and schedule the plugin outside the workspace lock.
use super::{FactoryId, Host, ProjectId, factory_snapshot};
pub use metatorio_blueprint::plugin::{
    BlueprintExportResult, BlueprintGenerateOptions, BlueprintLogisticsCatalog,
};
use metatorio_runtime::{FactoryEnvironment, ProjectSnapshot};
use std::sync::Arc;
/// 查询当前工程与科技树下可用于蓝图生成的传送带、电线杆、机械臂与堆叠上限目录。
pub async fn get_blueprint_logistics_catalog(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    manual: Option<bool>,
) -> Result<BlueprintLogisticsCatalog, String> {
    let state = host.state();
    let task = super::flow::flow_task(state, project, factory).await?;
    let worker = host.clone();
    let menu = move |settings: FactoryEnvironment, snapshot: &ProjectSnapshot| {
        let ports = super::catalog::blueprint_ports(
            worker.state(),
            &snapshot.resolved_context_id,
            &snapshot.store,
        )?;

        metatorio_blueprint::plugin::logistics_catalog(
            snapshot,
            settings,
            ports,
            manual.unwrap_or_default(),
        )
    };
    super::flow::preview(
        state,
        task,
        |scope| {
            scope
                .factory_environment()
                .cloned()
                .ok_or_else(|| "工厂不存在".into())
        },
        menu,
    )
    .await?
}

/// 为指定普通工厂生成 Factorio 2.1 蓝图字符串与结构化报告。
pub async fn generate_factory_blueprint(
    host: &Arc<dyn Host>,
    project: ProjectId,
    factory: FactoryId,
    opts: BlueprintGenerateOptions,
) -> Result<BlueprintExportResult, String> {
    let snapshot = factory_snapshot(host.state(), project, factory).await?;
    let worker = host.clone();

    tokio::task::spawn_blocking(move || {
        let ports = super::catalog::blueprint_ports(
            worker.state(),
            &snapshot.resolved_context_id,
            &snapshot.store,
        )?;
        opts.generate_for(&snapshot, ports)
    })
    .await
    .map_err(|e| format!("蓝图生成线程异常: {e}"))?
}
