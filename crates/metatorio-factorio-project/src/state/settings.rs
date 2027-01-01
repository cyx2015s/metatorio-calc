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
        Self::from_world(
            DocumentWorld::empty(Arc::new(registry)),
            Default::default(),
            HashMap::new(),
        )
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
        Ok(())
    }

    /// Only derived list operations bypass the direct-value allowlist.
    /// This is crate-private. The caller has already resolved the catalog
    /// and (for long-running computations) checked the captured inputs.
    pub fn assign_prepared<F: SettingField>(
        &mut self,
        project: ProjectId,
        target: Option<FactoryId>,
        value: F::Value,
        store: &PrototypeStore,
        label: &'static str,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let owner = edit.world.owner(project, target)?;
        let changed = builtin_settings().write_value(
            edit.ecs_mut(),
            owner,
            &SettingValue::new::<F>(value),
        )?;
        let outcome = edit.setting_change(project, F::KEY, changed);
        edit.commit_edit(outcome, label, Some(store))
    }
}

use crate::settings::{Setting, builtin_settings, live_changes};
use metatorio_ecs::{Entity, World};

impl Edit<'_> {
    pub(super) fn apply_inspection(
        &mut self,
        project: ProjectId,
        target: Option<FactoryId>,
        name: &str,
        action: crate::message::InspectionAction,
    ) -> Result<Outcome, RuntimeError> {
        let schema = self.world.inspectors().clone();
        let owner = self.world.owner(project, target)?;
        let parent = target
            .map(|_| self.world.owner(project, None))
            .transpose()?;
        let changed = schema.edit(self.ecs_mut(), owner, parent, name, action)?;
        if changed {
            self.touch(owner);
        }
        Ok(Outcome::meta_if(changed, project))
    }

    pub(super) fn localize(
        &mut self,
        project: ProjectId,
        target: FactoryId,
        keys: Vec<SettingKey>,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let id = self.world.owner(project, Some(target))?;
        let fields = builtin_settings();
        for key in keys {
            let Some(mut value) = fields.inherited_snapshot(self.ecs(), id, key)? else {
                continue;
            };
            // An inherited ceiling may have been raised by another
            // scope in an old file. Detach the displayed value.
            if key == fields::QualityLimit::KEY
                && let Some(store) = store
                && let Some(limit) = self.shared_quality_floor(project, store)?
            {
                value = SettingValue::new::<fields::QualityLimit>(Some(limit));
            }
            // Even if stored on a legacy project, the inherited
            // value must be valid before it can become a new override.
            fields.write_value(self.ecs_mut(), id, &value)?;
        }
        self.local_changes(project, id)
    }

    pub(super) fn inherit(
        &mut self,
        project: ProjectId,
        target: FactoryId,
        keys: Vec<SettingKey>,
    ) -> Result<Outcome, RuntimeError> {
        let id = self.world.owner(project, Some(target))?;
        builtin_settings().inherit(self.ecs_mut(), id, &keys)?;
        self.local_changes(project, id)
    }

    fn shared_quality_floor(
        &self,
        p: ProjectId,
        store: &PrototypeStore,
    ) -> Result<Option<String>, RuntimeError> {
        let order = store.quality_order();
        let level = self.world.increases(p, store)?.shared;
        Ok((level > 0).then(|| order[level].clone()))
    }

    fn local_changes(&mut self, p: ProjectId, id: Entity) -> Result<Outcome, RuntimeError> {
        let (_, changes) = live_changes(self.state.world(), self.ecs(), id, None)?;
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
            .insert_linked(owner, Setting::<F>::own(value));
        self.settings_changed = Some(p);
        Ok(true)
    }

    pub(super) fn apply_setting(
        &mut self,
        p: ProjectId,
        target: Option<FactoryId>,
        action: SettingAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        let owner = self.world.owner(p, target)?;
        // The speculative edit already knows whether this exact key was
        // present, including inherited rows. A successful removal is valid
        // even after changing mods. On a miss the catalog can diagnose typos.
        let previous = match (&action, store) {
            (SettingAction::SetValue(value), Some(_)) => Some(value.current(self.ecs(), owner)?),
            _ => None,
        };
        let applied = Site::Live(self.ecs_mut(), owner).apply(&action, store);
        if let Some(store) = store {
            crate::validate::validate_setting(
                store,
                &action,
                matches!(applied, Ok((_, true))),
                previous.as_ref(),
            )?;
        }
        let (key, mut changed) = applied?;
        if target.is_none()
            && key == fields::QualityLimit::KEY
            && let Some(store) = store
        {
            if let Some(limit) = self.shared_quality_floor(p, store)? {
                self.set_default::<fields::QualityLimit>(p, Some(limit))?;
            }
            changed = self.setting::<fields::QualityLimit>(p, None)?
                != self.state.setting::<fields::QualityLimit>(p, None)?;
        }
        Ok(self.setting_change(p, key, changed))
    }

    fn setting_change(&mut self, p: ProjectId, key: SettingKey, changed: bool) -> Outcome {
        if !changed {
            return Outcome::none();
        }
        self.settings_changed = Some(p);
        if key.impact() == SettingImpact::Display {
            Outcome::meta(p)
        } else {
            Outcome::solve_all(p)
        }
    }
}

enum Site<'a> {
    Inspect,
    Live(&'a mut World, Entity),
}
type Applied = Result<(SettingKey, bool), RuntimeError>;

impl SettingKey {
    pub(crate) fn for_edit(action: &SettingAction) -> Result<Self, RuntimeError> {
        Site::Inspect.apply(action, None).map(|(key, _)| key)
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
                // An incremental command that didn't change the collection
                // must not detach an inherited value. Explicit whole-field
                // assignment and LocalizeSettings can still pin equal values.
                let previous = Setting::<F>::resolve(w, id)?;
                let mut value = previous.clone();
                if !apply(&mut value)? || *previous == value {
                    return Ok((F::KEY, false));
                }
                if crate::settings::is_scope(w, id) {
                    crate::settings::validate_field::<F>(&value)?;
                }
                w.insert_linked(id, Setting::<F>::own(value));
                true
            }
        };
        Ok((F::KEY, changed))
    }

    fn apply(self, edit: &SettingAction, store: Option<&PrototypeStore>) -> Applied {
        use SettingAction as E;
        match edit {
            E::SetValue(value) => {
                let changed = match self {
                    Self::Inspect => {
                        value.direct()?;
                        false
                    }
                    Self::Live(w, id) => {
                        // The registry validates the complete typed value before writing.
                        value.require_direct()?;
                        builtin_settings().write_value(w, id, value)?
                    }
                };
                Ok((value.key(), changed))
            }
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
                    if current.strategy == metatorio_core::beacon::BeaconLayoutStrategy::Custom
                        && *strategy != metatorio_core::beacon::BeaconLayoutStrategy::Custom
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
