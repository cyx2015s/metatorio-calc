//! Apply project and local edits with one reducer. The local path edits
//! an isolated copy of the effective settings, and writes only the selected
//! field. Index based edits therefore operate on exactly what was displayed.
use super::*;
use crate::{LocalSettings, ResolvedSettings, SettingAction, SettingKey, SettingValue};

impl RuntimeState {
    pub(crate) fn set_local_value(
        &mut self,
        project: ProjectId,
        target: AnalysisScope,
        value: SettingValue,
        store: &PrototypeStore,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut next = self.project(project)?.overrides(target)?.clone();
        next.set(value);
        let change = self.set_local_settings(project, target, next)?;
        self.commit_edit(change, "工厂设置", Some(store))
    }

    pub(super) fn apply_local_settings(
        &mut self,
        project: ProjectId,
        target: AnalysisScope,
        action: SettingAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let owner = self.project(project)?;
        let mut next = owner.overrides(target)?.clone();
        match action {
            SettingAction::Localize { fields } => {
                let mut active = next.resolve(owner);
                if fields.contains(&SettingKey::QualityLimit)
                    && !next.contains(SettingKey::QualityLimit)
                    && let Some(q) = store.and_then(|s| owner.required_quality_increase(s))
                {
                    active.settings.quality_limit = Some(q.to_owned());
                }
                for field in fields {
                    if !next.contains(field) {
                        next.set(field.capture(&active));
                    }
                }
            }
            SettingAction::Inherit { fields } => next.inherit(&fields),
            SettingAction::Set(action) => {
                let field = SettingKey::for_edit(&action)?;
                let active = next.resolve(owner);
                let mut draft = ProjectDocument {
                    id: project,
                    settings: active.settings,
                    planning: active.planning,
                    ..Default::default()
                };
                apply_setting(&mut draft, *action, store)?;
                next.set(field.capture(&ResolvedSettings {
                    settings: draft.settings,
                    planning: draft.planning,
                }));
            }
        }
        self.set_local_settings(project, target, next)
    }

    fn set_local_settings(
        &mut self,
        project: ProjectId,
        target: AnalysisScope,
        next: LocalSettings,
    ) -> Result<Outcome, RuntimeError> {
        next.validate()?;
        let slot = match target {
            AnalysisScope::Factory(f) => &mut self.factory_mut(project, f)?.overrides,
            AnalysisScope::Universe(u) => &mut self.universe_mut(project, u)?.overrides,
        };
        let changed = replace(slot, next);
        Ok(Outcome::solve_all_if(changed, project))
    }
}

pub(super) fn apply_setting(
    doc: &mut ProjectDocument,
    action: ProjectAction,
    store: Option<&PrototypeStore>,
) -> Result<Outcome, RuntimeError> {
    let project_id = doc.id;
    match action {
        ProjectAction::SetTimeScale { time_scale } => {
            let changed = replace(&mut doc.settings.time_scale, time_scale);
            Ok(Outcome::meta_if(changed, project_id))
        }
        ProjectAction::SetAllAccessible { enabled } => {
            let changed = replace(&mut doc.settings.all_accessible, enabled);
            Ok(Outcome::solve_all_if(changed, project_id))
        }
        ProjectAction::AddMilestone { node, unlocked } => {
            let settings = &mut doc.settings;
            if let Some(existing) = settings
                .milestones
                .iter_mut()
                .find(|candidate| candidate.node == node)
            {
                let changed = replace(existing, crate::document::Milestone { node, unlocked });
                Ok(Outcome::solve_all_if(changed, project_id))
            } else {
                settings
                    .milestones
                    .push(crate::document::Milestone { node, unlocked });
                Ok(Outcome::solve_all(project_id))
            }
        }
        ProjectAction::SetMilestoneUnlocked { node, unlocked } => {
            let settings = &mut doc.settings;
            let milestone = settings
                .milestones
                .iter_mut()
                .find(|candidate| candidate.node == node)
                .ok_or_else(|| RuntimeError::InvalidValue(format!("未知的里程碑目标：{node:?}")))?;
            let changed = replace(&mut milestone.unlocked, unlocked);
            Ok(Outcome::solve_all_if(changed, project_id))
        }
        ProjectAction::RemoveMilestone { node } => {
            let milestones = &mut doc.settings.milestones;
            let before = milestones.len();
            milestones.retain(|candidate| candidate.node != node);
            Ok(Outcome::solve_all_if(
                before != milestones.len(),
                project_id,
            ))
        }
        ProjectAction::SetDefaultMilestones => {
            // 默认集合要从原型仓库（实验室输入）推导，reducer 不持有 store。
            // 正常路径由 `Runtime::dispatch` 在进入 reducer 前拦截并解析，
            // 走到这里说明调用方绕过了 Runtime；报错而不是静默成功。
            Err(RuntimeError::InvalidOperation(
                "set-default-milestones must be dispatched through Runtime (needs the prototype store)",
            ))
        }
        ProjectAction::SetMiningProductivity { productivity } => {
            validate_non_negative("采矿产能", productivity)?;
            let changed = replace(&mut doc.settings.mining_productivity, productivity);
            Ok(Outcome::solve_all_if(changed, project_id))
        }
        ProjectAction::SetIgnoreProductivity { ignore } => {
            let changed = replace(&mut doc.settings.ignore_productivity, ignore);
            Ok(Outcome::solve_all_if(changed, project_id))
        }
        ProjectAction::SetRecipeProductivity { productivity } => {
            validate_non_negative("配方产能", productivity.productivity)?;
            let settings = &mut doc.settings;
            if let Some(existing) = settings
                .recipe_productivity
                .iter_mut()
                .find(|candidate| candidate.recipe == productivity.recipe)
            {
                let changed = replace(existing, productivity);
                Ok(Outcome::solve_all_if(changed, project_id))
            } else {
                settings.recipe_productivity.push(productivity);
                Ok(Outcome::solve_all(project_id))
            }
        }
        ProjectAction::RemoveRecipeProductivity { recipe } => {
            let entries = &mut doc.settings.recipe_productivity;
            let before = entries.len();
            entries.retain(|entry| entry.recipe != recipe);
            Ok(Outcome::solve_all_if(before != entries.len(), project_id))
        }
        ProjectAction::SetInfiniteTechLevel { level } => {
            validate_non_negative("无限科技等级", level.level as f64)?;
            let settings = &mut doc.settings;
            if let Some(existing) = settings
                .infinite_levels
                .iter_mut()
                .find(|candidate| candidate.tech == level.tech)
            {
                let changed = replace(existing, level);
                Ok(Outcome::solve_all_if(changed, project_id))
            } else {
                settings.infinite_levels.push(level);
                Ok(Outcome::solve_all(project_id))
            }
        }
        ProjectAction::RemoveInfiniteTechLevel { tech } => {
            let entries = &mut doc.settings.infinite_levels;
            let before = entries.len();
            entries.retain(|entry| entry.tech != tech);
            Ok(Outcome::solve_all_if(before != entries.len(), project_id))
        }
        ProjectAction::SetMajorQuality { quality } => {
            if quality.is_empty() {
                return Err(RuntimeError::InvalidValue("品质不能为空".to_string()));
            }
            let changed = replace(&mut doc.settings.major_quality, quality);
            Ok(Outcome::solve_all_if(changed, project_id))
        }
        ProjectAction::SetQualityLimit { quality } => {
            let previous = std::mem::replace(&mut doc.settings.quality_limit, quality);
            if let Some(store) = store
                && let Some(required) = doc.required_quality_increase(store)
            {
                doc.settings.quality_limit = Some(required.to_owned());
            }
            Ok(Outcome::solve_all_if(
                doc.settings.quality_limit != previous,
                project_id,
            ))
        }
        ProjectAction::SetSolver { solver } => {
            let changed = replace(&mut doc.settings.solver, solver);
            Ok(Outcome::solve_all_if(changed, project_id))
        }
        ProjectAction::SetReactorNeighbours { estimates } => {
            let changed = replace(&mut doc.settings.reactor_neighbours, estimates);
            Ok(Outcome::solve_all_if(changed, project_id))
        }
        ProjectAction::SetOrbitalTransportCosts { costs } => {
            costs.validate().map_err(RuntimeError::InvalidValue)?;
            let changed = replace(&mut doc.settings.orbital_transport_costs, costs);
            Ok(Outcome::solve_all_if(changed, project_id))
        }
        ProjectAction::Planning(action) => {
            let changed = apply_planning_action(&mut doc.planning, action, store)?;
            Ok(Outcome::solve_all_if(changed, project_id))
        }
        _ => Err(RuntimeError::InvalidOperation("此操作不是可覆盖的设置")),
    }
}
