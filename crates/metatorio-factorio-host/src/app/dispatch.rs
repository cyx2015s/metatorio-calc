use super::*;

/// Load a pinned game outside the document lock *before* validating an
/// edit. A genuinely offline project must remain editable. A guard obtained
/// before a successful load will be rechecked against the new generation.
pub(crate) async fn prepare_edit_context(
    state: &FactorioEditor,
    message: &AppMessage,
) -> Result<(), metatorio_factorio_project::Diagnostic> {
    use metatorio_factorio_project::ProjectAction;
    if let AppMessage::Project {
        action: ProjectAction::SetContext { context },
        ..
    } = message
    {
        if let Some(id) = context {
            ensure_context_loaded_offlock(state, id)
                .await
                .map_err(|reason| {
                    metatorio_factorio_project::Diagnostic::new("context-unavailable", reason)
                })?;
        }
    } else if !matches!(message, AppMessage::Application(_))
        && let Some(project) = message.project()
    {
        // An unrelated offline edit does not depend on installing a new store.
        let _ = ensure_context_for_project_offlock(state, project).await;
    }
    Ok(())
}

/// The initial edit check and capture share one short lock. A worker may
/// prepare values, but cannot commit anything if the caller goes away.
pub(crate) enum PendingEdit {
    Complete(DispatchResult),
    BestModules(metatorio_runtime::solve::BestModulesTask),
}

impl PendingEdit {
    pub(crate) async fn finish(
        self,
        state: &FactorioEditor,
    ) -> Result<DispatchResult, metatorio_factorio_project::Diagnostic> {
        let task = match self {
            Self::Complete(result) => return Ok(result),
            Self::BestModules(task) => task,
        };
        let prepared = tokio::task::spawn_blocking(move || task.resolve())
            .await
            .map_err(|e| format!("最佳插件计算线程异常：{e}"))??;
        let mut runtime = state.runtime.lock()?;
        prepared.publish(&mut runtime)
    }
}

/// Shared by all live hosts. A selected destination can disappear between
/// reading it and taking the document lock. File import and offline repair
/// intentionally permit a document to refer to a missing context.
pub(crate) fn commit_edit(
    runtime: &mut Runtime,
    expected: Option<&metatorio_runtime::EditGuard>,
    message: AppMessage,
) -> Result<PendingEdit, metatorio_factorio_project::Diagnostic> {
    if let AppMessage::Project {
        action: metatorio_factorio_project::ProjectAction::SetContext { context: Some(id) },
        ..
    } = &message
        && runtime.context_store_by_id(id).is_none()
    {
        return Err(metatorio_factorio_project::RuntimeError::ContextNotFound(id.clone()).into());
    }
    if let Some(task) = runtime.best_modules_task(&message) {
        if let Some(guard) = expected {
            runtime.check_edit(guard, &message)?;
        }
        return Ok(PendingEdit::BestModules(task?));
    }
    match expected {
        Some(guard) => runtime.dispatch_checked(guard, message),
        None => runtime.dispatch(message).map_err(Into::into),
    }
    .map(PendingEdit::Complete)
}

pub async fn dispatch(
    host: &Arc<FactorioEditor>,
    message: AppMessage,
) -> Result<DispatchResult, metatorio_factorio_project::Diagnostic> {
    dispatch_guarded(host, None, message, None).await
}

metatorio_json::json_record! {
    #[cfg_attr(feature = "specta", derive(specta::Type))]
    #[derive(Debug, schemars::JsonSchema)]
    #[schemars(deny_unknown_fields)]
    pub struct DocumentCursor {
        pub session: String,
        pub revision: u64,
    }
}

/// Keep the project edit wire format. Both records reject unknown fields,
/// so a partial project guard cannot fall through as a history cursor.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum DispatchGuard {
    Project(metatorio_runtime::EditGuard),
    History(DocumentCursor),
}

/// Check the workspace cursor and reduce under the same write lock. Only a
/// project guard can apply to the follow-up commands of a successful edit.
pub(crate) fn commit_dispatch(
    runtime: &mut Runtime,
    expected: Option<DispatchGuard>,
    message: AppMessage,
) -> Result<
    (PendingEdit, Option<metatorio_runtime::EditGuard>),
    metatorio_factorio_project::Diagnostic,
> {
    let edit = match expected {
        None => None,
        Some(DispatchGuard::Project(guard)) => Some(guard),
        Some(DispatchGuard::History(base)) => {
            if !matches!(message, AppMessage::History { .. }) {
                return Err(metatorio_factorio_project::Diagnostic::new(
                    "stale-edit",
                    "工作区历史版本仅用于撤销或重做",
                ));
            }
            runtime.check_history_cursor(&base.session, base.revision)?;
            None
        }
    };
    Ok((commit_edit(runtime, edit.as_ref(), message)?, edit))
}

pub async fn dispatch_desktop(
    host: &Arc<FactorioEditor>,
    expected: Option<DispatchGuard>,
    message: AppMessage,
    run_id: Option<&str>,
) -> Result<DispatchResult, metatorio_factorio_project::Diagnostic> {
    if matches!(message, AppMessage::History { .. })
        != matches!(expected, Some(DispatchGuard::History(_)))
    {
        return Err(metatorio_factorio_project::Diagnostic::new(
            "stale-edit",
            "请仅在撤销或重做时提供当前工作区的历史版本",
        ));
    }
    // A read-only recompute intentionally uses the latest inputs on its
    // queue. Every other project action must bring its UI publication.
    if expected.is_none()
        && message.project().is_some()
        && !matches!(
            message,
            AppMessage::Edit {
                action: ScopeAction::Solve(SolveAction::Recompute),
                ..
            }
        )
    {
        return Err(metatorio_factorio_project::Diagnostic::new(
            "stale-edit",
            "请从已同步的项目提交编辑",
        ));
    }
    // Only a plan has an interruptible preparation phase before its edit.
    // Never report a regular dispatch as cancelled after it already wrote.
    let running = if let Some(id) = run_id {
        if !matches!(
            message,
            AppMessage::Edit {
                action: ScopeAction::Solve(SolveAction::AutoPlan),
                ..
            }
        ) {
            return Err(metatorio_factorio_project::Diagnostic::new(
                "invalid-request",
                "仅自动规划接受取消任务标识",
            ));
        }
        Some(host.tasks().begin(id)?)
    } else {
        None
    };
    dispatch_guarded(
        host,
        expected,
        message,
        running.as_ref().map(|job| job.token()),
    )
    .await
}

/// Native editors use a project guard for drafts and dispatch_at for history.
pub async fn dispatch_edit(
    host: &Arc<FactorioEditor>,
    expected: Option<metatorio_runtime::EditGuard>,
    message: AppMessage,
) -> Result<DispatchResult, metatorio_factorio_project::Diagnostic> {
    dispatch_guarded(host, expected.map(DispatchGuard::Project), message, None).await
}

pub(super) async fn dispatch_guarded(
    host: &Arc<FactorioEditor>,
    expected: Option<DispatchGuard>,
    message: AppMessage,
    planning: Option<&CancellationToken>,
) -> Result<DispatchResult, metatorio_factorio_project::Diagnostic> {
    let (outcome, edit) = submit(host, expected, message, planning.is_none(), |_| Ok(())).await?;
    finish_dispatch(host, outcome, edit.as_ref(), planning).await
}

/// Compare a draft's document and game inputs and commit under the same lock.
/// The optional precondition covers a concurrent dispatch from any other client.
pub async fn dispatch_at(
    host: &Arc<FactorioEditor>,
    expected: Option<metatorio_runtime::InputVersion>,
    message: AppMessage,
) -> Result<DispatchResult, metatorio_factorio_project::Diagnostic> {
    let (outcome, _) = submit(host, None, message, true, move |runtime| {
        if expected.is_some_and(|version| runtime.input_version() != version) {
            return Err(metatorio_factorio_project::Diagnostic::new(
                "stale-document",
                "编辑期间工程或游戏数据已更改，请核对最新内容后重试",
            ));
        }
        Ok(())
    })
    .await?;
    finish_dispatch(host, outcome, None, None).await
}

/// Return the solve and diagnostics alongside the edit for clients that
/// await a receipt instead of listening to desktop notifications.
pub async fn dispatch_with_report(
    host: &Arc<FactorioEditor>,
    workspace: WorkspaceId,
    expected: Option<DispatchGuard>,
    message: AppMessage,
) -> Result<(DispatchResult, CommandOutcome), metatorio_factorio_project::Diagnostic> {
    let (mut outcome, edit) = submit(host, expected, message, true, move |runtime| {
        if runtime.workspace_id() != workspace {
            return Err(metatorio_factorio_project::Diagnostic::new(
                "stale-edit",
                "请求执行期间工作区已更换，请核对当前工程",
            ));
        }
        Ok(())
    })
    .await?;
    let report = run_dispatch_commands(host, &mut outcome, edit.as_ref(), None).await?;
    Ok((outcome, report))
}

/// Check the submitting client's base and commit under the very same lock.
/// Resolving best-module requests runs outside the lock, with guarded publication.
async fn submit(
    host: &Arc<FactorioEditor>,
    expected: Option<DispatchGuard>,
    message: AppMessage,
    load_context: bool,
    check: impl FnOnce(&Runtime) -> Result<(), metatorio_factorio_project::Diagnostic> + Send + 'static,
) -> Result<
    (DispatchResult, Option<metatorio_runtime::EditGuard>),
    metatorio_factorio_project::Diagnostic,
> {
    if load_context {
        prepare_edit_context(host, &message).await?;
    }
    let editor = host.clone();
    let (pending, edit) = tokio::task::spawn_blocking(move || {
        let mut runtime = editor.runtime.lock()?;
        check(&runtime)?;
        commit_dispatch(&mut runtime, expected, message)
    })
    .await
    .map_err(|e| format!("提交编辑失败：{e}"))??;
    Ok((pending.finish(host).await?, edit))
}

pub(super) async fn finish_dispatch(
    host: &Arc<FactorioEditor>,
    mut outcome: DispatchResult,
    expected: Option<&metatorio_runtime::EditGuard>,
    planning: Option<&CancellationToken>,
) -> Result<DispatchResult, metatorio_factorio_project::Diagnostic> {
    let CommandOutcome {
        effect,
        errors,
        diagnostics,
        ..
    } = run_dispatch_commands(host, &mut outcome, expected, planning).await?;
    if !errors.is_empty() {
        if matches!(
            outcome.commands.as_slice(),
            [RuntimeCommand::AutoPlan { .. }]
        ) && effect.is_none()
        {
            return Err(diagnostics
                .into_iter()
                .last()
                .unwrap_or_else(|| errors.join("\n").into()));
        }
        host.events.command_error.publish(&diagnostics);
    }
    Ok(outcome)
}
