//! Apply the same typed edit to the project or a detached field. A collection
//! operation sees the displayed value, including inherited entries.
use super::*;
use crate::{
    SettingAction, SettingKey, SettingValue,
    settings::{SettingField, SettingImpact, fields},
};

impl RuntimeState {
    /// Freeze the registry before the first import. An uninstalled inspector
    /// can neither write fields nor change the meaning of calculations.
    pub fn with_inspectors(registry: crate::settings::InspectionRegistry) -> Self {
        Self::from_validated(AppDocument::default(), Arc::new(registry))
    }

    pub fn inspection_registry(&self) -> &Arc<crate::settings::InspectionRegistry> {
        self.world.inspectors()
    }

    /// Attach an inspector set once, when embedding a prepared runtime.
    /// All checkpoints must validate before activating the first column.
    pub fn attach_inspectors(
        &mut self,
        registry: &crate::settings::InspectionRegistry,
    ) -> Result<(), RuntimeError> {
        let active = self.inspection_registry();
        if active.equivalent(registry) {
            return Ok(());
        }
        if !active.controls().is_empty() {
            return Err(RuntimeError::InvalidOperation(
                "工程已绑定其他分析插件，不能替换运行中的设置",
            ));
        }
        let mut history = self.history.clone();
        let mut world = self.world.clone();
        let new = Arc::new(registry.clone());
        let normalized = history.bind_inspectors(new.clone())?;
        if world.attach_inspectors(new)? || normalized {
            history.republish(self.next_revision());
        }
        self.history = history;
        self.world = world;
        self.views = Default::default();
        Ok(())
    }

    pub(crate) fn set_local_value(
        &mut self,
        project: ProjectId,
        target: AnalysisScope,
        value: SettingValue,
        store: &PrototypeStore,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let id = edit.world.owner(project, Some(target))?;
        builtin_settings().write_value(edit.ecs_mut(), id, &value)?;
        let change = edit.local_changes(project, id)?;
        edit.commit_edit(change, "工厂设置", Some(store))
    }
}

use crate::settings::{InspectionSettings, Setting, builtin_settings};
use metatorio_ecs::{Entity, World};

impl Edit<'_> {
    pub(super) fn apply_inspection(
        &mut self,
        project: ProjectId,
        target: Option<AnalysisScope>,
        name: &str,
        action: crate::message::InspectionAction,
    ) -> Result<Outcome, RuntimeError> {
        use crate::message::InspectionAction;
        let schema = self.world.inspectors().clone();
        schema.key(name)?;
        let owner = self.world.owner(project, target)?;
        let mut next = InspectionSettings::read(self.ecs(), owner);
        let changed = match action {
            InspectionAction::Set { json } => schema.edit(&mut next, name, &json)?,
            InspectionAction::Reset => next.forget(name),
            InspectionAction::Localize => {
                if target.is_none() {
                    return Err(RuntimeError::InvalidOperation("本地化需要指定工厂"));
                }
                schema.localize(&mut next, name, self.ecs(), owner)?
            }
        };
        if changed {
            let parent = target
                .map(|_| self.world.owner(project, None))
                .transpose()?;
            schema.write(self.ecs_mut(), owner, parent, &next);
            self.touch(owner);
        }
        Ok(Outcome::meta_if(changed, project))
    }

    pub(super) fn apply_local_settings(
        &mut self,
        project: ProjectId,
        target: AnalysisScope,
        action: SettingAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let id = self.world.owner(project, Some(target))?;
        let fields = builtin_settings();
        match action {
            SettingAction::Set(action) => {
                Site::Live(self.ecs_mut(), id).apply(&action, store)?;
            }
            SettingAction::Localize { fields: keys } => {
                let active = self.world.resolve(project, Some(target), store)?;
                let prior = fields.overrides(self.ecs(), id)?;
                for key in keys {
                    if !prior.contains(key) {
                        let value = fields.capture(key, &active)?;
                        fields.write_value(self.ecs_mut(), id, &value)?;
                    }
                }
            }
            SettingAction::Inherit { fields: keys } => {
                let parent = self.world.owner(project, None)?;
                let mut layer = fields.overrides(self.ecs(), id)?;
                layer.inherit(&keys);
                fields.write_scope(self.ecs_mut(), id, parent, &layer)?;
            }
        }
        self.local_changes(project, id)
    }

    fn local_changes(&mut self, p: ProjectId, id: Entity) -> Result<Outcome, RuntimeError> {
        let (_, changes) =
            builtin_settings().component_changes(self.state.world(), self.ecs(), id)?;
        if changes.is_empty() {
            return Ok(Outcome::none());
        }
        self.settings_changed = Some(p);
        Ok(
            if changes.iter().all(|c| c.impact == SettingImpact::Display) {
                Outcome::meta(p)
            } else {
                Outcome::solve_all(p)
            },
        )
    }

    pub(super) fn set_default<F: SettingField>(
        &mut self,
        p: ProjectId,
        value: F::Value,
    ) -> Result<bool, RuntimeError> {
        let owner = self.world.owner(p, None)?;
        if Setting::<F>::resolve(self.ecs(), owner)? == &value {
            return Ok(false);
        }
        self.ecs_mut()
            .insert_linked(owner, Setting::<F>::Own(value));
        self.settings_changed = Some(p);
        Ok(true)
    }

    pub(super) fn apply_setting(
        &mut self,
        p: ProjectId,
        action: ProjectAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let owner = self.world.owner(p, None)?;
        let (key, mut changed) = Site::Live(self.ecs_mut(), owner).apply(&action, store)?;
        if key == fields::QualityLimit::KEY
            && let Some(store) = store
        {
            let level = self.world.increases(p, store.quality_order())?.shared;
            if level > 0 {
                self.set_default::<fields::QualityLimit>(
                    p,
                    Some(store.quality_order()[level].clone()),
                )?;
            }
            changed = self.setting::<fields::QualityLimit>(p, None)?
                != self.state.setting::<fields::QualityLimit>(p, None)?;
        }
        if changed {
            self.settings_changed = Some(p);
        }
        Ok(if key.impact() == SettingImpact::Display {
            Outcome::meta_if(changed, p)
        } else {
            Outcome::solve_all_if(changed, p)
        })
    }
}

enum Site<'a> {
    Inspect,
    Live(&'a mut World, Entity),
}
type Applied = Result<(SettingKey, bool), RuntimeError>;

impl SettingKey {
    pub(crate) fn for_edit(action: &ProjectAction) -> Result<Self, RuntimeError> {
        Site::Inspect.apply(action, None).map(|(key, _)| key)
    }
}

impl ProjectAction {
    /// Older MCP clients address a setting by a specific command. Only
    /// translate the payload here. Validation and mutation are shared.
    pub(crate) fn replacement(&self) -> Option<SettingValue> {
        use PlanningAction as P;
        use SettingValue as V;
        Some(match self {
            Self::SetValue(v) => v.clone(),
            Self::SetTimeScale { time_scale } => V::new::<fields::TimeScale>(*time_scale),
            Self::SetAllAccessible { enabled } => V::new::<fields::AllAccessible>(*enabled),
            Self::SetIgnoreProductivity { ignore } => V::new::<fields::IgnoreProductivity>(*ignore),
            Self::SetSolver { solver } => V::new::<fields::Solver>(*solver),
            Self::SetReactorNeighbours { estimates } => {
                V::new::<fields::ReactorNeighbours>(estimates.clone())
            }
            Self::SetQualityLimit { quality } => V::new::<fields::QualityLimit>(quality.clone()),
            Self::SetMajorQuality { quality } => V::new::<fields::MajorQuality>(quality.clone()),
            Self::SetOrbitalTransportCosts { costs } => {
                V::new::<fields::OrbitalTransportCosts>(*costs)
            }
            Self::SetMiningProductivity { productivity } => {
                V::new::<fields::MiningProductivity>(*productivity)
            }
            Self::Planning(P::SetIgnoreSurfaceConditions { ignore }) => {
                V::new::<fields::IgnoreSurfaceConditions>(*ignore)
            }
            Self::Planning(P::SetPreserveExistingMechanics { preserve }) => {
                V::new::<fields::PreserveExistingMechanics>(*preserve)
            }
            Self::Planning(P::SetAlternativeCount { count }) => {
                V::new::<fields::AlternativeCount>(*count)
            }
            _ => return None,
        })
    }
}

const DEFAULT_MILESTONES: &str =
    "set-default-milestones must be dispatched through Runtime (needs the prototype store)";
const BEST_MODULES: &str =
    "use-best-modules must be dispatched through Runtime (needs the prototype store)";

impl Site<'_> {
    fn requires_runtime<F: SettingField>(self, message: &'static str) -> Applied {
        self.field::<F>(|_| Err(RuntimeError::InvalidOperation(message)))
    }

    fn field<F: SettingField>(
        self,
        apply: impl FnOnce(&mut F::Value) -> Result<bool, RuntimeError>,
    ) -> Applied {
        self.edit_collection::<F>(|slot| {
            let changed = apply(slot)?;
            if changed {
                crate::settings::validate_field::<F>(slot)?;
            }
            Ok(changed)
        })
    }

    // Removal can repair an old invalid list one entry at a time. All other
    // writes go through field() above. A detached layer must always validate.
    fn edit_collection<F: SettingField>(
        self,
        apply: impl FnOnce(&mut F::Value) -> Result<bool, RuntimeError>,
    ) -> Applied {
        let changed = match self {
            Self::Inspect => false,
            Self::Live(w, id) => {
                let mut value = Setting::<F>::resolve(w, id)?.clone();
                apply(&mut value)?;
                let local = matches!(w.get::<Setting<F>>(id), Some(Setting::Inherit(_)));
                if local
                    || w.get::<FactoryId>(id).is_some()
                    || w.get::<crate::UniverseId>(id).is_some()
                {
                    crate::settings::validate_field::<F>(&value)?;
                }
                if matches!(w.get::<Setting<F>>(id), Some(Setting::Own(previous)) if *previous == value)
                {
                    false
                } else {
                    w.insert_linked(id, Setting::<F>::Own(value));
                    true
                }
            }
        };
        Ok((F::KEY, changed))
    }

    fn apply(self, edit: &ProjectAction, store: Option<&PrototypeStore>) -> Applied {
        use ProjectAction as E;
        if let Some(value) = edit.replacement() {
            let key = value.key();
            value.direct()?;
            let changed = match self {
                Self::Inspect => false,
                Self::Live(w, id) => builtin_settings().write_value(w, id, &value)?,
            };
            return Ok((key, changed));
        }
        match edit {
            E::AddMilestone { node, unlocked } => self.field::<fields::Milestones>(|list| {
                let m = crate::document::Milestone {
                    node: node.clone(),
                    unlocked: *unlocked,
                };
                Ok(upsert(list, m, |i| &i.node == node))
            }),
            E::SetMilestoneUnlocked { node, unlocked } => {
                self.field::<fields::Milestones>(|list| {
                    let m = list.iter_mut().find(|i| &i.node == node).ok_or_else(|| {
                        RuntimeError::InvalidValue(format!("未知的里程碑目标：{node:?}"))
                    })?;
                    Ok(replace(&mut m.unlocked, *unlocked))
                })
            }
            E::RemoveMilestone { node } => self.edit_collection::<fields::Milestones>(|list| {
                Ok(remove(list, |i| &i.node == node))
            }),
            E::SetDefaultMilestones => {
                self.requires_runtime::<fields::Milestones>(DEFAULT_MILESTONES)
            }
            E::SetRecipeProductivity { productivity: p } => self
                .field::<fields::RecipeProductivity>(|list| {
                    validate_non_negative("配方产能", p.productivity)?;
                    Ok(upsert(list, p.clone(), |i| i.recipe == p.recipe))
                }),
            E::RemoveRecipeProductivity { recipe } => self
                .edit_collection::<fields::RecipeProductivity>(|list| {
                    Ok(remove(list, |i| &i.recipe == recipe))
                }),
            E::SetInfiniteTechLevel { level } => self.field::<fields::InfiniteLevels>(|list| {
                Ok(upsert(list, level.clone(), |i| i.tech == level.tech))
            }),
            E::RemoveInfiniteTechLevel { tech } => {
                self.edit_collection::<fields::InfiniteLevels>(|list| {
                    Ok(remove(list, |i| &i.tech == tech))
                })
            }
            E::Planning(plan) => self.plan(plan, store),
            _ => Err(RuntimeError::InvalidOperation(
                "此操作不是可单独覆盖的工厂设置",
            )),
        }
    }

    fn plan(self, action: &PlanningAction, store: Option<&PrototypeStore>) -> Applied {
        use PlanningAction as P;
        match action {
            P::AddMachinePreference { machine } => {
                self.field::<fields::MachinePreferences>(|list| {
                    if list.contains(machine) {
                        return Ok(false);
                    }
                    list.push(machine.clone());
                    Ok(true)
                })
            }
            P::RemoveMachinePreference { machine } => self
                .edit_collection::<fields::MachinePreferences>(|list| {
                    Ok(remove(list, |candidate| candidate == machine))
                }),
            P::ReorderMachinePreference { machine, position } => self
                .field::<fields::MachinePreferences>(|list| {
                    let index = list
                        .iter()
                        .position(|candidate| candidate == machine)
                        .ok_or_else(|| {
                            RuntimeError::InvalidValue("机器偏好不在列表里".to_string())
                        })?;
                    Ok(move_item(list, index, *position))
                }),
            P::AddEnumeratedModule { module } => self.field::<fields::EnumerateModules>(|list| {
                if list.contains(module) {
                    return Ok(false);
                }
                list.insert(0, module.clone());
                Ok(true)
            }),
            P::RemoveEnumeratedModule { module } => self
                .edit_collection::<fields::EnumerateModules>(|list| {
                    Ok(remove(list, |candidate| candidate == module))
                }),
            P::UseBestModules { .. } => {
                self.requires_runtime::<fields::EnumerateModules>(BEST_MODULES)
            }
            P::AddEnumeratedBeacon => self.field::<fields::EnumerateBeacons>(|list| {
                list.push(AutoBeaconPlan::default());
                Ok(true)
            }),
            P::AddEnumeratedBeaconWithPrototype { beacon } => self
                .field::<fields::EnumerateBeacons>(|list| {
                    let mut plan = AutoBeaconPlan::default();
                    apply_module_action(
                        &mut plan.module_config,
                        ModuleAction::AddBeacon {
                            beacon: beacon.clone(),
                        },
                        store,
                        ModuleSite::Plan(plan.strategy),
                    )?;
                    list.push(plan);
                    Ok(true)
                }),
            P::RemoveEnumeratedBeacon { beacon } => self
                .edit_collection::<fields::EnumerateBeacons>(|list| {
                    if *beacon >= list.len() {
                        return Err(RuntimeError::InvalidValue("枚举插件塔下标越界".to_string()));
                    }
                    list.remove(*beacon);
                    Ok(true)
                }),
            P::SetEnumeratedBeacon { beacon, plan } => {
                self.field::<fields::EnumerateBeacons>(|list| {
                    let current = list.get_mut(*beacon).ok_or_else(|| {
                        RuntimeError::InvalidValue("枚举插件塔下标越界".to_string())
                    })?;
                    if current != plan
                        && let Some(store) = store
                    {
                        crate::validate::module_config(
                            Some(store),
                            ModuleSite::Plan(plan.strategy),
                            &plan.module_config,
                        )?;
                    }
                    Ok(replace(current, plan.clone()))
                })
            }
            P::SetEnumeratedBeaconStrategy { beacon, strategy } => self
                .field::<fields::EnumerateBeacons>(|list| {
                    let current = list.get_mut(*beacon).ok_or_else(|| {
                        RuntimeError::InvalidValue("枚举插件塔下标越界".to_string())
                    })?;
                    if current.strategy == crate::BeaconLayoutStrategy::Custom
                        && *strategy != crate::BeaconLayoutStrategy::Custom
                        && let Some(store) = store
                    {
                        crate::validate::automatic_layout(
                            store,
                            current.module_config.beacons.iter(),
                        )?;
                    }
                    Ok(replace(&mut current.strategy, *strategy))
                }),
            P::EnumeratedBeaconModule { beacon, action } => {
                self.field::<fields::EnumerateBeacons>(|list| {
                    let plan = list.get_mut(*beacon).ok_or_else(|| {
                        RuntimeError::InvalidValue("枚举插件塔下标越界".to_string())
                    })?;
                    apply_module_action(
                        &mut plan.module_config,
                        action.clone(),
                        store,
                        ModuleSite::Plan(plan.strategy),
                    )
                })
            }
            P::SetIgnoreSurfaceConditions { .. }
            | P::SetPreserveExistingMechanics { .. }
            | P::SetAlternativeCount { .. } => unreachable!("translated by replacement"),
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
