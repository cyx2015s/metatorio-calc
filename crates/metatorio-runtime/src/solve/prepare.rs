//! Stage a new planning project off the host lock. No provisional ID,
//! history entry or partial configuration is visible to other clients.
use super::{
    Arc, DispatchResult, InstalledContext, PrototypeStore, Runtime, RuntimeError, WorkspaceId,
};
use crate::{
    AppMessage, FactoryId, FactoryTemplate, ProjectAction, ProjectId, RuntimeCommand,
    analysis::AnalysisScope,
};

/// A named installation, pinned before name resolution and before the
/// preparation worker is scheduled. No project exists at capture time.
pub struct NewProjectTask {
    workspace: WorkspaceId,
    context_id: String,
    installed: InstalledContext,
    games: metatorio_games::Games,
    passes: super::CatalogPasses,
}

pub struct PreparedProject {
    workspace: WorkspaceId,
    generation: u64,
    draft: crate::state::ProjectDraft,
}

impl Runtime {
    /// Capture only the catalog chosen for this new project. Another
    /// project's edits and changes to the active catalog are independent.
    pub fn new_project_task(&self, context: &str) -> Result<NewProjectTask, RuntimeError> {
        let (id, installed, _) = self.installed(Some(context))?;
        Ok(NewProjectTask {
            workspace: self.workspace_id(),
            context_id: id.to_owned(),
            installed: installed.clone(),
            games: self.games().clone(),
            passes: self.catalog_passes().clone(),
        })
    }
}

impl NewProjectTask {
    pub fn store(&self) -> &Arc<PrototypeStore> {
        &self.installed.store
    }

    /// Configure one new factory through the same validated reducer used
    /// by interactive edits. Commands needing a host are never dropped.
    /// IDs passed to `configure` are local to this private draft.
    pub fn build(
        self,
        name: String,
        factory_name: String,
        template: FactoryTemplate,
        configure: impl FnOnce(ProjectId, FactoryId) -> Vec<AppMessage>,
    ) -> Result<PreparedProject, RuntimeError> {
        let Self {
            workspace,
            context_id,
            installed,
            games,
            passes,
        } = self;
        let generation = installed.generation;
        // Reuse the installed graph, never silently install the default
        // providers in a worker belonging to a different host.
        let mut draft = Runtime::empty(games, passes, Default::default());
        draft.contexts.insert(context_id.clone(), installed);
        draft.set_active_context(Some(context_id));
        let (project, factory) = draft.state.create_project(
            name,
            factory_name,
            template,
            draft.active_context.as_deref(),
        );
        for message in configure(project, factory) {
            // Unlike an editor of an existing scope, a new project can
            // establish its own defaults. It cannot swap or replace the
            // factory whose temporary keys we are about to publish.
            let allowed = match &message {
                AppMessage::Project {
                    project: id,
                    action: ProjectAction::SetName { .. },
                }
                | AppMessage::Settings {
                    project: id,
                    target: None,
                    ..
                } => *id == project,
                // A private draft has no host inspection registry.
                AppMessage::Inspection { .. } => false,
                _ => message.edits_scope(project, factory.into()),
            };
            if !allowed {
                return Err(RuntimeError::InvalidOperation(
                    "新项目草稿只接受当前项目及工厂的配置",
                ));
            }
            let receipt = draft.dispatch(message)?;
            for command in &receipt.commands {
                if !matches!(
                    command,
                    RuntimeCommand::Persist { path: None, .. }
                        | RuntimeCommand::Recompute {
                            target: AnalysisScope::Factory(_),
                            ..
                        }
                ) {
                    return Err(RuntimeError::InvalidValue(format!(
                        "新项目草稿不能执行外部命令 {command:?}"
                    )));
                }
            }
        }
        let draft = crate::state::ProjectDraft::capture(draft.state, project, factory)?;
        Ok(PreparedProject {
            workspace,
            generation,
            draft,
        })
    }
}

impl PreparedProject {
    /// Attach session-only components while the project is still private.
    /// Refer to other staged entities through SessionComponent::remap.
    /// The new IDs are assigned only at publication; file keys from this
    /// callback are temporary. A failed callback consumes the private draft.
    pub fn with_components(
        mut self,
        apply: impl FnOnce(
            crate::state::read::ReadScope<'_>,
            &mut crate::state::ComponentEdit<'_>,
        ) -> Result<(), RuntimeError>,
    ) -> Result<Self, RuntimeError> {
        self.draft.attach(apply)?;
        Ok(self)
    }

    /// The catalog generation also changes on provider reinstallation.
    /// Checking just the store address would miss A → B → A, or replacing
    /// the entire workspace while keeping its installations.
    pub fn publish(self, runtime: &mut Runtime) -> Result<DispatchResult, RuntimeError> {
        if runtime.workspace_id() != self.workspace {
            return Err(RuntimeError::InvalidOperation(
                "配置期间工作区已更换，请重试",
            ));
        }
        let current = self
            .draft
            .context_id()
            .and_then(|id| runtime.contexts.get(id));
        if current.is_none_or(|live| live.generation != self.generation) {
            return Err(RuntimeError::InvalidOperation(
                "配置期间游戏数据或插件已更换，请重试",
            ));
        }
        self.draft.publish(&mut runtime.state)
    }
}
