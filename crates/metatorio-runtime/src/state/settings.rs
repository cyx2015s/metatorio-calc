//! Compatibility adapter for ProjectAction. Identify and edit the same typed
//! field in a single dispatch. Local collection operations see exactly the
//! displayed list. Never construct or mutate a temporary ProjectDocument.
use super::*;
use crate::{
    LocalSettings, ProjectSettings, ResolvedSettings, SettingAction, SettingKey, SettingValue,
    settings::{SettingField, SettingImpact, fields},
};

impl RuntimeState {
    pub(crate) fn set_local_value(
        &mut self,
        project: ProjectId,
        target: AnalysisScope,
        value: SettingValue,
        store: &PrototypeStore,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let mut next = edit.project(project)?.overrides(target)?.clone();
        next.set(value);
        let change = edit.set_local_settings(project, target, next)?;
        edit.commit_edit(change, "工厂设置", Some(store))
    }
}
impl Edit<'_> {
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
                        next.set(crate::settings::builtin_settings().capture(field, &active)?);
                    }
                }
            }
            SettingAction::Inherit { fields } => next.inherit(&fields),
            SettingAction::Set(action) => {
                Site::Local(owner, &mut next).apply(&action, store)?;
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
    let requested = matches!(action, ProjectAction::SetQualityLimit { .. })
        .then(|| doc.settings.quality_limit.clone());
    let (key, mut changed) = Site::Project(doc).apply(&action, store)?;
    if let (Some(old), Some(store)) = (requested, store)
        && let Some(required) = doc.required_quality_increase(store)
    {
        doc.settings.quality_limit = Some(required.to_owned());
        changed = doc.settings.quality_limit != old;
    }
    Ok(if key.impact() == SettingImpact::Display {
        Outcome::meta_if(changed, doc.id)
    } else {
        Outcome::solve_all_if(changed, doc.id)
    })
}

enum Site<'a> {
    Inspect,
    Project(&'a mut ProjectDocument),
    Local(&'a ProjectDocument, &'a mut LocalSettings),
}

type Applied = Result<(SettingKey, bool), RuntimeError>;

impl SettingKey {
    pub(crate) fn for_edit(action: &ProjectAction) -> Result<Self, RuntimeError> {
        Site::Inspect.apply(action, None).map(|(key, _)| key)
    }
}

impl Site<'_> {
    /// All legacy edits touch one field. The planning reducer needs a
    /// PlanningPreferences projection; only that one field is populated.
    fn edit<F: SettingField<Value: Default>>(
        self,
        apply: impl FnOnce(&mut ProjectSettings, &mut PlanningPreferences) -> Result<bool, RuntimeError>,
    ) -> Applied {
        let key = SettingKey::of::<F>();
        let changed = match self {
            Self::Inspect => false,
            Self::Project(p) => apply(&mut p.settings, &mut p.planning)?,
            Self::Local(project, local) => {
                let def = F::DEFINITION;
                let mut draft = ResolvedSettings::default();
                let old = local.value::<F>().unwrap_or_else(|| def.project(project));
                def.slot(&mut draft.settings, &mut draft.planning)
                    .clone_from(old);
                apply(&mut draft.settings, &mut draft.planning)?;
                let value = std::mem::take(def.slot(&mut draft.settings, &mut draft.planning));
                // An explicit write detaches even an equal value.
                let changed = local.value::<F>() != Some(&value);
                if changed {
                    local.set(SettingValue::new::<F>(value));
                }
                changed
            }
        };
        Ok((key, changed))
    }

    fn field<F: SettingField<Value: Default>>(
        self,
        apply: impl FnOnce(&mut F::Value) -> Result<bool, RuntimeError>,
    ) -> Applied {
        self.edit::<F>(|s, p| apply(F::DEFINITION.slot(s, p)))
    }

    fn set<F: SettingField<Value: Default>>(self, value: &F::Value) -> Applied {
        self.field::<F>(|v| Ok(replace(v, value.clone())))
    }

    fn apply(self, edit: &ProjectAction, store: Option<&PrototypeStore>) -> Applied {
        use ProjectAction as E;
        match edit {
            E::SetTimeScale{time_scale}=>self.set::<fields::TimeScale>(time_scale),
            E::SetAllAccessible{enabled}=>self.set::<fields::AllAccessible>(enabled),
            E::SetIgnoreProductivity{ignore}=>self.set::<fields::IgnoreProductivity>(ignore),
            E::SetSolver{solver}=>self.set::<fields::Solver>(solver),
            E::SetReactorNeighbours{estimates}=>self.set::<fields::ReactorNeighbours>(estimates),
            E::SetQualityLimit{quality}=>self.set::<fields::QualityLimit>(quality),
            E::SetMajorQuality{quality}=>self.field::<fields::MajorQuality>(|slot|{
                if quality.is_empty(){return Err(RuntimeError::InvalidValue("品质不能为空".to_string()));}
                Ok(replace(slot,quality.clone()))
            }),
            E::SetOrbitalTransportCosts{costs}=>self.field::<fields::OrbitalTransportCosts>(|slot|{
                costs.validate().map_err(RuntimeError::InvalidValue)?;
                Ok(replace(slot,costs.clone()))
            }),
            E::SetMiningProductivity{productivity}=>self.field::<fields::MiningProductivity>(|slot|{
                validate_non_negative("采矿产能", *productivity)?;
                Ok(replace(slot,*productivity))
            }),
            E::AddMilestone{node,unlocked}=>self.field::<fields::Milestones>(|list|{
                let m=crate::document::Milestone{node:node.clone(),unlocked:*unlocked};
                Ok(upsert(list,m,|i|&i.node==node))
            }),
            E::SetMilestoneUnlocked{node,unlocked}=>self.field::<fields::Milestones>(|list|{
                let m=list.iter_mut().find(|i|&i.node==node)
                    .ok_or_else(|| RuntimeError::InvalidValue(format!("未知的里程碑目标：{node:?}")))?;
                Ok(replace(&mut m.unlocked,*unlocked))
            }),
            E::RemoveMilestone{node}=>self.field::<fields::Milestones>(|list|{
                Ok(remove(list, |i|&i.node==node))
            }),
            E::SetDefaultMilestones=>self.field::<fields::Milestones>(|_|Err(RuntimeError::InvalidOperation(
                "set-default-milestones must be dispatched through Runtime (needs the prototype store)",
            ))),
            E::SetRecipeProductivity{productivity:p}=>self.field::<fields::RecipeProductivity>(|list|{
                validate_non_negative("配方产能", p.productivity)?;
                Ok(upsert(list,p.clone(),|i|i.recipe==p.recipe))
            }),
            E::RemoveRecipeProductivity{recipe}=>self.field::<fields::RecipeProductivity>(|list|{
                Ok(remove(list,|i|&i.recipe==recipe))
            }),
            E::SetInfiniteTechLevel{level}=>self.field::<fields::InfiniteLevels>(|list|{
                Ok(upsert(list,level.clone(),|i|i.tech==level.tech))
            }),
            E::RemoveInfiniteTechLevel{tech}=>self.field::<fields::InfiniteLevels>(|list|{
                Ok(remove(list, |i|&i.tech==tech))
            }),
            E::Planning(plan)=>{
                use PlanningAction as P;
                let apply=|_:&mut ProjectSettings, p:&mut PlanningPreferences|apply_planning_action(p,plan.clone(),store);
                match plan {
                    P::SetPreserveExistingMechanics{..}=>self.edit::<fields::PreserveExistingMechanics>(apply),
                    P::SetIgnoreSurfaceConditions{..}=>self.edit::<fields::IgnoreSurfaceConditions>(apply),
                    P::SetAlternativeCount{..}=>self.edit::<fields::AlternativeCount>(apply),
                    P::AddMachinePreference{..}|P::RemoveMachinePreference{..}|P::ReorderMachinePreference{..}
                        =>self.edit::<fields::MachinePreferences>(apply),
                    P::AddEnumeratedModule{..}|P::RemoveEnumeratedModule{..}|P::UseBestModules{..}
                        =>self.edit::<fields::EnumerateModules>(apply),
                    P::AddEnumeratedBeacon|P::AddEnumeratedBeaconWithPrototype{..}
                    |P::RemoveEnumeratedBeacon{..}|P::SetEnumeratedBeacon{..}
                    |P::SetEnumeratedBeaconStrategy{..}|P::EnumeratedBeaconModule{..}
                        =>self.edit::<fields::EnumerateBeacons>(apply),
                }
            }
            _=>Err(RuntimeError::InvalidOperation("此操作不是可单独覆盖的工厂设置")),
        }
    }
}

fn upsert<T: PartialEq>(list: &mut Vec<T>, value: T, predicate: impl Fn(&T) -> bool) -> bool {
    if let Some(slot) = list.iter_mut().find(|v| predicate(v)) {
        replace(slot, value)
    } else {
        list.push(value);
        true
    }
}
fn remove<T>(list: &mut Vec<T>, predicate: impl Fn(&T) -> bool) -> bool {
    let before = list.len();
    list.retain(|v| !predicate(v));
    list.len() != before
}
