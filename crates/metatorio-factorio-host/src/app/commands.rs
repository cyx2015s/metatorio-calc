use super::*;

/// 一条（或一组嵌套）命令的执行结果。
///
/// 失败时 GUI 侧已经 `emit` 了错误事件；`errors` 是给**发起方**（MCP 工具、
/// 未来的其它适配层）的显式回执——否则调用方只能看到 `solve: null`，无法区分
/// 「无解」「参数无效」「什么都没做」。
#[derive(Default)]
pub(crate) struct CommandOutcome {
    /// 求解类命令的结构化产出。
    pub(super) effect: Option<(ScopedSolution, SolveOrigin)>,
    /// A nested plan or cleanup may commit before its persistence and re-solve.
    pub(super) changed: bool,
    /// 失败信息（按发生顺序累积；GUI 事件不受影响）。
    pub(super) errors: Vec<String>,
    pub(super) diagnostics: Vec<metatorio_runtime::Diagnostic>,
}

impl CommandOutcome {
    pub(super) fn published(host: &Arc<dyn FactorioHost>, receipt: &DispatchResult) -> Self {
        if receipt.changed {
            host.state().changed(Some(receipt.revision));
        }
        Self {
            changed: receipt.changed,
            ..Self::default()
        }
    }

    pub(super) fn done(effect: ScopedSolution, origin: SolveOrigin) -> Self {
        Self {
            effect: Some((effect, origin)),
            ..Self::default()
        }
    }

    pub(super) fn failed(error: impl Into<metatorio_runtime::Diagnostic>) -> Self {
        let diagnostic = error.into();
        Self {
            effect: None,
            changed: false,
            errors: vec![diagnostic.message.clone()],
            diagnostics: vec![diagnostic],
        }
    }

    /// 合并嵌套命令的结果：保留第一个求解产出，错误全部累积。
    pub(super) fn absorb(&mut self, other: CommandOutcome) {
        self.changed |= other.changed;
        if self.effect.is_none() {
            self.effect = other.effect;
        }
        self.errors.extend(other.errors);
        self.diagnostics.extend(other.diagnostics);
    }
}

#[derive(Default)]
pub(crate) struct CommandResults {
    pub(crate) solve: Option<ScopedSolution>,
    pub(crate) errors: Vec<String>,
    pub(crate) diagnostics: Vec<metatorio_runtime::Diagnostic>,
    pub(super) changed: bool,
}

/// Both desktop and MCP dispatch observe the same publication, errors and
/// history. A command may publish a plan or a cleanup after the reducer.
/// An unrelated concurrent write must not be counted as this request's edit.
pub(crate) async fn run_dispatch_commands(
    host: &Arc<dyn FactorioHost>,
    outcome: &mut DispatchResult,
    expected: Option<&metatorio_runtime::EditGuard>,
    planning: Option<&CancellationToken>,
) -> Result<CommandResults, metatorio_runtime::Diagnostic> {
    if outcome.changed {
        host.state().changed(Some(outcome.revision));
    }
    // A normal edit invalidates its own guard. An explicit save or plan
    // must validate its guard again before accessing any project inputs.
    let pending = expected.filter(|_| !outcome.changed);
    let commands = run_commands(&outcome.commands, |command| {
        execute_guarded_command(host, host.state(), command, pending, planning)
    })
    .await;
    outcome.changed |= commands.changed;
    with_runtime(host.state(), |runtime| {
        // Keep the focus returned by same-revision undo/redo. A later
        // publication needs the history and revision from the same read.
        if outcome.revision != runtime.state().revision() {
            outcome.revision = runtime.state().revision();
            outcome.history = runtime.state().history_status();
        }
        Ok(())
    })?;
    Ok(commands)
}

pub(super) async fn run_commands<'a, F, Fut>(
    commands: &'a [RuntimeCommand],
    mut execute: F,
) -> CommandResults
where
    F: FnMut(&'a RuntimeCommand) -> Fut,
    Fut: std::future::Future<Output = CommandOutcome>,
{
    let mut results = CommandResults::default();
    // Shared settings can invalidate siblings. State orders the edited
    // table first. Its failed solve must not inherit a sibling's answer.
    let primary = commands.iter().find_map(|command| match command {
        RuntimeCommand::Recompute { project, target }
        | RuntimeCommand::AutoPlan { project, target }
        | RuntimeCommand::Cleanup {
            project, target, ..
        } => Some((*project, *target)),
        _ => None,
    });
    for (index, command) in commands.iter().enumerate() {
        // CloseDecision::Save emits this pair. Let CloseProject do the write
        // and conditional close in one operation, preserving both commands in
        // the receipt. A failed save must never fall through to a discard.
        if let RuntimeCommand::Persist {
            project,
            path: None,
        } = command
            && matches!(commands.get(index + 1), Some(RuntimeCommand::CloseProject { project: p }) if p == project)
        {
            continue;
        }
        let outcome = execute(command).await;
        if let Some((solution, _)) = outcome.effect
            && primary.is_none_or(|key| key == solution.scope_key())
        {
            results.solve.get_or_insert(solution);
        }
        results.changed |= outcome.changed;
        results.errors.extend(outcome.errors);
        results.diagnostics.extend(outcome.diagnostics);
    }
    results
}

/// Use the command's initial scope before a store is available. On every
/// attempt capture the exact version under the same lock as the snapshot.
/// Never re-label a late failure at emit time.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SolveOrigin {
    pub(crate) workspace: WorkspaceId,
    pub(crate) revision: u64,
    pub(crate) context_generation: Option<u64>,
    pub(super) planning_version: Option<u64>,
}

impl SolveOrigin {
    pub(crate) fn capture(runtime: &Runtime, project: ProjectId) -> Self {
        Self {
            workspace: runtime.workspace_id(),
            revision: runtime.state().revision(),
            context_generation: runtime.context_generation(project),
            planning_version: None,
        }
    }

    pub(super) fn read(
        runtime: &Runtime,
        project: ProjectId,
        scope: metatorio_runtime::analysis::AnalysisScope,
    ) -> Self {
        Self {
            planning_version: runtime.state().planning_version(project, scope),
            ..Self::capture(runtime, project)
        }
    }

    // run_numeric takes a frame even on a cache hit. Its final take is the
    // one that validated the result, not a later view of the live runtime.
    pub(super) fn validated(
        origin: Option<Self>,
        revision: u64,
        generation: Option<u64>,
    ) -> Result<Self, String> {
        origin
            .filter(|o| {
                o.revision == revision && generation.is_some() && o.context_generation == generation
            })
            .ok_or_else(|| "求解来源与已验证的工程版本或游戏数据不符".to_owned())
    }

    pub(super) fn written(snapshot: &metatorio_runtime::ProjectSnapshot, revision: u64) -> Self {
        Self {
            workspace: snapshot.workspace_id(),
            revision,
            context_generation: Some(snapshot.context_generation),
            planning_version: None,
        }
    }

    // A post-write solve may belong to a different workspace, even when
    // all counters match. Metadata edits within one workspace remain valid.
    pub(super) fn covers_plan(self, solved: Self) -> bool {
        self.workspace == solved.workspace
            && self.context_generation.is_some()
            && self.context_generation == solved.context_generation
            && (solved.revision == self.revision
                || solved.revision > self.revision
                    && solved.planning_version.is_some_and(|v| v <= self.revision))
    }

    pub(super) fn initial(state: &FactorioEditor, project: ProjectId) -> Option<Self> {
        with_runtime(state, |r| Ok(Self::capture(r, project))).ok()
    }
}

pub(super) fn stale_plan() -> metatorio_runtime::Diagnostic {
    metatorio_runtime::Diagnostic::new(
        STALE_PLAN,
        "规划方案已应用，但重解时工程、规划条件或游戏数据已变化。最新求解不代表本次规划，请核对工程后重新规划。",
    )
}

/// 在共享运行时上执行单条 [`RuntimeCommand`] 的副作用，并广播常规事件使 GUI 保持同步。
///
/// 每条分支只在自己的**短临界区**内持锁；求解（Recompute / AutoPlan）与
/// 文件/上下文 IO 都在锁外进行，因此本函数是 `async` 的。
///
/// 返回 [`CommandOutcome`]：求解类命令带上 `ScopedSolution` 供 MCP 等非 GUI
/// 消费方直接取用；任何失败都会记录在 `errors` 里（同时仍 emit 事件）。
pub(crate) async fn execute_command(
    host: &Arc<dyn FactorioHost>,
    state: &FactorioEditor,
    command: &RuntimeCommand,
) -> CommandOutcome {
    execute_guarded_command(host, state, command, None, None).await
}

pub(super) async fn execute_guarded_command(
    host: &Arc<dyn FactorioHost>,
    state: &FactorioEditor,
    command: &RuntimeCommand,
    expected: Option<&metatorio_runtime::EditGuard>,
    planning: Option<&CancellationToken>,
) -> CommandOutcome {
    match command {
        RuntimeCommand::Recompute { project, target } => {
            production::recompute(host, state, *project, *target, None).await
        }
        RuntimeCommand::AutoPlan { project, target } => {
            production::plan(host, state, *project, *target, expected, planning).await
        }
        RuntimeCommand::Cleanup {
            project,
            target,
            action,
        } => production::cleanup(host, state, *project, *target, *action, expected).await,
        RuntimeCommand::Persist { project, .. }
        | RuntimeCommand::SaveProject { project }
        | RuntimeCommand::CloseProject { project } => {
            let destination = match command {
                RuntimeCommand::Persist {
                    path: Some(path), ..
                } => SaveTo::As(path.clone()),
                RuntimeCommand::Persist { path: None, .. } => SaveTo::Automatic,
                RuntimeCommand::SaveProject { .. } => SaveTo::Current,
                _ => SaveTo::BeforeClose,
            };
            match project_io::persist_checked(host, *project, destination, expected).await {
                Ok(None) => CommandOutcome::default(),
                Ok(Some(closed)) => {
                    let mut outcome = CommandOutcome {
                        changed: closed.changed,
                        ..CommandOutcome::default()
                    };
                    for command in &closed.commands {
                        outcome.absorb(Box::pin(execute_command(host, state, command)).await);
                    }
                    outcome
                }
                Err(error) => {
                    CommandOutcome::failed(format!("保存项目 {} 失败: {error}", project.0))
                }
            }
        }
        RuntimeCommand::LoadGameContext {
            executable_path,
            mod_path,
        } => {
            match load_game_context_and_activate(host, executable_path, mod_path.as_deref()).await {
                Ok(_) => {
                    emit_contexts_changed(host, state, None);
                    CommandOutcome::default()
                }
                Err(error) => {
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::LoadCachedContext => {
            // 恢复最近创建的上下文。
            let newest = state.contexts.lock().ok().and_then(|r| r.newest_default());
            match newest {
                Some(id) => {
                    // 读盘解析在锁外完成。
                    match activate_context(host, Some(id)).await {
                        Ok(_) => CommandOutcome::default(),
                        Err(error) => {
                            emit(host, "context-error", error.clone());
                            CommandOutcome::failed(error)
                        }
                    }
                }
                None => {
                    let error = "没有缓存的游戏数据".to_string();
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::SetActiveContext { context } => {
            match activate_context(host, context.clone()).await {
                Ok(_) => CommandOutcome::default(),
                Err(error) => {
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::RenameContext { id, name } => {
            match rename_registered_context(host, id.clone(), name.clone()).await {
                Ok(_) => CommandOutcome::default(),
                Err(error) => {
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::DeleteContext { id } => {
            match delete_registered_context(host, id.clone()).await {
                Ok(_) => CommandOutcome::default(),
                Err(error) => {
                    emit(host, "context-error", error.clone());
                    CommandOutcome::failed(error)
                }
            }
        }
        RuntimeCommand::LoadProject { path } => match open_project_file(host, path.clone()).await {
            Ok(opened) => CommandOutcome {
                changed: !opened.reused,
                diagnostics: opened.notices,
                ..CommandOutcome::default()
            },
            Err(error) => CommandOutcome::failed(error),
        },
    }
}
