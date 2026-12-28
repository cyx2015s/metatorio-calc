//! Stage a new planning project off the host lock. No provisional ID,
//! history entry or partial configuration is visible to other clients.
use super::{Arc, DispatchResult, PrototypeStore, Runtime, RuntimeError};
use crate::{
    AppMessage, FactoryId, FactoryTemplate, ProjectAction, ProjectId, RuntimeCommand, ScopeAction,
    analysis::AnalysisScope,
};

pub struct PreparedProject {
    source: Arc<PrototypeStore>,
    draft: crate::state::ProjectDraft,
}

impl PreparedProject {
    /// Configure one new factory through the same validated reducer used
    /// by interactive edits. Commands needing a host are never dropped.
    /// IDs passed to `configure` are local to this private draft.
    pub fn build(
        context_id: String,
        source: Arc<PrototypeStore>,
        name: String,
        factory_name: String,
        template: FactoryTemplate,
        configure: impl FnOnce(ProjectId, FactoryId) -> Vec<AppMessage>,
    ) -> Result<Self, RuntimeError> {
        let mut draft = Runtime::new();
        draft.install_shared(context_id.clone(), source.clone());
        draft.set_active_context(Some(context_id));
        let (project, factory) = draft.state.create_project(
            name,
            factory_name,
            template,
            draft.active_context.as_deref(),
        );
        for message in configure(project, factory) {
            match &message {
                AppMessage::Project {
                    action: ProjectAction::SetContext { .. },
                    ..
                }
                | AppMessage::Edit {
                    target: AnalysisScope::Universe(_),
                    ..
                }
                | AppMessage::Edit {
                    action: ScopeAction::Cleanup(_) | ScopeAction::Solve(_),
                    ..
                }
                | AppMessage::Application(_)
                | AppMessage::History(_)
                | AppMessage::DisableIncompatible { .. }
                | AppMessage::Universe { .. }
                | AppMessage::Inspection { .. } => {
                    return Err(RuntimeError::InvalidOperation(
                        "新项目草稿只接受当前项目及工厂的配置",
                    ));
                }
                AppMessage::Project { .. }
                | AppMessage::Settings { .. }
                | AppMessage::Edit { .. }
                | AppMessage::Factory { .. } => {}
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
        Ok(Self { source, draft })
    }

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

    /// Install only after checking the exact prototype store that resolved
    /// the names, capabilities and quality order. An unrelated document
    /// edit is fine. A same-name game replacement invalidates this draft.
    pub fn publish(self, runtime: &mut Runtime) -> Result<DispatchResult, RuntimeError> {
        if !self
            .draft
            .context_id()
            .and_then(|id| runtime.context_arc_by_id(id))
            .is_some_and(|live| Arc::ptr_eq(&live, &self.source))
        {
            return Err(RuntimeError::InvalidOperation(
                "配置期间游戏数据已更换，请重试",
            ));
        }
        self.draft.publish(&mut runtime.state)
    }
}
