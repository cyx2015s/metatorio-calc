//! One computation for immediate and background "use best modules" edits.
//! Capture immutable inputs before a worker starts. Only the final assignment
//! may hold the editor lock, and only while its dependencies still match.
use super::*;
use crate::{Diagnostic, SettingAction, SettingValue, analysis::AnalysisScope};

pub struct BestModulesTask {
    inputs: SnapshotTask<ProjectSnapshot>,
    target: Option<AnalysisScope>,
    quality: String,
}

pub struct PreparedBestModules {
    inputs: FixedSnapshot<ProjectSnapshot>,
    target: Option<AnalysisScope>,
    accessibility: Accessibility,
    modules: Vec<IdWithQuality>,
}

impl Runtime {
    /// None for unrelated messages. An invalid request still belongs to
    /// this path and must not fall back to an unchecked settings edit.
    pub fn best_modules_task(
        &self,
        message: &AppMessage,
    ) -> Option<Result<BestModulesTask, RuntimeError>> {
        let (project, target, action) = match message {
            AppMessage::Project { project, action } => (*project, None, action),
            AppMessage::Settings {
                project,
                target,
                action: SettingAction::Set(action),
            } => (*project, Some(*target), action.as_ref()),
            _ => return None,
        };
        let ProjectAction::Planning(PlanningAction::UseBestModules { quality }) = action else {
            return None;
        };
        Some(
            self.capture_best_modules(project, target, quality.clone())
                .and_then(|task| {
                    crate::validate::validate_message(task.inputs.store(), message)?;
                    Ok(task)
                }),
        )
    }

    pub(super) fn capture_best_modules(
        &self,
        project: ProjectId,
        target: Option<AnalysisScope>,
        quality: String,
    ) -> Result<BestModulesTask, RuntimeError> {
        Ok(BestModulesTask {
            inputs: self.settings_task(project, target)?,
            target,
            quality,
        })
    }
}

impl BestModulesTask {
    /// Build the reachability graph on first use, then scan the available
    /// modules once. Neither operation requires the mutable Runtime.
    pub fn resolve(self) -> Result<PreparedBestModules, RuntimeError> {
        let inputs = self.inputs.resolve()?;
        let accessibility = inputs.resolve_accessibility();
        let modules = crate::auto_plan::best_modules(&inputs.store, &accessibility, &self.quality);
        Ok(PreparedBestModules {
            inputs,
            target: self.target,
            accessibility,
            modules,
        })
    }
}

impl PreparedBestModules {
    /// Check and assign in the same write section. An unrelated edit need
    /// not discard this task, even if it invalidated a cache globally.
    pub fn publish(&self, runtime: &mut Runtime) -> Result<DispatchResult, Diagnostic> {
        let captured = &self.inputs;
        let project = captured.project;
        if runtime.workspace_id() != captured.session
            || runtime.context_generation(project) != Some(captured.context_generation)
            || !runtime
                .context_arc(project)
                .is_ok_and(|s| Arc::ptr_eq(&s, &captured.store))
            || runtime
                .state
                .settings_version(project, self.target)
                .is_none_or(|v| v > captured.revision)
        {
            return Err(Diagnostic::new(
                "stale-edit",
                "选择最佳插件期间设置或游戏数据已更改，请核对后重试",
            ));
        }
        self.commit(runtime).map_err(Into::into)
    }

    pub(super) fn commit(&self, runtime: &mut Runtime) -> Result<DispatchResult, RuntimeError> {
        runtime.cache_accessibility_if_current(&self.inputs, self.accessibility.clone());
        let project = self.inputs.project;
        let store = &self.inputs.store;
        match self.target {
            Some(scope) => runtime.state.set_local_value(
                project,
                scope,
                SettingValue::new::<crate::settings::fields::EnumerateModules>(
                    self.modules.clone(),
                ),
                store,
            ),
            None => runtime.state.replace_enumerated_modules_checked(
                project,
                self.modules.clone(),
                Some(store),
            ),
        }
    }
}
