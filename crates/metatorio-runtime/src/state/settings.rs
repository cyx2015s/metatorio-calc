//! Apply the same typed edit to the project or a detached field. A collection
//! operation sees the displayed value, including inherited entries.
use super::*;
use crate::{
    LocalSettings, SettingAction, SettingKey, SettingValue,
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
        if self.history.bind_inspectors(registry)? {
            let revision = self.next_revision();
            self.history.republish(revision);
        }
        self.world
            .attach_inspectors(self.history.current(), Arc::new(registry.clone()));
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
        let mut next = edit.project(project)?.overrides(target)?.clone();
        next.set(value);
        let change = edit.set_local_settings(project, target, next)?;
        edit.commit_edit(change, "工厂设置", Some(store))
    }
}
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
        let mut next = match target {
            Some(AnalysisScope::Factory(f)) => {
                self.factory(project, f)?.inspection_settings.clone()
            }
            Some(AnalysisScope::Universe(u)) => {
                self.universe(project, u)?.inspection_settings.clone()
            }
            None => self.project(project)?.inspection_settings.clone(),
        };
        let changed = match action {
            InspectionAction::Set { json } => schema.edit(&mut next, name, &json)?,
            InspectionAction::Reset => next.forget(name),
            InspectionAction::Localize => {
                let owner = target
                    .and_then(|t| self.scope_entity(project, t))
                    .ok_or(RuntimeError::InvalidOperation("本地化需要指定工厂"))?;
                schema.localize(&mut next, name, self.world(), owner)?
            }
        };
        if !changed {
            return Ok(Outcome::none());
        }
        let slot = match target {
            Some(AnalysisScope::Factory(f)) => {
                &mut self.factory_mut(project, f)?.inspection_settings
            }
            Some(AnalysisScope::Universe(u)) => {
                &mut self.universe_mut(project, u)?.inspection_settings
            }
            None => &mut self.project_mut(project)?.inspection_settings,
        };
        *slot = next;
        Ok(Outcome::meta(project))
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
                if fields.contains(&fields::QualityLimit::KEY)
                    && !next.contains(fields::QualityLimit::KEY)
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
        // Display-only edits must not reconcile implicit quality floors in
        // unrelated factories. Classify only fields this batch actually edits.
        let owner = self.project(project)?;
        let changes = crate::settings::builtin_settings().changes(
            owner,
            Some(owner.overrides(target)?),
            owner,
            Some(&next),
        );
        let slot = match target {
            AnalysisScope::Factory(f) => &mut self.factory_mut(project, f)?.overrides,
            AnalysisScope::Universe(u) => &mut self.universe_mut(project, u)?.overrides,
        };
        let changed = replace(slot, next);
        Ok(
            if changes.iter().all(|c| c.impact == SettingImpact::Display) {
                Outcome::meta_if(changed, project)
            } else {
                Outcome::solve_all_if(changed, project)
            },
        )
    }
}

pub(super) fn apply_setting(
    doc: &mut ProjectDocument,
    action: ProjectAction,
    store: Option<&PrototypeStore>,
) -> Result<Outcome, RuntimeError> {
    let old = doc.settings.quality_limit.clone();
    let (key, mut changed) = Site::Project(doc).apply(&action, store)?;
    if key == fields::QualityLimit::KEY
        && let Some(store) = store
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
        let def = F::DEFINITION;
        let changed = match self {
            Self::Inspect => false,
            Self::Project(p) => apply(def.slot(&mut p.settings, &mut p.planning))?,
            Self::Local(project, local) => {
                let mut value = local
                    .value::<F>()
                    .unwrap_or_else(|| def.project(project))
                    .clone();
                apply(&mut value)?;
                // An explicit write detaches even an equal value.
                let changed = local.value::<F>() != Some(&value);
                if changed {
                    local.set(SettingValue::new::<F>(value));
                }
                changed
            }
        };
        Ok((F::KEY, changed))
    }

    fn apply(self, edit: &ProjectAction, store: Option<&PrototypeStore>) -> Applied {
        use ProjectAction as E;
        if let Some(value) = edit.replacement() {
            let key = value.key();
            let direct = value.direct()?;
            let changed = match self {
                Self::Inspect => false,
                Self::Project(project) => (direct.write)(project, &value),
                Self::Local(_, local) => {
                    let changed = local.get(key) != Some(&value);
                    if changed {
                        local.set(value);
                    }
                    changed
                }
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
