use std::{
    collections::{BTreeSet, HashMap},
    fmt,
    iter::once,
    sync::Arc,
};

use metatorio_core::{
    BeaconConfig, Fuel, LocalLocatedMechanic, LocatedMechanic, Location, Mechanic, ModuleConfig,
};
use metatorio_data::store::PrototypeStore;

use crate::analysis::AnalysisScope;
use crate::validate::ModuleSite;

mod consistency;
mod transaction;
use transaction::Edit;
mod world;
pub use consistency::mechanic_quality_level;
use world::DocumentWorld;
mod history;
mod ids;
mod mechanism;
mod plan;
mod review;
mod row;
pub use review::{MachineIssue, MachineReview, MachineReviewSnapshot};
mod settings;
use history::History;
mod sync;
pub use sync::{DocumentSync, DocumentUpdate};
pub use world::{Changed, ChildOf, Enabled, Generations, SolveGenerations};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::document::{
    AppDocument, AutoBeaconPlan, ExternalInput, FactoryDocument, FlowTarget, MechanicEntry,
    MechanicKind, PlanningPreferences, ProjectDocument, TargetExpression, TargetTerm,
};
use crate::id::{
    ExternalInputId, FactoryId, MechanicId, ProjectId, TargetExpressionId, TargetId, TargetTermId,
};
use crate::message::{
    AppMessage, ApplicationAction, BoilerMechanicAction, CleanupAction, CloseDecision,
    DeleteDecision, ExternalInputAction, FactoryAction, FactoryContextAction, FactoryTemplate,
    FlowAction, FluidFuelMechanicAction, FluidHeatMechanicAction, GeneratorMechanicAction,
    HistoryAction, ItemFuelMechanicAction, ItemLaunchMechanicAction, MechanicAction,
    MechanicListAction, MiningMechanicAction, ModuleAction, PlanningAction, PlantMechanicAction,
    ProjectAction, ReactorMechanicAction, RecipeMechanicAction, RuntimeCommand,
    SolarMechanicAction, SolveAction, SpoilMechanicAction, TargetAction, TargetExpressionAction,
    TemperatureEdit, TileDisposeMechanicAction, TileExtractMechanicAction,
};

/// 独立于任何 GUI 框架的可变应用状态。
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeState {
    world: DocumentWorld,
    pub revision: u64,
    pub dirty_projects: BTreeSet<ProjectId>,
    // Kept outside history and project files. An import warning follows
    // its original session project, never another copy of the same file.
    import_notices: HashMap<ProjectId, Vec<crate::Diagnostic>>,
    /// 当前激活的上下文 id（镜像 Runtime.active_context，供新建项目固定到
    /// 当前上下文用——项目创建后自含上下文，不再依赖全局 active_context 回退）。
    pub active_context: Option<String>,
    ids: ids::IdSpace,
    /// 内存中的撤销/重做时间线。只快照 `AppDocument`；不落盘、不跨重启。
    history: History,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self::new(AppDocument::default())
    }
}

impl RuntimeState {
    pub fn new(mut document: AppDocument) -> Self {
        document.migrate_legacy_major_quality();
        if document.required_schema_version() > document.schema_version {
            document.update_schema_version();
        }
        let mut import_notices = HashMap::new();
        for project in &mut document.projects {
            let notices = crate::supply::normalize(project);
            if !notices.is_empty() {
                import_notices.insert(project.id, notices);
            }
        }
        let world = DocumentWorld::new(&document);
        let mut state = Self {
            import_notices,
            // The normalized input is already the exact first read model.
            // Keep it for readers instead of allocating it a second time.
            history: History::new(document),
            world,
            revision: 0,
            dirty_projects: BTreeSet::new(),
            active_context: None,
            ids: ids::IdSpace::default(),
        };
        state.refresh_next_id();
        state
    }

    pub fn import_notices(&self, project: ProjectId) -> &[crate::Diagnostic] {
        self.import_notices
            .get(&project)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// 接收一条用户消息并返回供外层运行时执行的副作用列表。
    ///
    /// 所有应用内部枚举均显式穷举匹配，新增消息变体时编译器会强制更新此处分发逻辑。
    pub fn dispatch(&mut self, message: AppMessage) -> Result<DispatchResult, RuntimeError> {
        self.dispatch_with_store(message, None)
    }

    /// The store belongs to Runtime. Borrow it only for this dispatch, so
    /// checking a capability and writing the field use the same target.
    pub(crate) fn dispatch_with_store(
        &mut self,
        message: AppMessage,
        store: Option<&PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        if let AppMessage::History(action) = message {
            return match action {
                HistoryAction::Undo => self.undo(),
                HistoryAction::Redo => self.redo(),
            };
        }

        let mut edit = self.transaction();
        let label = message_label(&message);
        let outcome = match message {
            AppMessage::DisableIncompatible { .. } => {
                return Err(RuntimeError::InvalidOperation(
                    "请先检查设备并使用原 edit_guard 提交",
                ));
            }
            AppMessage::Application(action) => edit.apply_application(action)?,
            AppMessage::Project { project, action } => {
                edit.apply_project(project, action, store)?
            }
            AppMessage::Settings {
                project,
                target,
                action,
            } => edit.apply_local_settings(project, target, action, store)?,
            AppMessage::Factory {
                project,
                factory,
                action,
            } => edit.apply_factory(project, factory, action, store)?,
            AppMessage::Universe {
                project,
                universe,
                action,
            } => edit.apply_universe(project, universe, action, store)?,
            AppMessage::History(_) => unreachable!("history handled above"),
        };

        edit.commit_edit(outcome, label, store)
    }

    /// Read-only companion to document_snapshot(). Native views can keep it
    /// across frames without holding a runtime lock.
    pub fn generations(&self) -> Arc<Generations> {
        self.world.snapshot()
    }

    /// 当前撤销/重做可用性（随每次 DispatchResult 回传，也供只读查询）。
    pub fn history_status(&self) -> HistoryStatus {
        HistoryStatus {
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
            undo_label: self.history.undo_label().map(str::to_string),
            redo_label: self.history.redo_label().map(str::to_string),
            focus: None,
        }
    }

    /// Document-only history. With loaded game data, dispatch the history
    /// action through Runtime so implicit quality requirements are observed.
    pub fn undo(&mut self) -> Result<DispatchResult, RuntimeError> {
        self.step_history(HistoryAction::Undo, |_| None)
    }

    /// Document-only replay. See [Self::undo] for the online entry point.
    pub fn redo(&mut self) -> Result<DispatchResult, RuntimeError> {
        self.step_history(HistoryAction::Redo, |_| None)
    }

    pub(crate) fn step_history<'a>(
        &mut self,
        action: HistoryAction,
        catalog: impl Fn(&ProjectDocument) -> Option<&'a PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        let redo = action == HistoryAction::Redo;
        if !(if redo {
            self.history.can_redo()
        } else {
            self.history.can_undo()
        }) {
            return self.finish(Outcome::none());
        }
        let rev = self.next_revision();
        let versions = &mut self.world;
        let (outcome, focus) = if let Some(row) = self.history.adjacent_row(redo) {
            let before = self.history.current();
            let focus = row.focus(before);
            versions.publish_row(row, before, rev);
            let mut outcome = Outcome::meta(focus.project.expect("a row has a project"));
            outcome.factory = focus.factory;
            outcome.universe = focus.universe;
            let old = row.project(before);
            let implicit = catalog(old)
                .filter(|store| row.changes_quality(before, store.quality_order()))
                .map(|store| (store, self.history.shared(), row.clone()));
            self.history.step(redo, rev);
            if let Some((store, prior, row)) = implicit {
                outcome.recompute_all = versions.publish_implicit_quality(
                    row.project(&prior),
                    row.project(self.history.current()),
                    store,
                    rev,
                );
            }
            (outcome, focus)
        } else {
            let before = self.history.shared();
            self.history.step(redo, rev);
            let after = self.history.shared();
            let focus = if redo {
                focus_between(&before, &after)
            } else {
                focus_between(&after, &before)
            };
            versions.publish(&before, &after, rev);
            self.refresh_next_id();
            (self.outcome_for_diff(&before, &after, catalog), focus)
        };
        let mut result = self.finish(outcome)?;
        result.history.focus = Some(focus);
        Ok(result)
    }

    /// 变化的项目落盘。对精确还原的历史文档，补入只在游戏数据载入后
    /// 才能确定的依赖变化，再按同一份求解代际派发重算。
    fn outcome_for_diff<'a>(
        &mut self,
        before: &AppDocument,
        after: &AppDocument,
        catalog: impl Fn(&ProjectDocument) -> Option<&'a PrototypeStore>,
    ) -> Outcome {
        let mut outcome = Outcome {
            changed: true,
            ..Outcome::default()
        };
        for project in &after.projects {
            let previous = before.projects.iter().find(|p| p.id == project.id);
            if previous == Some(project) {
                continue;
            }
            // A new project or changed context was fully invalidated by publish().
            if let Some(old) = previous
                && old.context_id == project.context_id
                && let Some(store) = catalog(project)
            {
                self.world
                    .publish_implicit_quality(old, project, store, self.revision);
            }
            self.dirty_projects.insert(project.id);
            outcome.commands.push(RuntimeCommand::Persist {
                project: project.id,
                path: None,
            });
            for factory in &project.factories {
                if self.solve_inputs_changed(project.id, AnalysisScope::Factory(factory.id)) {
                    outcome.commands.push(RuntimeCommand::Recompute {
                        project: project.id,
                        factory: factory.id,
                    });
                }
            }
            for universe in &project.universes {
                if self.solve_inputs_changed(project.id, AnalysisScope::Universe(universe.id)) {
                    outcome.commands.push(RuntimeCommand::RecomputeUniverse {
                        project: project.id,
                        universe: universe.id,
                    });
                }
            }
        }
        // 撤销「新建项目」时把脏标记一并收回。
        for project in &before.projects {
            if !after.projects.iter().any(|p| p.id == project.id) {
                self.dirty_projects.remove(&project.id);
            }
        }
        outcome
    }

    pub fn project(&self, id: ProjectId) -> Result<&ProjectDocument, RuntimeError> {
        self.document()
            .projects
            .iter()
            .find(|project| project.id == id)
            .ok_or(RuntimeError::ProjectNotFound(id))
    }

    pub fn factory(
        &self,
        project: ProjectId,
        factory: FactoryId,
    ) -> Result<&FactoryDocument, RuntimeError> {
        self.project(project)?
            .factories
            .iter()
            .find(|candidate| candidate.id == factory)
            .ok_or(RuntimeError::FactoryNotFound { project, factory })
    }

    pub fn universe(
        &self,
        project: ProjectId,
        universe: crate::id::UniverseId,
    ) -> Result<&crate::document::UniverseDocument, RuntimeError> {
        self.project(project)?
            .universes
            .iter()
            .find(|candidate| candidate.id == universe)
            .ok_or(RuntimeError::UniverseNotFound { project, universe })
    }

    /// 用给定机制整体替换工厂的机制列表（自动规划回写用）。
    ///
    /// 走与 reducer 相同的收尾流程：bump revision、标记 dirty、产生
    /// `Persist` / `Recompute` 命令——**不要**绕过它直接
    /// 改写 `factory.mechanics`，否则文档不会落盘、GUI 也收不到变更广播。
    pub fn replace_factory_mechanics(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
        mechanics: Vec<Mechanic>,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let outcome = edit.replace_rows(project, factory, mechanics)?;
        edit.commit(outcome, "自动规划")
    }

    /// 自动规划回写：替换机制列表，**并把工厂标记为严格供给**。
    ///
    /// 自动规划**总是**按严格供给求解（[`crate::solve::plan_auto_plan`] 里写死
    /// `strict_source = true`），所以文档必须跟着落在同一个模式下：否则规划按严格
    /// 供给给出 A，而之后任何一次普通重解（[`crate::solve::solve_snapshot_with`]
    /// 按 `factory.strict_source` 走）会给出 B，同一个工厂两套结果——实际使用中
    /// 反复出现「人和 agent 都忘了开严格供给，于是看到错误结果」。
    ///
    /// 替换模式下，配置列表等价时保留顺序和 ID，启用已选配置并补严格供给标记。重新分配机制 id 会让前端
    /// 的选择态失效，而计划本身没变。两者都没变时返回 `changed = false`，调用方
    /// 可据此直接重解（命中缓存）而不必落盘。
    pub fn apply_auto_plan(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
        mechanics: Vec<Mechanic>,
    ) -> Result<DispatchResult, RuntimeError> {
        self.apply_auto_plan_with_store(project, factory, mechanics, None)
    }

    pub(crate) fn apply_auto_plan_with_store(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
        mechanics: Vec<Mechanic>,
        store: Option<&PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let applied = edit.install_factory_plan(project, factory, mechanics, store)?;
        let mut outcome = Outcome::solve_factory_if(applied.changed, project, factory);
        outcome.created.mechanics = applied.created;
        edit.commit_writeback(outcome, "自动规划", store)
    }

    /// 求解后清理回写：按每机制用量删减/重排机制（同样走 reducer 收尾）。
    ///
    /// - `RemoveUnused` / `RemoveUnsolvable`：用量**恰为 0** 的机制移除。求解后端
    ///   只给精确顶点解，未用到的变量就是精确的 0，所以不需要任何阈值——早先那个
    ///   `1e-9` 是给内点法稠密尾值准备的，已随 clarabel 一起删掉；而"用量很小但
    ///   必需"的上游机制（例如目标 1/s 时 ~3e-10 的链）必须原样保留；
    /// - `SortBySolutionRate`：按用量从大到小重排。
    pub fn apply_cleanup(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
        action: CleanupAction,
        used: &HashMap<MechanicId, f64>,
    ) -> Result<DispatchResult, RuntimeError> {
        self.apply_cleanup_retaining(project, factory, action, used, &[], None)
    }

    pub(crate) fn apply_cleanup_retaining(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
        action: CleanupAction,
        used: &HashMap<MechanicId, f64>,
        witnesses: &[MechanicId],
        store: Option<&PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let factory_doc = edit.factory_mut(project, factory)?;
        match action {
            CleanupAction::RemoveUnused | CleanupAction::RemoveUnsolvable => {
                let before = factory_doc.mechanics.len();
                factory_doc.mechanics.retain(|e| {
                    used.get(&e.id).copied().unwrap_or(0.0) != 0.0 || witnesses.contains(&e.id)
                });
                if !witnesses.is_empty() && before == factory_doc.mechanics.len() {
                    return edit.commit(
                        Outcome::solve_factory_if(false, project, factory),
                        "清理机制",
                    );
                }
            }
            CleanupAction::SortBySolutionRate => {
                factory_doc.mechanics.sort_by(|a, b| {
                    let rate = |entry: &MechanicEntry| used.get(&entry.id).copied().unwrap_or(0.0);
                    rate(b)
                        .partial_cmp(&rate(a))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
        }
        edit.commit_writeback(Outcome::solve_factory(project, factory), "清理机制", store)
    }

    /// 关闭（从工作区移除）一个项目（`RuntimeCommand::CloseProject` 的回写）。
    pub fn close_project(&mut self, project: ProjectId) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        edit.remove_project(project)?;
        edit.commit(Outcome::meta_without_project(), "关闭项目")
    }

    fn next_revision(&mut self) -> u64 {
        self.revision = self
            .revision
            .checked_add(1)
            .expect("session revision exhausted");
        self.revision
    }

    fn solve_inputs_changed(&self, project: ProjectId, scope: AnalysisScope) -> bool {
        self.world
            .solve(project, scope)
            .is_none_or(|r| r == self.revision)
    }

    fn calculation_inputs_changed(&self, project: ProjectId, scope: AnalysisScope) -> bool {
        self.world
            .planning(project, scope)
            .is_none_or(|r| r == self.revision)
    }

    /// 收尾：按 [`Outcome`] 的分类追加副作用命令。
    ///
    /// 元数据变更只落盘。目标重排在发布后复用求解输入的比较结果。
    fn finish(&mut self, mut outcome: Outcome) -> Result<DispatchResult, RuntimeError> {
        if outcome.changed {
            if let Some(project) = outcome.project {
                self.dirty_projects.insert(project);
                outcome.commands.push(RuntimeCommand::Persist {
                    project,
                    path: None,
                });
                if let Some(scope) = outcome.reordered
                    && self.solve_inputs_changed(project, scope)
                {
                    match scope {
                        AnalysisScope::Factory(id) => outcome.factory = Some(id),
                        AnalysisScope::Universe(id) => outcome.universe = Some(id),
                    }
                }
                // Command consumers return the first solution. A quality
                // change may affect peers, but its own edited scope must
                // receive the planning or cleanup report.
                if let Some(factory) = outcome.factory {
                    outcome
                        .commands
                        .push(RuntimeCommand::Recompute { project, factory });
                }
                if let Some(universe) = outcome.universe {
                    outcome
                        .commands
                        .push(RuntimeCommand::RecomputeUniverse { project, universe });
                }
                if outcome.recompute_all {
                    let doc = self.project(project)?;
                    for f in &doc.factories {
                        if Some(f.id) != outcome.factory
                            && self
                                .calculation_inputs_changed(project, AnalysisScope::Factory(f.id))
                        {
                            outcome.commands.push(RuntimeCommand::Recompute {
                                project,
                                factory: f.id,
                            });
                        }
                    }
                    for u in &doc.universes {
                        if Some(u.id) != outcome.universe
                            && self
                                .calculation_inputs_changed(project, AnalysisScope::Universe(u.id))
                        {
                            outcome.commands.push(RuntimeCommand::RecomputeUniverse {
                                project,
                                universe: u.id,
                            });
                        }
                    }
                }
            }
        }

        Ok(DispatchResult {
            existing_external_input: outcome.existing_external_input,
            universe_solve: None,
            revision: self.revision,
            changed: outcome.changed,
            commands: outcome.commands,
            created: outcome.created,
            history: self.history_status(),
        })
    }

    /// 整体替换里程碑（"默认里程碑"等批量操作）。
    ///
    /// 走 `finish`：里程碑改变可达性，因此需要递增 revision、标记脏项目、
    /// 落盘并重解项目内全部工厂（`solve_all`）。早期版本只改内存并返回
    /// `bool`，导致前端必须手写「刷新可达性/重取里程碑」的补偿逻辑，
    /// 且求解结果保持陈旧。
    pub fn replace_milestones(
        &mut self,
        project_id: ProjectId,
        milestones: Vec<crate::document::Milestone>,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let changed = replace(
            &mut edit.project_mut(project_id)?.settings.milestones,
            milestones,
        );
        edit.commit(Outcome::solve_all_if(changed, project_id), "默认里程碑")
    }

    /// 整体替换「枚举插件」列表（"使用最佳插件"等批量操作）。
    ///
    /// 走 `finish`：枚举列表决定自动规划为每条机制枚举哪些插件组合，因此需要
    /// 递增 revision、标记脏项目、落盘并重解项目内全部工厂。
    pub fn replace_enumerated_modules(
        &mut self,
        project_id: ProjectId,
        modules: Vec<metatorio_core::IdWithQuality>,
    ) -> Result<DispatchResult, RuntimeError> {
        self.replace_enumerated_modules_checked(project_id, modules, None)
    }

    pub(crate) fn replace_enumerated_modules_checked(
        &mut self,
        project_id: ProjectId,
        modules: Vec<metatorio_core::IdWithQuality>,
        store: Option<&PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let changed = replace(
            &mut edit.project_mut(project_id)?.planning.enumerate_modules,
            modules,
        );
        edit.commit_edit(
            Outcome::solve_all_if(changed, project_id),
            "使用最佳插件",
            store,
        )
    }

    pub fn apply_universe_auto_plan(
        &mut self,
        project: ProjectId,
        universe: crate::UniverseId,
        mechanics: Vec<LocatedMechanic>,
    ) -> Result<DispatchResult, RuntimeError> {
        self.apply_universe_auto_plan_with_store(project, universe, mechanics, None)
    }

    pub(crate) fn apply_universe_auto_plan_with_store(
        &mut self,
        project: ProjectId,
        universe: crate::UniverseId,
        mechanics: Vec<LocatedMechanic>,
        store: Option<&PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let applied = edit.install_universe_plan(project, universe, mechanics, store)?;
        let mut outcome = Outcome::meta_if(applied.changed, project);
        if applied.changed {
            outcome.universe = Some(universe);
            outcome.created.mechanics = applied.created;
        }
        edit.commit_writeback(outcome, "宇宙自动规划", store)
    }
    pub fn apply_universe_cleanup(
        &mut self,
        project: ProjectId,
        universe: crate::UniverseId,
        action: CleanupAction,
        used: &HashMap<MechanicId, f64>,
    ) -> Result<DispatchResult, RuntimeError> {
        self.apply_universe_cleanup_retaining(project, universe, action, used, &[], None)
    }

    pub(crate) fn apply_universe_cleanup_retaining(
        &mut self,
        project: ProjectId,
        universe: crate::UniverseId,
        action: CleanupAction,
        used: &HashMap<MechanicId, f64>,
        witnesses: &[MechanicId],
        store: Option<&PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let doc = edit.universe_mut(project, universe)?;
        let before = doc.mechanics.clone();
        match action {
            CleanupAction::RemoveUnused | CleanupAction::RemoveUnsolvable => {
                doc.mechanics.retain(|e| {
                    used.get(&e.id).copied().unwrap_or(0.0) != 0.0 || witnesses.contains(&e.id)
                })
            }
            CleanupAction::SortBySolutionRate => doc.mechanics.sort_by(|a, b| {
                used.get(&b.id)
                    .unwrap_or(&0.0)
                    .total_cmp(used.get(&a.id).unwrap_or(&0.0))
            }),
        }
        let changed = before != doc.mechanics;
        let mut outcome = Outcome::meta_if(changed, project);
        if changed {
            outcome.universe = Some(universe);
        }
        edit.commit_writeback(outcome, "清理宇宙机制", store)
    }
}
impl RuntimeState {
    pub(crate) fn create_project(
        &mut self,
        name: String,
        factory_name: String,
        template: FactoryTemplate,
    ) -> (ProjectId, FactoryId) {
        let mut edit = self.transaction();
        let ids = edit.create_project(name, factory_name, template);
        edit.record("新建项目");
        ids
    }
}
impl Edit<'_> {
    fn commit_edit(
        mut self,
        mut outcome: Outcome,
        label: &'static str,
        store: Option<&PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        // Deleting a scope is a structural checkpoint. Keep the exact
        // project defaults even when the last implicit requirement goes
        // away, but invalidate peers that depended on it.
        if outcome.removed_scope
            && let (Some(id), Some(store)) = (outcome.project, store)
        {
            let before = self.state.history.shared();
            let state = self.record(label);
            if let Some(old) = before.projects.iter().find(|p| p.id == id)
                && let Some(new) = state.history.current().projects.iter().find(|p| p.id == id)
            {
                outcome.recompute_all =
                    state
                        .world
                        .publish_implicit_quality(old, new, store, state.revision);
            }
            return state.finish(outcome);
        }
        // Check dependencies before publishing any values. A quality
        // increase affects every scope, including those not being edited.
        // Metadata, visual order, and exact history restoration never
        // rewrite a pre-existing document as a side effect.
        if outcome.changed
            && (outcome.factory.is_some() || outcome.universe.is_some() || outcome.recompute_all)
            && let Some(project) = outcome.project
        {
            if let Some(store) = store
                && self.needs_reconciliation(store)
            {
                let previous = self
                    .state
                    .history
                    .current()
                    .projects
                    .iter()
                    .find(|p| p.id == project);
                let doc = self
                    .document
                    .projects
                    .iter_mut()
                    .find(|p| p.id == project)
                    .ok_or(RuntimeError::ProjectNotFound(project))?;
                if doc.reconcile_quality(previous, store) {
                    outcome.recompute_all = true;
                    if previous == Some(doc) {
                        return self.state.finish(Outcome::none());
                    }
                }
            }
            outcome
                .commands
                .push(RuntimeCommand::EnsureQualityLimit { project });
        }
        self.commit(outcome, label)
    }

    /// 提交一次编辑（有变化时记录历史快照），然后走统一的收尾流程。
    fn commit(self, outcome: Outcome, label: &'static str) -> Result<DispatchResult, RuntimeError> {
        let state = if outcome.changed {
            self.record(label)
        } else {
            self.state
        };
        state.finish(outcome)
    }

    fn replace_rows(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
        mechanics: Vec<Mechanic>,
    ) -> Result<Outcome, RuntimeError> {
        self.factory(project, factory)?;
        let entries: Vec<MechanicEntry> = mechanics
            .into_iter()
            .map(|mechanic| {
                let id = self.allocate_id();
                MechanicEntry {
                    id,
                    enabled: true,
                    mechanic,
                }
            })
            .collect();
        let created: Vec<MechanicId> = entries.iter().map(|entry| entry.id).collect();
        self.factory_mut(project, factory)?.mechanics = entries;
        let mut outcome = Outcome::solve_factory(project, factory);
        outcome.created.mechanics.extend(created);
        Ok(outcome)
    }

    // The legacy standalone state API has no catalog. Runtime writebacks
    // always carry the same store the worker used to compute the plan.
    fn commit_writeback(
        self,
        outcome: Outcome,
        label: &'static str,
        store: Option<&PrototypeStore>,
    ) -> Result<DispatchResult, RuntimeError> {
        match store {
            Some(_) => self.commit_edit(outcome, label, store),
            None => self.commit(outcome, label),
        }
    }

    fn create_project(
        &mut self,
        name: String,
        factory_name: String,
        template: FactoryTemplate,
    ) -> (ProjectId, FactoryId) {
        let id = self.allocate_id();
        let factory_id = self.allocate_id();
        let factory = self.new_factory(factory_id, factory_name, template);
        self.document.projects.push(ProjectDocument {
            id,
            name: non_empty(name, "Unnamed project"),
            context_id: self.state.active_context.clone(),
            factories: vec![factory],
            ..ProjectDocument::default()
        });
        (id, factory_id)
    }

    fn apply_application(&mut self, action: ApplicationAction) -> Result<Outcome, RuntimeError> {
        match action {
            ApplicationAction::NewProject { name } => {
                let (id, factory_id) =
                    self.create_project(name, "新工厂".to_string(), FactoryTemplate::Empty);
                let mut outcome = Outcome::meta(id);
                outcome.created.project(id);
                outcome.created.factory(factory_id);
                Ok(outcome)
            }
            ApplicationAction::OpenProject { path } => {
                Ok(Outcome::command(RuntimeCommand::LoadProject { path }))
            }
            ApplicationAction::SaveProject { project } => {
                self.project(project)?;
                // 显式保存用专用命令：没有记忆路径时 app 层报错，而不是像自动
                // 落盘那样静默跳过（否则 agent 无法区分「已保存」与「没保存」）。
                Ok(Outcome::command(RuntimeCommand::SaveProject { project }))
            }
            ApplicationAction::SaveProjectAs { project, path } => {
                self.project(project)?;
                Ok(Outcome::command(RuntimeCommand::Persist {
                    project,
                    path: Some(path),
                }))
            }
            ApplicationAction::CloseProject { project, decision } => {
                self.project(project)?;
                match decision {
                    CloseDecision::Cancel => Ok(Outcome::none()),
                    CloseDecision::Discard => {
                        self.remove_project(project)?;
                        Ok(Outcome::meta_without_project())
                    }
                    CloseDecision::Save => Ok(Outcome::commands(vec![
                        RuntimeCommand::Persist {
                            project,
                            path: None,
                        },
                        RuntimeCommand::CloseProject { project },
                    ])),
                }
            }
            ApplicationAction::DeleteProject { project, decision } => {
                if matches!(decision, DeleteDecision::Confirm) {
                    self.remove_project(project)?;
                    Ok(Outcome::meta_without_project())
                } else {
                    self.project(project)?;
                    Ok(Outcome::none())
                }
            }
            ApplicationAction::ReorderProject { project, position } => {
                let index = self
                    .document
                    .projects
                    .iter()
                    .position(|candidate| candidate.id == project)
                    .ok_or(RuntimeError::ProjectNotFound(project))?;
                let changed = move_item(&mut self.document.projects, index, position);
                Ok(Outcome::meta_if(changed, project))
            }
            ApplicationAction::LoadGameContext {
                executable_path,
                mod_path,
            } => Ok(Outcome::command(RuntimeCommand::LoadGameContext {
                executable_path,
                mod_path,
            })),
            ApplicationAction::LoadCachedContext => {
                Ok(Outcome::command(RuntimeCommand::LoadCachedContext))
            }
            // 上下文注册表（磁盘缓存清单 + 内存 store）在 app 层，reducer 只
            // 发命令；这样 GUI 与 MCP 走同一条路径，而不是只有 Tauri 命令能改。
            ApplicationAction::SetActiveContext { context } => {
                Ok(Outcome::command(RuntimeCommand::SetActiveContext {
                    context: context.clone(),
                }))
            }
            ApplicationAction::RenameContext { id, name } => {
                Ok(Outcome::command(RuntimeCommand::RenameContext {
                    id: id.clone(),
                    name: name.clone(),
                }))
            }
            ApplicationAction::DeleteContext { id } => {
                Ok(Outcome::command(RuntimeCommand::DeleteContext {
                    id: id.clone(),
                }))
            }
            ApplicationAction::CheckForUpdate => {
                Ok(Outcome::command(RuntimeCommand::CheckForUpdate))
            }
            ApplicationAction::InstallUpdate => Ok(Outcome::command(RuntimeCommand::InstallUpdate)),
            ApplicationAction::RestartAfterUpdate => {
                Ok(Outcome::command(RuntimeCommand::RestartAfterUpdate))
            }
        }
    }

    fn apply_project(
        &mut self,
        project_id: ProjectId,
        action: ProjectAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        self.project(project_id)?;

        match action {
            ProjectAction::SetName { name } => {
                let project = self.project_mut(project_id)?;
                let changed = replace(&mut project.name, non_empty(name, "Unnamed project"));
                Ok(Outcome::meta_if(changed, project_id))
            }
            ProjectAction::AddFactory { name, template } => {
                let factory_id = self.allocate_id();
                let factory = self.new_factory(factory_id, name, template);
                let template_mechanics: Vec<MechanicId> =
                    factory.mechanics.iter().map(|entry| entry.id).collect();
                self.project_mut(project_id)?.factories.push(factory);
                let mut outcome = Outcome::solve_factory(project_id, factory_id);
                outcome.created.factory(factory_id);
                outcome.created.mechanics.extend(template_mechanics);
                Ok(outcome)
            }
            ProjectAction::CloneFactory { factory } => {
                let source = self
                    .project(project_id)?
                    .factories
                    .iter()
                    .find(|candidate| candidate.id == factory)
                    .cloned()
                    .ok_or(RuntimeError::FactoryNotFound {
                        project: project_id,
                        factory,
                    })?;
                let clone = self.clone_factory(source);
                let clone_id = clone.id;
                self.project_mut(project_id)?.factories.push(clone);
                let mut outcome = Outcome::solve_factory(project_id, clone_id);
                outcome.created.factory(clone_id);
                Ok(outcome)
            }
            ProjectAction::RemoveFactory { factory } => {
                let project = self.project_mut(project_id)?;
                let index = project
                    .factories
                    .iter()
                    .position(|candidate| candidate.id == factory)
                    .ok_or(RuntimeError::FactoryNotFound {
                        project: project_id,
                        factory,
                    })?;
                project.factories.remove(index);
                Ok(Outcome {
                    removed_scope: true,
                    ..Outcome::meta(project_id)
                })
            }
            ProjectAction::ReorderFactory { factory, position } => {
                let project = self.project_mut(project_id)?;
                let index = project
                    .factories
                    .iter()
                    .position(|candidate| candidate.id == factory)
                    .ok_or(RuntimeError::FactoryNotFound {
                        project: project_id,
                        factory,
                    })?;
                let changed = move_item(&mut project.factories, index, position);
                Ok(Outcome::meta_if(changed, project_id))
            }
            ProjectAction::AddUniverse { name } => {
                let universe_id = self.allocate_id();
                let universe = crate::document::UniverseDocument {
                    id: universe_id,
                    name: non_empty(name, "Unnamed universe"),
                    ..crate::document::UniverseDocument::default()
                };
                self.project_mut(project_id)?.universes.push(universe);
                let mut outcome = Outcome::meta(project_id);
                outcome.created.universe(universe_id);
                Ok(outcome)
            }
            ProjectAction::CloneUniverse { universe } => {
                let source = self
                    .project(project_id)?
                    .universes
                    .iter()
                    .find(|candidate| candidate.id == universe)
                    .cloned()
                    .ok_or(RuntimeError::UniverseNotFound {
                        project: project_id,
                        universe,
                    })?;
                let clone = self.clone_universe(source);
                let clone_id = clone.id;
                self.project_mut(project_id)?.universes.push(clone);
                let mut outcome = Outcome::meta(project_id);
                outcome.created.universe(clone_id);
                Ok(outcome)
            }
            ProjectAction::RemoveUniverse { universe } => {
                let project = self.project_mut(project_id)?;
                let index = project
                    .universes
                    .iter()
                    .position(|candidate| candidate.id == universe)
                    .ok_or(RuntimeError::UniverseNotFound {
                        project: project_id,
                        universe,
                    })?;
                project.universes.remove(index);
                Ok(Outcome {
                    removed_scope: true,
                    ..Outcome::meta(project_id)
                })
            }
            ProjectAction::ReorderUniverse { universe, position } => {
                let project = self.project_mut(project_id)?;
                let index = project
                    .universes
                    .iter()
                    .position(|candidate| candidate.id == universe)
                    .ok_or(RuntimeError::UniverseNotFound {
                        project: project_id,
                        universe,
                    })?;
                let changed = move_item(&mut project.universes, index, position);
                Ok(Outcome::meta_if(changed, project_id))
            }
            ProjectAction::RenameUniverse { universe, name } => {
                let target = self
                    .project_mut(project_id)?
                    .universes
                    .iter_mut()
                    .find(|candidate| candidate.id == universe)
                    .ok_or(RuntimeError::UniverseNotFound {
                        project: project_id,
                        universe,
                    })?;
                let changed = replace(&mut target.name, non_empty(name, "Unnamed universe"));
                Ok(Outcome::meta_if(changed, project_id))
            }
            ProjectAction::SetContext { context } => {
                let changed = replace(&mut self.project_mut(project_id)?.context_id, context);
                Ok(Outcome::solve_all_if(changed, project_id))
            }
            action => settings::apply_setting(self.project_mut(project_id)?, action, store),
        }
    }

    fn apply_universe(
        &mut self,
        project_id: ProjectId,
        universe_id: crate::id::UniverseId,
        action: crate::message::UniverseAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        use crate::document::{
            LocatedTarget, LocatedTargetExpression, LocatedTargetTerm, UniverseMechanicEntry,
        };
        use crate::message::UniverseAction;
        use metatorio_core::OrbitalCargoMechanic;

        self.universe(project_id, universe_id)?;
        let recompute = !matches!(
            &action,
            UniverseAction::ReorderMechanic { .. }
                | UniverseAction::ReorderTarget { .. }
                | UniverseAction::ReorderTargetExpression { .. }
                | UniverseAction::ReorderTargetExpressionTerm { .. }
                | UniverseAction::ReorderExternalInput { .. }
        );
        let mut outcome = match action {
            UniverseAction::SetBudgets {
                budgets,
                expected,
                plan,
            } => {
                crate::analysis::Budget::validate_edit(
                    &self.universe(project_id, universe_id)?.budgets,
                    expected.as_deref(),
                    &budgets,
                    true,
                )?;
                let applied = plan
                    .map(|rows| self.install_universe_plan(project_id, universe_id, rows, store))
                    .transpose()?
                    .unwrap_or_default();
                let budgets_changed = replace(
                    &mut self.universe_mut(project_id, universe_id)?.budgets,
                    budgets,
                );
                let mut outcome = Outcome::meta_if(budgets_changed || applied.changed, project_id);
                outcome.created.mechanics = applied.created;
                Ok(outcome)
            }
            UniverseAction::Solve(action) => Ok(Outcome::command(match action {
                SolveAction::Recompute => RuntimeCommand::RecomputeUniverse {
                    project: project_id,
                    universe: universe_id,
                },
                SolveAction::AutoPlan => RuntimeCommand::AutoPlanUniverse {
                    project: project_id,
                    universe: universe_id,
                },
            })),
            UniverseAction::Cleanup(action) => {
                Ok(Outcome::command(RuntimeCommand::CleanupUniverse {
                    project: project_id,
                    universe: universe_id,
                    action,
                }))
            }
            UniverseAction::SetExternalPrices { prices } => {
                let rows = &self.universe(project_id, universe_id)?.external_inputs;
                let mut edited = crate::supply::set_prices(rows, prices)?;
                if rows == &edited {
                    return Ok(Outcome::none());
                }
                let mut outcome = Outcome::meta(project_id);
                for row in &mut edited[rows.len()..] {
                    row.id = self.allocate_id();
                    outcome.created.external_input(row.id);
                }
                self.universe_mut(project_id, universe_id)?.external_inputs = edited;
                Ok(outcome)
            }
            UniverseAction::AddExternalInput { flow, penalty } => {
                validate_non_negative("外部输入成本", penalty)?;
                let rows = &self.universe(project_id, universe_id)?.external_inputs;
                if let Some(row) = crate::supply::find(rows, &flow) {
                    return Ok(Outcome::existing_input(row.id, row.penalty));
                }
                let id = self.allocate_id();
                self.universe_mut(project_id, universe_id)?
                    .external_inputs
                    .push(crate::document::LocatedExternalInput { id, flow, penalty });
                let mut outcome = Outcome::meta(project_id);
                outcome.created.external_input(id);
                Ok(outcome)
            }
            UniverseAction::RemoveExternalInput { input } => {
                let inputs = &mut self.universe_mut(project_id, universe_id)?.external_inputs;
                let changed = remove_by_id(inputs, input)?;
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::SetExternalInputFlow { input, flow } => {
                let inputs = &mut self.universe_mut(project_id, universe_id)?.external_inputs;
                let index = index_by_id(inputs, input)?;
                crate::supply::check_move(inputs, input, &flow)?;
                let changed = replace(&mut inputs[index].flow, flow);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::SetExternalInputPenalty { input, penalty } => {
                if !penalty.is_finite() || penalty < 0.0 {
                    return Err(RuntimeError::InvalidValue(
                        "外部输入成本必须为非负有限数".into(),
                    ));
                }
                let inputs = &mut self.universe_mut(project_id, universe_id)?.external_inputs;
                let index = index_by_id(inputs, input)?;
                let changed = replace(&mut inputs[index].penalty, penalty);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::ReorderExternalInput { input, position } => {
                let inputs = &mut self.universe_mut(project_id, universe_id)?.external_inputs;
                let index = index_by_id(inputs, input)?;
                let changed = move_item(inputs, index, position);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::CloneMechanic { mechanic } => {
                let mut entry = self
                    .universe(project_id, universe_id)?
                    .mechanics
                    .iter()
                    .find(|e| e.id == mechanic)
                    .cloned()
                    .ok_or(RuntimeError::UniverseMechanicNotFound {
                        project: project_id,
                        universe: universe_id,
                        mechanic,
                    })?;
                if entry.enabled
                    && let Some(store) = store
                {
                    crate::validate::check_located_profile_row(store, mechanic, &entry.mechanic)?;
                }
                let id = self.allocate_id();
                entry.id = id;
                self.universe_mut(project_id, universe_id)?
                    .mechanics
                    .push(entry);
                let mut outcome = Outcome::meta(project_id);
                outcome.created.mechanic(id);
                Ok(outcome)
            }
            UniverseAction::SetTransportItem { mechanic, item } => {
                let entry = self.universe_mechanic_mut(project_id, universe_id, mechanic)?;
                let (LocatedMechanic::RocketExport(transfer)
                | LocatedMechanic::OrbitalDrop(transfer)) = &mut entry.mechanic
                else {
                    return Err(RuntimeError::InvalidValue("机制不是轨道货运".into()));
                };
                let changed = replace(&mut transfer.item, item);
                Ok(Outcome::meta_if(changed, project_id))
            }

            UniverseAction::AddLocalMechanic { location, kind } => {
                let mechanic_id = self.allocate_id();
                let mechanic = kind
                    .default_mechanic()
                    .ok_or(RuntimeError::UnsupportedMechanic)?;
                self.universe_mut(project_id, universe_id)?
                    .mechanics
                    .push(UniverseMechanicEntry {
                        id: mechanic_id,
                        enabled: true,
                        mechanic: LocatedMechanic::Local(LocalLocatedMechanic {
                            location,
                            mechanic,
                        }),
                    });
                let mut outcome = Outcome::meta(project_id);
                outcome.created.mechanic(mechanic_id);
                Ok(outcome)
            }
            action @ (UniverseAction::AddRocketExport { .. }
            | UniverseAction::AddOrbitalDrop { .. }) => {
                let is_drop = matches!(&action, UniverseAction::AddOrbitalDrop { .. });
                let (UniverseAction::AddRocketExport { location, item }
                | UniverseAction::AddOrbitalDrop { location, item }) = action
                else {
                    unreachable!()
                };
                if item.id.is_empty() {
                    return Err(RuntimeError::InvalidValue("物品不能为空".to_string()));
                }
                if !matches!(location, Location::Planet(_)) {
                    return Err(RuntimeError::InvalidValue(
                        "轨道货运的地点必须是星球".to_string(),
                    ));
                }
                let mechanic_id = self.allocate_id();
                self.universe_mut(project_id, universe_id)?
                    .mechanics
                    .push(UniverseMechanicEntry {
                        id: mechanic_id,
                        enabled: true,
                        mechanic: if is_drop {
                            LocatedMechanic::OrbitalDrop(OrbitalCargoMechanic { location, item })
                        } else {
                            LocatedMechanic::RocketExport(OrbitalCargoMechanic { location, item })
                        },
                    });
                let mut outcome = Outcome::meta(project_id);
                outcome.created.mechanic(mechanic_id);
                Ok(outcome)
            }
            UniverseAction::RemoveMechanic { mechanic } => {
                let universe = self.universe_mut(project_id, universe_id)?;
                let index = universe
                    .mechanics
                    .iter()
                    .position(|entry| entry.id == mechanic)
                    .ok_or(RuntimeError::UniverseMechanicNotFound {
                        project: project_id,
                        universe: universe_id,
                        mechanic,
                    })?;
                universe.mechanics.remove(index);
                Ok(Outcome::meta(project_id))
            }
            UniverseAction::ReorderMechanic { mechanic, position } => {
                let universe = self.universe_mut(project_id, universe_id)?;
                let index = universe
                    .mechanics
                    .iter()
                    .position(|entry| entry.id == mechanic)
                    .ok_or(RuntimeError::UniverseMechanicNotFound {
                        project: project_id,
                        universe: universe_id,
                        mechanic,
                    })?;
                let changed = move_item(&mut universe.mechanics, index, position);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::SetMechanicEnabled { mechanic, enabled } => {
                let entry = self.universe_mechanic_mut(project_id, universe_id, mechanic)?;
                if enabled
                    && !entry.enabled
                    && let Some(store) = store
                {
                    crate::validate::check_located_profile_row(store, mechanic, &entry.mechanic)?;
                }
                let changed = replace(&mut entry.enabled, enabled);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::SetStrictSource { strict } => {
                let changed = replace(
                    &mut self.universe_mut(project_id, universe_id)?.strict_source,
                    strict,
                );
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::SetStrictSink { strict } => {
                let changed = replace(
                    &mut self.universe_mut(project_id, universe_id)?.strict_sink,
                    strict,
                );
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::SetMechanicLocation { mechanic, location } => {
                let entry = self.universe_mechanic_mut(project_id, universe_id, mechanic)?;
                if matches!(location, Location::Space)
                    && matches!(
                        entry.mechanic,
                        LocatedMechanic::RocketExport(_) | LocatedMechanic::OrbitalDrop(_)
                    )
                {
                    return Err(RuntimeError::InvalidValue(
                        "轨道货运的地点必须是星球".to_string(),
                    ));
                }
                let changed = match &mut entry.mechanic {
                    LocatedMechanic::Local(local) => replace(&mut local.location, location),
                    LocatedMechanic::RocketExport(transfer)
                    | LocatedMechanic::OrbitalDrop(transfer) => {
                        replace(&mut transfer.location, location)
                    }
                };
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::SetLocalMechanic {
                mechanic,
                mechanic_json,
            } => {
                let parsed: metatorio_core::Mechanic = serde_json::from_str(&mechanic_json)
                    .map_err(|error| RuntimeError::InvalidValue(error.to_string()))?;
                let entry = self.universe_mechanic_mut(project_id, universe_id, mechanic)?;
                let LocatedMechanic::Local(local) = &mut entry.mechanic else {
                    return Err(RuntimeError::InvalidValue(
                        "轨道货运不支持普通机制编辑".to_string(),
                    ));
                };
                if let Some(store) = store {
                    if entry.enabled {
                        crate::validate::configured_machine(store, mechanic, &parsed)?;
                    } else {
                        crate::validate::check_profile_row(store, mechanic, &parsed)?;
                    }
                }
                let changed = replace(&mut local.mechanic, parsed);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::Mechanic { mechanic, action } => self.edit_mechanic(
                project_id,
                AnalysisScope::Universe(universe_id),
                mechanic,
                action,
                store,
            ),
            UniverseAction::AddTarget { flow, amount } => {
                validate_finite("目标速率", amount)?;
                let target_id = self.allocate_id();
                self.universe_mut(project_id, universe_id)?
                    .targets
                    .push(LocatedTarget {
                        id: target_id,
                        flow,
                        amount,
                    });
                let mut outcome = Outcome::meta(project_id);
                outcome.created.target(target_id);
                Ok(outcome)
            }
            UniverseAction::RemoveTarget { target } => {
                let universe = self.universe_mut(project_id, universe_id)?;
                let index = universe
                    .targets
                    .iter()
                    .position(|candidate| candidate.id == target)
                    .ok_or(RuntimeError::UniverseTargetNotFound {
                        universe: universe_id,
                        target,
                    })?;
                universe.targets.remove(index);
                Ok(Outcome::meta(project_id))
            }
            UniverseAction::SetTargetFlow { target, flow } => {
                let universe = self.universe_mut(project_id, universe_id)?;
                let entry = universe
                    .targets
                    .iter_mut()
                    .find(|candidate| candidate.id == target)
                    .ok_or(RuntimeError::UniverseTargetNotFound {
                        universe: universe_id,
                        target,
                    })?;
                let changed = replace(&mut entry.flow, flow);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::SetTargetAmount { target, amount } => {
                validate_finite("目标速率", amount)?;
                let universe = self.universe_mut(project_id, universe_id)?;
                let entry = universe
                    .targets
                    .iter_mut()
                    .find(|candidate| candidate.id == target)
                    .ok_or(RuntimeError::UniverseTargetNotFound {
                        universe: universe_id,
                        target,
                    })?;
                let changed = replace(&mut entry.amount, amount);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::ReorderTarget { target, position } => {
                let universe = self.universe_mut(project_id, universe_id)?;
                let index = universe
                    .targets
                    .iter()
                    .position(|candidate| candidate.id == target)
                    .ok_or(RuntimeError::UniverseTargetNotFound {
                        universe: universe_id,
                        target,
                    })?;
                let changed = move_item(&mut universe.targets, index, position);
                Ok(Outcome::reorder_if(
                    changed,
                    project_id,
                    AnalysisScope::Universe(universe_id),
                ))
            }
            UniverseAction::ReorderTargetExpression {
                expression,
                position,
            } => {
                let universe = self.universe_mut(project_id, universe_id)?;
                let index = universe
                    .target_expressions
                    .iter()
                    .position(|e| e.id == expression)
                    .ok_or(RuntimeError::InvalidValue("目标表达式不存在".into()))?;
                let changed = move_item(&mut universe.target_expressions, index, position);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::ReorderTargetExpressionTerm {
                expression,
                term,
                position,
            } => {
                let entry = find_located_expression_mut(
                    &mut self
                        .universe_mut(project_id, universe_id)?
                        .target_expressions,
                    expression,
                )?;
                let index = entry
                    .terms
                    .iter()
                    .position(|e| e.id == term)
                    .ok_or(RuntimeError::InvalidValue("目标表达式项不存在".into()))?;
                let changed = move_item(&mut entry.terms, index, position);
                Ok(Outcome::reorder_if(
                    changed,
                    project_id,
                    AnalysisScope::Universe(universe_id),
                ))
            }
            UniverseAction::AddTargetExpression => {
                let expression_id = self.allocate_id();
                self.universe_mut(project_id, universe_id)?
                    .target_expressions
                    .push(LocatedTargetExpression {
                        id: expression_id,
                        constant: 1.0,
                        terms: Vec::new(),
                    });
                let mut outcome = Outcome::meta(project_id);
                outcome.created.expression(expression_id);
                Ok(outcome)
            }
            UniverseAction::RemoveTargetExpression { expression } => {
                let universe = self.universe_mut(project_id, universe_id)?;
                let index = universe
                    .target_expressions
                    .iter()
                    .position(|candidate| candidate.id == expression)
                    .ok_or(RuntimeError::InvalidValue("目标表达式不存在".to_string()))?;
                universe.target_expressions.remove(index);
                Ok(Outcome::meta(project_id))
            }
            UniverseAction::SetTargetExpressionConstant {
                expression,
                constant,
            } => {
                validate_finite("目标表达式常数", constant)?;
                let universe = self.universe_mut(project_id, universe_id)?;
                let entry =
                    find_located_expression_mut(&mut universe.target_expressions, expression)?;
                let changed = replace(&mut entry.constant, constant);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::AddTargetExpressionTerm { expression, flow } => {
                let term_id = self.allocate_id();
                let universe = self.universe_mut(project_id, universe_id)?;
                let entry =
                    find_located_expression_mut(&mut universe.target_expressions, expression)?;
                entry.terms.push(LocatedTargetTerm {
                    id: term_id,
                    flow,
                    coefficient: 1.0,
                });
                let mut outcome = Outcome::meta(project_id);
                outcome.created.term(term_id);
                Ok(outcome)
            }
            UniverseAction::RemoveTargetExpressionTerm { expression, term } => {
                let universe = self.universe_mut(project_id, universe_id)?;
                let entry =
                    find_located_expression_mut(&mut universe.target_expressions, expression)?;
                let index = entry
                    .terms
                    .iter()
                    .position(|candidate| candidate.id == term)
                    .ok_or(RuntimeError::InvalidValue("目标表达式项不存在".to_string()))?;
                entry.terms.remove(index);
                Ok(Outcome::meta(project_id))
            }
            UniverseAction::SetTargetExpressionTermFlow {
                expression,
                term,
                flow,
            } => {
                let universe = self.universe_mut(project_id, universe_id)?;
                let term = find_located_term_mut(universe, expression, term)?;
                let changed = replace(&mut term.flow, flow);
                Ok(Outcome::meta_if(changed, project_id))
            }
            UniverseAction::SetTargetExpressionTermCoefficient {
                expression,
                term,
                coefficient,
            } => {
                validate_finite("目标项系数", coefficient)?;
                let universe = self.universe_mut(project_id, universe_id)?;
                let term = find_located_term_mut(universe, expression, term)?;
                let changed = replace(&mut term.coefficient, coefficient);
                Ok(Outcome::meta_if(changed, project_id))
            }
        }?;
        if outcome.changed && recompute {
            outcome.universe = Some(universe_id);
        }
        Ok(outcome)
    }

    fn apply_factory(
        &mut self,
        project_id: ProjectId,
        factory_id: FactoryId,
        action: FactoryAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        self.factory(project_id, factory_id)?;

        match action {
            FactoryAction::SetBudgets {
                budgets,
                expected,
                plan,
            } => {
                crate::analysis::Budget::validate_edit(
                    &self.factory(project_id, factory_id)?.budgets,
                    expected.as_deref(),
                    &budgets,
                    false,
                )?;
                let applied = plan
                    .map(|rows| self.install_factory_plan(project_id, factory_id, rows, store))
                    .transpose()?
                    .unwrap_or_default();
                let budgets_changed = replace(
                    &mut self.factory_mut(project_id, factory_id)?.budgets,
                    budgets,
                );
                let mut outcome = Outcome::solve_factory_if(
                    budgets_changed || applied.changed,
                    project_id,
                    factory_id,
                );
                outcome.created.mechanics = applied.created;
                Ok(outcome)
            }
            FactoryAction::SetName { name } => {
                let changed = replace(
                    &mut self.factory_mut(project_id, factory_id)?.name,
                    non_empty(name, "Unnamed factory"),
                );
                // 改名是纯元数据：只落盘，不必重解。
                Ok(Outcome::meta_if(changed, project_id))
            }
            FactoryAction::SetStrictSource { strict } => {
                let changed = replace(
                    &mut self.factory_mut(project_id, factory_id)?.strict_source,
                    strict,
                );
                Ok(Outcome::solve_factory_if(changed, project_id, factory_id))
            }
            FactoryAction::SetStrictSink { strict } => {
                let changed = replace(
                    &mut self.factory_mut(project_id, factory_id)?.strict_sink,
                    strict,
                );
                Ok(Outcome::solve_factory_if(changed, project_id, factory_id))
            }
            FactoryAction::Context(action) => {
                let changed = apply_factory_context(
                    &mut self.factory_mut(project_id, factory_id)?.settings,
                    action,
                )?;
                Ok(Outcome::solve_factory_if(changed, project_id, factory_id))
            }
            FactoryAction::Target(action) => self.apply_target(project_id, factory_id, action),
            FactoryAction::TargetExpression(action) => {
                self.apply_target_expression(project_id, factory_id, action)
            }
            FactoryAction::ExternalInput(action) => {
                self.apply_external_input(project_id, factory_id, action)
            }
            FactoryAction::MechanicList(action) => {
                self.apply_mechanic_list(project_id, factory_id, action, store)
            }
            FactoryAction::Mechanic { mechanic, action } => self.edit_mechanic(
                project_id,
                AnalysisScope::Factory(factory_id),
                mechanic,
                action,
                store,
            ),
            FactoryAction::Flow(action) => match action {
                FlowAction::AddToTarget { flow, amount } => {
                    let target = FlowTarget {
                        id: self.allocate_id(),
                        flow,
                        amount,
                    };
                    let target_id = target.id;
                    self.factory_mut(project_id, factory_id)?
                        .targets
                        .push(target);
                    let mut outcome = Outcome::solve_factory(project_id, factory_id);
                    outcome.created.target(target_id);
                    Ok(outcome)
                }
                FlowAction::AddToExternalInput { flow, penalty } => self.apply_external_input(
                    project_id,
                    factory_id,
                    ExternalInputAction::Add {
                        input: ExternalInput {
                            flow,
                            penalty,
                            ..Default::default()
                        },
                    },
                ),
                FlowAction::RequestSuggestions { flow, amount } => {
                    Ok(Outcome::command(RuntimeCommand::RequestSuggestions {
                        project: project_id,
                        factory: factory_id,
                        flow,
                        amount,
                    }))
                }
            },
            FactoryAction::Cleanup(action) => Ok(Outcome::command(RuntimeCommand::Cleanup {
                project: project_id,
                factory: factory_id,
                action,
            })),
            FactoryAction::Solve(action) => match action {
                SolveAction::Recompute => Ok(Outcome::command(RuntimeCommand::Recompute {
                    project: project_id,
                    factory: factory_id,
                })),
                SolveAction::AutoPlan => Ok(Outcome::command(RuntimeCommand::AutoPlan {
                    project: project_id,
                    factory: factory_id,
                })),
            },
        }
    }

    fn apply_target(
        &mut self,
        project_id: ProjectId,
        factory_id: FactoryId,
        action: TargetAction,
    ) -> Result<Outcome, RuntimeError> {
        if let TargetAction::Add { mut target } = action {
            if target.id.0 != 0 {
                ensure_unique_target(self.factory(project_id, factory_id)?, target.id)?;
            }
            self.assign_edit_ids(once(&mut target.id.0));
            let factory = self.factory_mut(project_id, factory_id)?;
            let target_id = target.id;
            factory.targets.push(target);
            let mut outcome = Outcome::solve_factory(project_id, factory_id);
            outcome.created.target(target_id);
            return Ok(outcome);
        }

        let factory = self.factory_mut(project_id, factory_id)?;
        let changed = match action {
            TargetAction::Add { .. } => unreachable!("handled above"),
            TargetAction::Remove { target } => remove_by_id(&mut factory.targets, target)?,
            TargetAction::SetFlow { target, flow } => replace(
                &mut find_target_mut(&mut factory.targets, target)?.flow,
                flow,
            ),
            TargetAction::SetAmount { target, amount } => {
                validate_finite("目标速率", amount)?;
                replace(
                    &mut find_target_mut(&mut factory.targets, target)?.amount,
                    amount,
                )
            }
            TargetAction::Reorder { target, position } => {
                let index = index_by_id(&factory.targets, target)?;
                let changed = move_item(&mut factory.targets, index, position);
                return Ok(Outcome::reorder_if(
                    changed,
                    project_id,
                    AnalysisScope::Factory(factory_id),
                ));
            }
        };
        Ok(Outcome::solve_factory_if(changed, project_id, factory_id))
    }

    fn apply_target_expression(
        &mut self,
        project_id: ProjectId,
        factory_id: FactoryId,
        action: TargetExpressionAction,
    ) -> Result<Outcome, RuntimeError> {
        if let TargetExpressionAction::Add { mut expression } = action {
            if expression.id.0 != 0 {
                ensure_unique_expression(self.factory(project_id, factory_id)?, expression.id)?;
            }
            self.assign_edit_ids(
                once(&mut expression.id.0)
                    .chain(expression.terms.iter_mut().map(|term| &mut term.id.0)),
            );
            let factory = self.factory_mut(project_id, factory_id)?;
            let mut outcome = Outcome::solve_factory(project_id, factory_id);
            outcome.created.expression(expression.id);
            for term in &expression.terms {
                outcome.created.term(term.id);
            }
            factory.target_expressions.push(expression);
            return Ok(outcome);
        }

        if let TargetExpressionAction::AddTerm {
            expression,
            mut term,
        } = action
        {
            let factory = self.factory(project_id, factory_id)?;
            let index = factory
                .target_expressions
                .iter()
                .position(|item| item.id == expression)
                .ok_or(RuntimeError::TargetExpressionNotFound(expression))?;
            if term.id.0 != 0
                && factory.target_expressions[index]
                    .terms
                    .iter()
                    .any(|t| t.id == term.id)
            {
                return Err(RuntimeError::DuplicateId("目标项"));
            }
            self.assign_edit_ids(once(&mut term.id.0));
            let mut outcome = Outcome::solve_factory(project_id, factory_id);
            outcome.created.term(term.id);
            let factory = self.factory_mut(project_id, factory_id)?;
            factory.target_expressions[index].terms.push(term);
            return Ok(outcome);
        }
        let factory = self.factory_mut(project_id, factory_id)?;
        let meta_only = matches!(action, TargetExpressionAction::Reorder { .. });
        let changed = match action {
            TargetExpressionAction::Add { .. } | TargetExpressionAction::AddTerm { .. } => {
                unreachable!("handled above")
            }
            TargetExpressionAction::Remove { expression } => {
                remove_by_id(&mut factory.target_expressions, expression)?
            }
            TargetExpressionAction::SetConstant {
                expression,
                constant,
            } => {
                validate_finite("目标表达式常数", constant)?;
                replace(
                    &mut find_expression_mut(&mut factory.target_expressions, expression)?.constant,
                    constant,
                )
            }
            TargetExpressionAction::RemoveTerm { expression, term } => {
                let expression = find_expression_mut(&mut factory.target_expressions, expression)?;
                remove_by_id(&mut expression.terms, term)?
            }
            TargetExpressionAction::SetTermFlow {
                expression,
                term,
                flow,
            } => replace(&mut find_term_mut(factory, expression, term)?.flow, flow),
            TargetExpressionAction::SetTermCoefficient {
                expression,
                term,
                coefficient,
            } => {
                validate_finite("目标项系数", coefficient)?;
                replace(
                    &mut find_term_mut(factory, expression, term)?.coefficient,
                    coefficient,
                )
            }
            TargetExpressionAction::Reorder {
                expression,
                position,
            } => {
                let index = index_by_id(&factory.target_expressions, expression)?;
                move_item(&mut factory.target_expressions, index, position)
            }
            TargetExpressionAction::ReorderTerm {
                expression,
                term,
                position,
            } => {
                let expression = find_expression_mut(&mut factory.target_expressions, expression)?;
                let index = index_by_id(&expression.terms, term)?;
                let changed = move_item(&mut expression.terms, index, position);
                return Ok(Outcome::reorder_if(
                    changed,
                    project_id,
                    AnalysisScope::Factory(factory_id),
                ));
            }
        };
        Ok(if meta_only {
            Outcome::meta_if(changed, project_id)
        } else {
            Outcome::solve_factory_if(changed, project_id, factory_id)
        })
    }

    fn apply_external_input(
        &mut self,
        project_id: ProjectId,
        factory_id: FactoryId,
        action: ExternalInputAction,
    ) -> Result<Outcome, RuntimeError> {
        if let ExternalInputAction::SetPrices { prices } = action {
            let rows = &self.factory(project_id, factory_id)?.external_inputs;
            let mut edited = crate::supply::set_prices(rows, prices)?;
            if rows == &edited {
                return Ok(Outcome::none());
            }
            let mut outcome = Outcome::solve_factory(project_id, factory_id);
            for row in &mut edited[rows.len()..] {
                row.id = self.allocate_id();
                outcome.created.external_input(row.id);
            }
            self.factory_mut(project_id, factory_id)?.external_inputs = edited;
            return Ok(outcome);
        }
        if let ExternalInputAction::Add { mut input } = action {
            validate_non_negative("外部输入惩罚系数", input.penalty)?;
            let rows = &self.factory(project_id, factory_id)?.external_inputs;
            if let Some(row) = crate::supply::find(rows, &input.flow) {
                return Ok(Outcome::existing_input(row.id, row.penalty));
            }
            if input.id.0 != 0 {
                ensure_unique_external(self.factory(project_id, factory_id)?, input.id)?;
            }
            self.assign_edit_ids(once(&mut input.id.0));
            let factory = self.factory_mut(project_id, factory_id)?;
            let input_id = input.id;
            factory.external_inputs.push(input);
            let mut outcome = Outcome::solve_factory(project_id, factory_id);
            outcome.created.external_input(input_id);
            return Ok(outcome);
        }

        let factory = self.factory_mut(project_id, factory_id)?;
        // 外部输入按 flow 存进 map，顺序不影响 LP：只落盘。
        let meta_only = matches!(action, ExternalInputAction::Reorder { .. });
        let changed = match action {
            ExternalInputAction::Add { .. } | ExternalInputAction::SetPrices { .. } => {
                unreachable!("handled above")
            }
            ExternalInputAction::Remove { input } => {
                remove_by_id(&mut factory.external_inputs, input)?
            }
            ExternalInputAction::SetFlow { input, flow } => {
                crate::supply::check_move(&factory.external_inputs, input, &flow)?;
                replace(
                    &mut find_external_mut(&mut factory.external_inputs, input)?.flow,
                    flow,
                )
            }
            ExternalInputAction::SetPenalty { input, penalty } => {
                validate_non_negative("外部输入惩罚系数", penalty)?;
                replace(
                    &mut find_external_mut(&mut factory.external_inputs, input)?.penalty,
                    penalty,
                )
            }
            ExternalInputAction::Reorder { input, position } => {
                let index = index_by_id(&factory.external_inputs, input)?;
                move_item(&mut factory.external_inputs, index, position)
            }
            ExternalInputAction::ReplaceFromLocation { location } => {
                return Ok(Outcome::command(RuntimeCommand::ReplaceExternalInputs {
                    project: project_id,
                    factory: factory_id,
                    location,
                }));
            }
        };
        Ok(if meta_only {
            Outcome::meta_if(changed, project_id)
        } else {
            Outcome::solve_factory_if(changed, project_id, factory_id)
        })
    }

    fn apply_mechanic_list(
        &mut self,
        project_id: ProjectId,
        factory_id: FactoryId,
        action: MechanicListAction,
        store: Option<&PrototypeStore>,
    ) -> Result<Outcome, RuntimeError> {
        match action {
            MechanicListAction::Add { kind } => {
                let id = self.allocate_id();
                let entry =
                    MechanicEntry::new(id, kind).ok_or(RuntimeError::UnsupportedMechanic)?;
                self.factory_mut(project_id, factory_id)?
                    .mechanics
                    .push(entry);
                let mut outcome = Outcome::solve_factory(project_id, factory_id);
                outcome.created.mechanic(id);
                Ok(outcome)
            }
            MechanicListAction::Remove { mechanic } => {
                let changed = remove_by_id(
                    &mut self.factory_mut(project_id, factory_id)?.mechanics,
                    mechanic,
                )?;
                Ok(Outcome::solve_factory_if(changed, project_id, factory_id))
            }
            MechanicListAction::Clone { mechanic } => {
                let mut clone = self
                    .factory(project_id, factory_id)?
                    .mechanics
                    .iter()
                    .find(|entry| entry.id == mechanic)
                    .cloned()
                    .ok_or(RuntimeError::MechanicNotFound {
                        project: project_id,
                        factory: factory_id,
                        mechanic,
                    })?;
                if clone.enabled
                    && let Some(store) = store
                {
                    crate::validate::check_profile_row(store, mechanic, &clone.mechanic)?;
                }
                clone.id = self.allocate_id();
                let clone_id = clone.id;
                let mechanics = &mut self.factory_mut(project_id, factory_id)?.mechanics;
                let index = index_by_id(mechanics, mechanic)?;
                mechanics.insert(index + 1, clone);
                let mut outcome = Outcome::solve_factory(project_id, factory_id);
                outcome.created.mechanic(clone_id);
                Ok(outcome)
            }
            MechanicListAction::Reorder { mechanic, position } => {
                let mechanics = &mut self.factory_mut(project_id, factory_id)?.mechanics;
                let index = index_by_id(mechanics, mechanic)?;
                let changed = move_item(mechanics, index, position);
                // 机制顺序不影响 LP（求解按 id 展开，顺序无意义）：只落盘。
                Ok(Outcome::meta_if(changed, project_id))
            }
            MechanicListAction::SetEnabled { mechanic, enabled } => {
                let row =
                    self.stage_row(project_id, AnalysisScope::Factory(factory_id), mechanic)?;
                let row::Row::Factory(_, entry) = row else {
                    unreachable!()
                };
                if enabled
                    && !entry.enabled
                    && let Some(store) = store
                {
                    crate::validate::check_profile_row(store, mechanic, &entry.mechanic)?;
                }
                let changed = replace(&mut entry.enabled, enabled);
                Ok(Outcome::solve_factory_if(changed, project_id, factory_id))
            }
        }
    }

    fn new_factory(
        &mut self,
        id: FactoryId,
        name: String,
        template: FactoryTemplate,
    ) -> FactoryDocument {
        let mut factory = FactoryDocument {
            id,
            name: non_empty(name, "Unnamed factory"),
            ..FactoryDocument::default()
        };
        // 人体工学：新工厂默认星球为 nauvis（起始行星），避免"无星球"导致
        // 求解时环境/隐式资源全部缺失。克隆工厂保留其原有星球，不在此重置。
        factory.settings.planet = Some("nauvis".to_string());
        if matches!(template, FactoryTemplate::DefaultMechanics) {
            for kind in MechanicKind::ALL {
                let mechanic_id = self.allocate_id();
                factory
                    .mechanics
                    .push(MechanicEntry::new(mechanic_id, kind).unwrap());
            }
        }
        factory
    }

    fn remove_project(&mut self, id: ProjectId) -> Result<(), RuntimeError> {
        let index = self
            .document
            .projects
            .iter()
            .position(|project| project.id == id)
            .ok_or(RuntimeError::ProjectNotFound(id))?;
        self.document.projects.remove(index);
        self.state.dirty_projects.remove(&id);
        Ok(())
    }

    fn project_mut(&mut self, id: ProjectId) -> Result<&mut ProjectDocument, RuntimeError> {
        self.document
            .projects
            .iter_mut()
            .find(|project| project.id == id)
            .ok_or(RuntimeError::ProjectNotFound(id))
    }

    fn factory_mut(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
    ) -> Result<&mut FactoryDocument, RuntimeError> {
        self.project_mut(project)?
            .factories
            .iter_mut()
            .find(|candidate| candidate.id == factory)
            .ok_or(RuntimeError::FactoryNotFound { project, factory })
    }

    fn universe_mut(
        &mut self,
        project: ProjectId,
        universe: crate::id::UniverseId,
    ) -> Result<&mut crate::document::UniverseDocument, RuntimeError> {
        self.project_mut(project)?
            .universes
            .iter_mut()
            .find(|candidate| candidate.id == universe)
            .ok_or(RuntimeError::UniverseNotFound { project, universe })
    }

    fn universe_mechanic_mut(
        &mut self,
        project: ProjectId,
        universe: crate::id::UniverseId,
        mechanic: MechanicId,
    ) -> Result<&mut crate::document::UniverseMechanicEntry, RuntimeError> {
        let row = self.stage_row(project, AnalysisScope::Universe(universe), mechanic)?;
        let row::Row::Universe(_, entry) = row else {
            unreachable!()
        };
        Ok(entry)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DispatchResult {
    /// Add encountered this resource in the current scope. Its price was not changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub existing_external_input: Option<ExistingExternalInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub universe_solve: Option<crate::universe::UniverseSolveResult>,
    pub revision: u64,
    pub changed: bool,
    pub commands: Vec<RuntimeCommand>,
    /// 本次 dispatch 新建的对象 id（按创建顺序）。
    ///
    /// 供调用方（尤其 MCP agent）免去「创建后再读一遍文档」的往返。
    pub created: CreatedIds,
    /// 撤销/重做可用性；撤销/重做时还带受影响对象的聚焦提示。
    pub history: HistoryStatus,
}

/// 撤销/重做可用性（随每次 DispatchResult 回传）。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct HistoryStatus {
    pub can_undo: bool,
    pub can_redo: bool,
    /// 下一步撤销/重做的动作标签（供菜单/工具提示显示）。
    pub undo_label: Option<String>,
    pub redo_label: Option<String>,
    /// 本次若是撤销/重做，受影响的对象（供前端聚焦）；其余为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<HistoryFocus>,
}

/// 撤销/重做后前端应聚焦的对象。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryFocus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub universe: Option<crate::UniverseId>,
    pub project: Option<ProjectId>,
    pub factory: Option<FactoryId>,
}

/// 从两份相邻文档推断「这一步改了谁」，供撤销/重做后前端聚焦。
fn focus_between(before: &AppDocument, after: &AppDocument) -> HistoryFocus {
    for project in &after.projects {
        let previous = before.projects.iter().find(|p| p.id == project.id);
        if previous == Some(project) {
            continue;
        }
        let changed_universes: Vec<_> = project
            .universes
            .iter()
            .filter(|u| {
                previous.is_none_or(|p| p.universes.iter().find(|old| old.id == u.id) != Some(u))
            })
            .collect();
        if changed_universes.len() == 1 {
            return HistoryFocus {
                project: Some(project.id),
                factory: None,
                universe: Some(changed_universes[0].id),
            };
        }
        let factory = match previous {
            Some(previous) => {
                let changed: Vec<FactoryId> = project
                    .factories
                    .iter()
                    .filter(|f| previous.factories.iter().find(|p| p.id == f.id) != Some(f))
                    .map(|f| f.id)
                    .collect();
                if changed.len() == 1 {
                    Some(changed[0])
                } else {
                    None
                }
            }
            None => None,
        };
        return HistoryFocus {
            universe: None,
            project: Some(project.id),
            factory,
        };
    }
    // after 里没有「新增/变化」的项目：这步是「删除/关闭项目」。返回被删项目
    // 的 id——撤销把它恢复后前端即可聚焦；重做时它已不存在，前端会回退到首项目。
    for project in &before.projects {
        if !after.projects.iter().any(|p| p.id == project.id) {
            return HistoryFocus {
                universe: None,
                project: Some(project.id),
                factory: None,
            };
        }
    }
    HistoryFocus {
        universe: None,
        project: None,
        factory: None,
    }
}

/// 一步编辑的动作标签（供撤销/重做菜单显示）。
fn message_label(message: &AppMessage) -> &'static str {
    match message {
        AppMessage::Application(action) => match action {
            ApplicationAction::NewProject { .. } => "新建项目",
            ApplicationAction::OpenProject { .. } => "打开项目",
            ApplicationAction::CloseProject { .. } => "关闭项目",
            ApplicationAction::DeleteProject { .. } => "删除项目",
            ApplicationAction::ReorderProject { .. } => "重排项目",
            _ => "应用操作",
        },
        AppMessage::DisableIncompatible { .. } => "禁用不兼容设备",
        AppMessage::Settings { .. } => "工厂设置",
        AppMessage::Project { action, .. } => match action {
            ProjectAction::SetName { .. } => "重命名项目",
            ProjectAction::AddFactory { .. } => "新建工厂",
            ProjectAction::CloneFactory { .. } => "克隆工厂",
            ProjectAction::RemoveFactory { .. } => "删除工厂",
            ProjectAction::ReorderFactory { .. } => "重排工厂",
            ProjectAction::Planning(_) => "规划偏好",
            _ => "项目设置",
        },
        AppMessage::Factory {
            action: FactoryAction::SetBudgets { .. },
            ..
        }
        | AppMessage::Universe {
            action: crate::message::UniverseAction::SetBudgets { .. },
            ..
        } => "应用工厂预算与前沿方案",
        AppMessage::Factory { .. } => "工厂操作",
        AppMessage::Universe { action, .. } => match action {
            crate::message::UniverseAction::AddLocalMechanic { .. } => "添加宇宙机制",
            crate::message::UniverseAction::AddRocketExport { .. } => "添加火箭发运",
            crate::message::UniverseAction::AddOrbitalDrop { .. } => "添加轨道投送",
            _ => "宇宙工厂操作",
        },
        AppMessage::History(_) => "撤销/重做",
    }
}

/// 一次 dispatch 新建的对象 id。空表示没有新建任何对象。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CreatedIds {
    pub projects: Vec<ProjectId>,
    pub factories: Vec<FactoryId>,
    pub universes: Vec<crate::id::UniverseId>,
    pub mechanics: Vec<MechanicId>,
    pub targets: Vec<TargetId>,
    pub target_expressions: Vec<TargetExpressionId>,
    pub target_terms: Vec<TargetTermId>,
    pub external_inputs: Vec<ExternalInputId>,
}

impl CreatedIds {
    pub fn is_empty(&self) -> bool {
        self.projects.is_empty()
            && self.factories.is_empty()
            && self.universes.is_empty()
            && self.mechanics.is_empty()
            && self.targets.is_empty()
            && self.target_expressions.is_empty()
            && self.target_terms.is_empty()
            && self.external_inputs.is_empty()
    }

    fn project(&mut self, id: ProjectId) {
        self.projects.push(id);
    }

    fn factory(&mut self, id: FactoryId) {
        self.factories.push(id);
    }

    fn universe(&mut self, id: crate::id::UniverseId) {
        self.universes.push(id);
    }

    fn mechanic(&mut self, id: MechanicId) {
        self.mechanics.push(id);
    }

    fn target(&mut self, id: TargetId) {
        self.targets.push(id);
    }

    fn expression(&mut self, id: TargetExpressionId) {
        self.target_expressions.push(id);
    }

    fn term(&mut self, id: TargetTermId) {
        self.target_terms.push(id);
    }

    fn external_input(&mut self, id: ExternalInputId) {
        self.external_inputs.push(id);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    Diagnostic(Box<crate::Diagnostic>),
    ProjectNotFound(ProjectId),
    FactoryNotFound {
        project: ProjectId,
        factory: FactoryId,
    },
    UniverseNotFound {
        project: ProjectId,
        universe: crate::id::UniverseId,
    },
    UniverseMechanicNotFound {
        project: ProjectId,
        universe: crate::id::UniverseId,
        mechanic: MechanicId,
    },
    UniverseTargetNotFound {
        universe: crate::id::UniverseId,
        target: TargetId,
    },
    MechanicNotFound {
        project: ProjectId,
        factory: FactoryId,
        mechanic: MechanicId,
    },
    TargetNotFound(TargetId),
    TargetExpressionNotFound(TargetExpressionId),
    TargetTermNotFound(TargetTermId),
    ExternalInputNotFound(ExternalInputId),
    DuplicateId(&'static str),
    UnsupportedMechanic,
    InvalidOperation(&'static str),
    InvalidValue(String),
    DataNotLoaded,
    DataLoad(String),
    ContextNotFound(String),
    Io(String),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Diagnostic(diagnostic) => fmt::Display::fmt(diagnostic, f),
            Self::ProjectNotFound(id) => write!(f, "找不到项目 {}", id.0),
            Self::FactoryNotFound { project, factory } => {
                write!(f, "项目 {} 里找不到工厂 {}", project.0, factory.0)
            }
            Self::UniverseNotFound { project, universe } => {
                write!(f, "项目 {} 里找不到宇宙工厂 {}", project.0, universe.0)
            }
            Self::UniverseMechanicNotFound {
                project,
                universe,
                mechanic,
            } => write!(
                f,
                "项目 {} 的宇宙工厂 {} 里找不到机制 {}",
                project.0, universe.0, mechanic.0
            ),
            Self::UniverseTargetNotFound { universe, target } => {
                write!(f, "宇宙工厂 {} 里找不到目标 {}", universe.0, target.0)
            }
            Self::MechanicNotFound {
                project,
                factory,
                mechanic,
            } => write!(
                f,
                "项目 {} 的工厂 {} 里找不到机制 {}",
                project.0, factory.0, mechanic.0
            ),
            Self::TargetNotFound(id) => write!(f, "找不到目标 {}", id.0),
            Self::TargetExpressionNotFound(id) => {
                write!(f, "找不到目标表达式 {}", id.0)
            }
            Self::TargetTermNotFound(id) => write!(f, "找不到目标项 {}", id.0),
            Self::ExternalInputNotFound(id) => write!(f, "找不到外部输入 {}", id.0),
            Self::DuplicateId(kind) => write!(f, "重复的{kind} id"),
            Self::UnsupportedMechanic => f.write_str("不支持的机制种类"),
            Self::InvalidOperation(message) => f.write_str(message),
            Self::InvalidValue(message) => f.write_str(message),
            Self::DataNotLoaded => f.write_str("游戏数据尚未载入"),
            Self::DataLoad(message) => write!(f, "游戏数据载入失败：{message}"),
            Self::ContextNotFound(id) => write!(f, "游戏上下文 {id} 未载入"),
            Self::Io(message) => write!(f, "I/O 错误：{message}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ExistingExternalInput {
    pub id: ExternalInputId,
    pub penalty: f64,
}

#[derive(Debug, Default)]
struct Outcome {
    existing_external_input: Option<ExistingExternalInput>,
    changed: bool,
    project: Option<ProjectId>,
    factory: Option<FactoryId>,
    universe: Option<crate::UniverseId>,
    reordered: Option<AnalysisScope>,
    removed_scope: bool,
    recompute_all: bool,
    commands: Vec<RuntimeCommand>,
    /// 本次新建的对象 id（随 [`DispatchResult`] 回传）。
    created: CreatedIds,
}

/// 变更分类（决定 `finish` 追加哪些副作用命令）：
///
/// - [`Outcome::meta`] —— 文档变了但**不影响求解**（改名/排序等元数据）：
///   只落盘，不追加 `Recompute`。
/// - [`Outcome::solve_factory`] —— 影响该工厂的求解：落盘 + 重解该工厂。
/// - [`Outcome::solve_all`] —— 影响项目内所有工厂（可达性/产能/上下文等）：
///   落盘 + 重解全部工厂。
///
/// 构造器命名即意图：写 `meta` 就是声明"这里不需要求解"。
impl Outcome {
    fn existing_input(id: ExternalInputId, penalty: f64) -> Self {
        Self {
            existing_external_input: Some(ExistingExternalInput { id, penalty }),
            ..Self::default()
        }
    }

    fn none() -> Self {
        Self::default()
    }

    /// 元数据变更（仅落盘，不触发求解）。
    fn meta(project: ProjectId) -> Self {
        Self {
            changed: true,
            project: Some(project),
            ..Self::default()
        }
    }

    /// 元数据变更，但没有可归属的项目（如删除项目）。
    fn meta_without_project() -> Self {
        Self {
            changed: true,
            ..Self::default()
        }
    }

    fn solve_factory(project: ProjectId, factory: FactoryId) -> Self {
        Self {
            changed: true,
            project: Some(project),
            factory: Some(factory),
            ..Self::default()
        }
    }

    fn solve_factory_if(changed: bool, project: ProjectId, factory: FactoryId) -> Self {
        if changed {
            Self::solve_factory(project, factory)
        } else {
            Self::none()
        }
    }

    fn solve_all(project: ProjectId) -> Self {
        Self {
            changed: true,
            project: Some(project),
            recompute_all: true,
            ..Self::default()
        }
    }

    fn solve_all_if(changed: bool, project: ProjectId) -> Self {
        if changed {
            Self::solve_all(project)
        } else {
            Self::none()
        }
    }

    fn meta_if(changed: bool, project: ProjectId) -> Self {
        if changed {
            Self::meta(project)
        } else {
            Self::none()
        }
    }

    /// 重排后同一流的累计目标或表达式系数可能改变。由发布时的求解版本决定是否重解。
    fn reorder_if(changed: bool, project: ProjectId, scope: AnalysisScope) -> Self {
        Self {
            reordered: Some(scope),
            ..Self::meta_if(changed, project)
        }
    }

    fn command(command: RuntimeCommand) -> Self {
        Self {
            commands: vec![command],
            ..Self::default()
        }
    }

    fn commands(commands: Vec<RuntimeCommand>) -> Self {
        Self {
            commands,
            ..Self::default()
        }
    }
}

fn apply_factory_context(
    settings: &mut crate::document::FactorySettings,
    action: FactoryContextAction,
) -> Result<bool, RuntimeError> {
    Ok(match action {
        FactoryContextAction::SetPlanet { planet } => replace(&mut settings.planet, planet),
        FactoryContextAction::SetSurface { surface } => replace(&mut settings.surface, surface),
        FactoryContextAction::SetDebug { enabled } => replace(&mut settings.debug, enabled),
    })
}

/// 普通工厂与宇宙工厂编辑需保持一致的兼容性修复与插件槽位钳制判定。
fn mechanic_repair_needs(action: &MechanicAction) -> (bool, bool) {
    (
        matches!(
            action,
            MechanicAction::Recipe(
                RecipeMechanicAction::SetRecipe { .. } | RecipeMechanicAction::SetMachine { .. }
            ) | MechanicAction::Mining(MiningMechanicAction::SetResource { .. })
        ),
        matches!(
            action,
            MechanicAction::Recipe(RecipeMechanicAction::SetMachine { .. })
                | MechanicAction::Mining(MiningMechanicAction::SetMachine { .. })
        ),
    )
}

/// Current and legacy actions resolve the same slots, after the legacy
/// action has matched the row type. An offline edit still checks heat limits.
fn set_temperature(
    row: &mut Mechanic,
    store: Option<&PrototypeStore>,
    edit: TemperatureEdit,
) -> Result<bool, RuntimeError> {
    let fields = row.temperature_fields_mut(store);
    let (field, value, reason) = match edit {
        TemperatureEdit::Input(t) => (fields.input, t, "该机制不支持输入温度"),
        TemperatureEdit::Output(t) => (fields.output, t, "该机制不支持自定义输出温度"),
        TemperatureEdit::Fuel(t) => (fields.fuel, t, "设备需要匹配的显热流体燃料"),
        TemperatureEdit::Heat(t) => {
            let (field, floor) = fields
                .heat
                .ok_or(RuntimeError::InvalidOperation("该机制不使用热网供热"))?;
            crate::validate::validate_heat_temperature(t, floor)?;
            return Ok(replace(field, t));
        }
    };
    Ok(replace(
        field.ok_or(RuntimeError::InvalidOperation(reason))?,
        value,
    ))
}

/// 普通工厂与宇宙工厂的本地机制共享此入口。能力从当前文档解析，
/// 不信任前端缓存的机制种类或原型详情。
fn apply_mechanic_action(
    id: MechanicId,
    row: &mut Mechanic,
    action: MechanicAction,
    store: Option<&PrototypeStore>,
) -> Result<bool, RuntimeError> {
    let set_fuel = |row: &mut Mechanic, fuel: Option<Fuel>| {
        if let (Some(store), Some(value)) = (store, fuel.as_ref()) {
            crate::validate::burner_choice(store, id, row, value)?;
        }
        let slot = row
            .components_mut()
            .fuel
            .ok_or(RuntimeError::InvalidOperation("该机制没有燃料选项"))?;
        Ok(replace(slot, fuel))
    };
    let legacy_fuel = |row: &mut Mechanic, t| {
        // Older clients sent this for solid and automatic fuel too.
        if !matches!(row.references().fuel, Some(Fuel::Fluid { .. })) {
            return Ok(false);
        }
        set_temperature(row, store, TemperatureEdit::Fuel(t))
    };
    let modules = |row: &mut Mechanic, action| {
        let fields = row.components_mut();
        let (Some(machine), Some(config)) = (fields.machine, fields.modules) else {
            return Err(RuntimeError::InvalidOperation("该机制没有插件配置"));
        };
        let site = match fields.recipe {
            Some(recipe) => ModuleSite::Recipe(machine, recipe),
            None => ModuleSite::Mining(machine),
        };
        apply_module_action(config, action, store, site)
    };
    match (action, &mut *row) {
        (MechanicAction::SetTemperature(edit), _) => set_temperature(row, store, edit),
        (MechanicAction::Recipe(action), Mechanic::Recipe(mechanic)) => match action {
            RecipeMechanicAction::SetRecipe { recipe } => Ok(replace(&mut mechanic.recipe, recipe)),
            RecipeMechanicAction::SetMachine { machine } => {
                Ok(replace(&mut mechanic.machine, machine))
            }
            RecipeMechanicAction::SetFuel { fuel } => set_fuel(row, fuel),
            RecipeMechanicAction::SetFuelTemperature { temperature } => {
                legacy_fuel(row, temperature)
            }
            RecipeMechanicAction::Module(action) => modules(row, action),
        },
        (MechanicAction::VirtualScience(action), Mechanic::VirtualScience(mechanic)) => {
            match action {
                ItemFuelMechanicAction::SetItem { item } => Ok(replace(&mut mechanic.item, item)),
            }
        }
        (MechanicAction::Mining(action), Mechanic::Mining(mechanic)) => match action {
            MiningMechanicAction::SetResource { resource } => {
                Ok(replace(&mut mechanic.resource, resource))
            }
            MiningMechanicAction::SetMachine { machine } => {
                Ok(replace(&mut mechanic.machine, machine))
            }
            MiningMechanicAction::SetFuel { fuel } => set_fuel(row, fuel),
            MiningMechanicAction::SetFuelTemperature { temperature } => {
                legacy_fuel(row, temperature)
            }
            MiningMechanicAction::Module(action) => modules(row, action),
        },
        (MechanicAction::Spoil(action), Mechanic::Spoil(mechanic)) => match action {
            SpoilMechanicAction::SetItem { item } => Ok(replace(&mut mechanic.item, item)),
        },
        (MechanicAction::Plant(action), Mechanic::Plant(mechanic)) => match action {
            PlantMechanicAction::SetSeed { seed } => Ok(replace(&mut mechanic.seed, seed)),
        },
        (MechanicAction::ItemFuel(action), Mechanic::ItemFuel(mechanic)) => match action {
            ItemFuelMechanicAction::SetItem { item } => Ok(replace(&mut mechanic.item, item)),
        },
        (MechanicAction::ItemLaunch(action), Mechanic::ItemLaunch(mechanic)) => match action {
            ItemLaunchMechanicAction::SetItem { item } => Ok(replace(&mut mechanic.item, item)),
            ItemLaunchMechanicAction::SetWeightMode { weight_mode } => {
                Ok(replace(&mut mechanic.weight_mode, weight_mode))
            }
        },
        (MechanicAction::Generator(action), Mechanic::Generator(mechanic)) => {
            let burns_items = |id: &str| {
                store.and_then(|s| s.entity(id)).is_some_and(|r| {
                    r.component::<metatorio_data::BurnerGeneratorComponent>()
                        .is_some()
                })
            };
            match action {
                GeneratorMechanicAction::SetGenerator { generator } => {
                    let mut changed = replace(&mut mechanic.generator, generator);
                    if burns_items(&mechanic.generator.id) {
                        // Clear the previous inlet in the same undoable edit.
                        changed |= replace(&mut mechanic.fluid, String::new());
                        changed |= replace(&mut mechanic.temperature, None);
                    }
                    Ok(changed)
                }
                GeneratorMechanicAction::SetFluid { .. } if burns_items(&mechanic.generator.id) => {
                    Err(RuntimeError::InvalidOperation(
                        "固体燃料发电机没有流体入口，不能编辑流体或温度",
                    ))
                }
                GeneratorMechanicAction::SetFluid { fluid } => {
                    Ok(replace(&mut mechanic.fluid, fluid))
                }
                GeneratorMechanicAction::SetTemperature { temperature } => {
                    set_temperature(row, store, TemperatureEdit::Input(temperature))
                }
            }
        }
        (MechanicAction::Boiler(action), Mechanic::Boiler(mechanic)) => match action {
            BoilerMechanicAction::SetBoiler { boiler } => {
                if mechanic.boiler.id != boiler.id {
                    mechanic.heat_temperature = None;
                }
                Ok(replace(&mut mechanic.boiler, boiler))
            }
            BoilerMechanicAction::SetFluid { fluid } => Ok(replace(&mut mechanic.fluid, fluid)),
            BoilerMechanicAction::SetTemperature { temperature } => {
                set_temperature(row, store, TemperatureEdit::Input(temperature))
            }
            BoilerMechanicAction::SetOutputTemperature { temperature } => {
                set_temperature(row, store, TemperatureEdit::Output(temperature))
            }
            BoilerMechanicAction::SetHeatTemperature { temperature } => {
                set_temperature(row, store, TemperatureEdit::Heat(temperature))
            }
            BoilerMechanicAction::SetFuel { fuel } => set_fuel(row, fuel),
            BoilerMechanicAction::SetFuelTemperature { temperature } => {
                legacy_fuel(row, temperature)
            }
        },
        (MechanicAction::FusionGenerator(action), Mechanic::FusionGenerator(mechanic)) => {
            match action {
                crate::message::FusionGeneratorMechanicAction::SetGenerator { generator } => {
                    Ok(replace(&mut mechanic.generator, generator))
                }
                crate::message::FusionGeneratorMechanicAction::SetTemperature { temperature } => {
                    set_temperature(row, store, TemperatureEdit::Input(temperature))
                }
            }
        }
        (MechanicAction::Reactor(action), Mechanic::Reactor(mechanic))
        | (MechanicAction::FusionReactor(action), Mechanic::FusionReactor(mechanic)) => {
            match action {
                ReactorMechanicAction::SetReactor { reactor } => {
                    Ok(replace(&mut mechanic.reactor, reactor))
                }
                ReactorMechanicAction::SetFuel { fuel } => set_fuel(row, fuel),
                ReactorMechanicAction::SetNeighbours { neighbours } => {
                    Ok(replace(&mut mechanic.neighbours, neighbours))
                }
            }
        }
        (MechanicAction::Solar(action), Mechanic::Solar(mechanic)) => match action {
            SolarMechanicAction::SetSolarPanel { solar_panel } => {
                Ok(replace(&mut mechanic.solar_panel, solar_panel))
            }
            SolarMechanicAction::SetAccumulator { accumulator } => {
                Ok(replace(&mut mechanic.accumulator, accumulator))
            }
        },
        (MechanicAction::FluidFuel(action), Mechanic::FluidFuel(mechanic)) => match action {
            FluidFuelMechanicAction::SetFluid { fluid } => {
                if fluid.is_empty() {
                    return Err(RuntimeError::InvalidValue("流体未选择".to_string()));
                }
                Ok(replace(&mut mechanic.fluid, fluid))
            }
        },
        (MechanicAction::FluidHeat(action), Mechanic::FluidHeat(mechanic)) => match action {
            FluidHeatMechanicAction::SetFluid { fluid } => {
                if fluid.is_empty() {
                    return Err(RuntimeError::InvalidValue("流体未选择".to_string()));
                }
                Ok(replace(&mut mechanic.fluid, fluid))
            }
            FluidHeatMechanicAction::SetTemperature { temperature } => {
                set_temperature(row, store, TemperatureEdit::Input(temperature))
            }
        },
        (MechanicAction::TileExtract(action), Mechanic::TileExtract(mechanic)) => match action {
            TileExtractMechanicAction::SetTile { tile } => Ok(replace(&mut mechanic.tile, tile)),
            TileExtractMechanicAction::SetMachine { machine } => {
                Ok(replace(&mut mechanic.machine, machine))
            }
        },
        (MechanicAction::TileDispose(action), Mechanic::TileDispose(mechanic)) => match action {
            TileDisposeMechanicAction::SetTile { tile } => Ok(replace(&mut mechanic.tile, tile)),
            TileDisposeMechanicAction::SetItem { item } => Ok(replace(&mut mechanic.item, item)),
        },
        (action, _) => Err(RuntimeError::InvalidOperation(match action {
            MechanicAction::SetTemperature(_) => "该机制不支持指定的温度字段",
            MechanicAction::Recipe(_) => "该机制不是 recipe 类型",
            MechanicAction::VirtualScience(_) => "机制类型不匹配",
            MechanicAction::Mining(_) => "该机制不是 mining 类型",
            MechanicAction::Spoil(_) => "该机制不是 spoil 类型",
            MechanicAction::Plant(_) => "该机制不是 plant 类型",
            MechanicAction::ItemFuel(_) => "该机制不是 item-fuel 类型",
            MechanicAction::ItemLaunch(_) => "该机制不是 item-launch 类型",
            MechanicAction::Generator(_) => "该机制不是 generator 类型",
            MechanicAction::Boiler(_) => "该机制不是 boiler 类型",
            MechanicAction::FusionReactor(_) => "该机制不是 fusion-reactor 类型",
            MechanicAction::FusionGenerator(_) => "该机制不是 fusion-generator 类型",
            MechanicAction::Reactor(_) => "该机制不是 reactor 类型",
            MechanicAction::Solar(_) => "该机制不是 solar 类型",
            MechanicAction::FluidFuel(_) => "该机制不是 fluid-fuel 类型",
            MechanicAction::FluidHeat(_) => "该机制不是 fluid-heat 类型",
            MechanicAction::TileExtract(_) => "该机制不是 tile-extract 类型",
            MechanicAction::TileDispose(_) => "该机制不是 tile-dispose 类型",
        })),
    }
}

/// Validate the proposed row without exposing an intermediate tower to
/// history, or rejecting an unrelated stale row in an imported configuration.
fn edit_tower(
    towers: &mut [BeaconConfig],
    index: usize,
    store: Option<&PrototypeStore>,
    site: ModuleSite<'_>,
    change: impl FnOnce(&mut BeaconConfig) -> Result<bool, RuntimeError>,
) -> Result<bool, RuntimeError> {
    let mut next = towers
        .get(index)
        .ok_or_else(|| RuntimeError::InvalidValue("插件塔下标越界".to_string()))?
        .clone();
    if !change(&mut next)? {
        return Ok(false);
    }
    if let Some(store) = store {
        crate::validate::tower_edit(store, site, towers, index, &next)?;
    }
    towers[index] = next;
    Ok(true)
}

fn apply_module_action(
    config: &mut ModuleConfig,
    action: ModuleAction,
    store: Option<&PrototypeStore>,
    site: ModuleSite<'_>,
) -> Result<bool, RuntimeError> {
    match action {
        ModuleAction::ReplaceConfig { config: input } => {
            let next = ModuleConfig::from(input);
            if *config == next {
                return Ok(false);
            }
            crate::validate::module_config(store, site, &next)?;
            *config = next;
            Ok(true)
        }
        ModuleAction::SetModuleSlot { slot, module } => {
            if let Some(module) = module {
                if store.is_some()
                    && matches!(site, ModuleSite::Plan(_))
                    && config.modules.get(slot) != Some(&module)
                {
                    return Err(RuntimeError::InvalidOperation(
                        "插件塔规划模板没有机器插件槽",
                    ));
                }
                if let Some(existing) = config.modules.get_mut(slot) {
                    return Ok(replace(existing, module));
                }
                // An offline edit cannot know the actual machine, but the
                // base slot count and the quality bonus are both u16.
                if slot >= 2 * usize::from(u16::MAX) {
                    return Err(RuntimeError::InvalidValue("插件槽位超出原型范围".into()));
                }
                // Filling the gap also sets the requested slot. Replacing
                // it again would misreport this edit as a no-op.
                config.modules.resize(slot + 1, module);
                Ok(true)
            } else if slot < config.modules.len() {
                config.modules.remove(slot);
                Ok(true)
            } else {
                Ok(false)
            }
        }
        ModuleAction::ClampModules { max } => {
            let changed = config.modules.len() > max;
            config.modules.truncate(max);
            Ok(changed)
        }
        ModuleAction::ClearModules => {
            let changed = !config.modules.is_empty() || !config.beacons.is_empty();
            config.modules.clear();
            config.beacons.clear();
            Ok(changed)
        }
        ModuleAction::AddBeacon { beacon } => {
            if beacon.id.is_empty() {
                return Err(RuntimeError::InvalidValue(
                    "插件塔未选择，无法添加".to_string(),
                ));
            }
            // 重复按 IdWithQuality 整体判等（id + 品质）：同种插件塔不同品质允许并存。
            if config
                .beacons
                .iter()
                .any(|existing| existing.beacon == beacon)
            {
                return Err(RuntimeError::InvalidValue(format!(
                    "插件塔 {}（{}）已添加，不能重复",
                    beacon.id, beacon.quality
                )));
            }
            let next = BeaconConfig {
                beacon,
                ..Default::default()
            };
            if let Some(store) = store {
                let towers = config.beacons.iter().chain([&next]);
                if site.automatic() {
                    crate::validate::automatic_layout(store, towers.clone())?;
                }
                crate::validate::effect_count(store, towers)?;
                site.adding_beacon(store, &next, config.beacons.iter())?;
            }
            config.beacons.push(next);
            Ok(true)
        }
        ModuleAction::RemoveBeacon { beacon } => {
            if beacon >= config.beacons.len() {
                return Err(RuntimeError::InvalidValue("插件塔下标越界".to_string()));
            }
            config.beacons.remove(beacon);
            Ok(true)
        }
        ModuleAction::SetBeacon { beacon, value } => {
            if value.id.is_empty() {
                return Err(RuntimeError::InvalidValue("插件塔未选择".to_string()));
            }
            // 按 IdWithQuality 判等（排除自身索引）：同种不同品质不算重复。
            if config
                .beacons
                .iter()
                .enumerate()
                .any(|(index, existing)| index != beacon && existing.beacon == value)
            {
                return Err(RuntimeError::InvalidValue(format!(
                    "插件塔 {}（{}）已添加，不能重复",
                    value.id, value.quality
                )));
            }
            edit_tower(&mut config.beacons, beacon, store, site, |row| {
                Ok(replace(&mut row.beacon, value))
            })
        }
        ModuleAction::SetBeaconCount { beacon, count } => {
            if count == 0 {
                return Err(RuntimeError::InvalidValue(
                    "插件塔数量必须为正数".to_string(),
                ));
            }
            edit_tower(&mut config.beacons, beacon, store, site, |row| {
                Ok(replace(&mut row.count, count))
            })
        }
        ModuleAction::SetBeaconShare { beacon, share } => {
            validate_positive("插件塔共享比例", share)?;
            let beacon = config
                .beacons
                .get_mut(beacon)
                .ok_or_else(|| RuntimeError::InvalidValue("插件塔下标越界".to_string()))?;
            Ok(replace(&mut beacon.share, share))
        }
        ModuleAction::AddBeaconModule { beacon, module } => {
            let beacon = config
                .beacons
                .get_mut(beacon)
                .ok_or_else(|| RuntimeError::InvalidValue("插件塔下标越界".to_string()))?;
            beacon.modules.push((module, 0));
            Ok(true)
        }
        ModuleAction::RemoveBeaconModule { beacon, module } => {
            let beacon = config
                .beacons
                .get_mut(beacon)
                .ok_or_else(|| RuntimeError::InvalidValue("插件塔下标越界".to_string()))?;
            if module >= beacon.modules.len() {
                return Err(RuntimeError::InvalidValue(
                    "插件塔内插件下标越界".to_string(),
                ));
            }
            beacon.modules.remove(module);
            Ok(true)
        }
        ModuleAction::SetBeaconModule {
            beacon,
            module,
            value,
        } => {
            let beacon = config
                .beacons
                .get_mut(beacon)
                .ok_or_else(|| RuntimeError::InvalidValue("插件塔下标越界".to_string()))?;
            let slot = beacon
                .modules
                .get_mut(module)
                .ok_or_else(|| RuntimeError::InvalidValue("插件塔内插件下标越界".to_string()))?;
            Ok(replace(&mut slot.0, value))
        }
        ModuleAction::SetBeaconModuleCount {
            beacon,
            module,
            count,
        } => edit_tower(&mut config.beacons, beacon, store, site, |row| {
            let slot = row
                .modules
                .get_mut(module)
                .ok_or_else(|| RuntimeError::InvalidValue("插件塔内插件下标越界".to_string()))?;
            Ok(replace(&mut slot.1, count))
        }),
    }
}

fn apply_planning_action(
    planning: &mut PlanningPreferences,
    action: PlanningAction,
    store: Option<&PrototypeStore>,
) -> Result<bool, RuntimeError> {
    match action {
        PlanningAction::SetIgnoreSurfaceConditions { ignore } => {
            Ok(replace(&mut planning.ignore_surface_conditions, ignore))
        }
        PlanningAction::SetPreserveExistingMechanics { preserve } => {
            Ok(replace(&mut planning.preserve_existing_mechanics, preserve))
        }
        PlanningAction::SetAlternativeCount { count } => {
            if count == 0 {
                return Err(RuntimeError::InvalidValue(
                    "替代方案数量必须为正数".to_string(),
                ));
            }
            Ok(replace(&mut planning.alternative_count, count))
        }
        PlanningAction::AddMachinePreference { machine } => {
            if planning.machine_preferences.contains(&machine) {
                return Ok(false);
            }
            planning.machine_preferences.push(machine);
            Ok(true)
        }
        PlanningAction::RemoveMachinePreference { machine } => {
            let before = planning.machine_preferences.len();
            planning
                .machine_preferences
                .retain(|candidate| candidate != &machine);
            Ok(before != planning.machine_preferences.len())
        }
        PlanningAction::ReorderMachinePreference { machine, position } => {
            let index = planning
                .machine_preferences
                .iter()
                .position(|candidate| candidate == &machine)
                .ok_or_else(|| RuntimeError::InvalidValue("机器偏好不在列表里".to_string()))?;
            Ok(move_item(
                &mut planning.machine_preferences,
                index,
                position,
            ))
        }
        PlanningAction::AddEnumeratedModule { module } => {
            if planning.enumerate_modules.contains(&module) {
                return Ok(false);
            }
            planning.enumerate_modules.insert(0, module);
            Ok(true)
        }
        PlanningAction::RemoveEnumeratedModule { module } => {
            let before = planning.enumerate_modules.len();
            planning
                .enumerate_modules
                .retain(|candidate| candidate != &module);
            Ok(before != planning.enumerate_modules.len())
        }
        // 需要原型仓库（算「每类别最高 tier 的插件」）与可达性，reducer 都拿不到，
        // 由 `Runtime::dispatch` 在进入 reducer 前拦截解析。走到这里说明调用方
        // 绕过了 Runtime —— 报错而不是静默 no-op（静默成功会让调用方以为已生效）。
        PlanningAction::UseBestModules { .. } => Err(RuntimeError::InvalidOperation(
            "use-best-modules must be dispatched through Runtime (needs the prototype store)",
        )),
        PlanningAction::AddEnumeratedBeacon => {
            planning.enumerate_beacons.push(AutoBeaconPlan::default());
            Ok(true)
        }
        PlanningAction::AddEnumeratedBeaconWithPrototype { beacon } => {
            let mut plan = AutoBeaconPlan::default();
            apply_module_action(
                &mut plan.module_config,
                ModuleAction::AddBeacon { beacon },
                store,
                ModuleSite::Plan(plan.strategy),
            )?;
            planning.enumerate_beacons.push(plan);
            Ok(true)
        }
        PlanningAction::RemoveEnumeratedBeacon { beacon } => {
            if beacon >= planning.enumerate_beacons.len() {
                return Err(RuntimeError::InvalidValue("枚举插件塔下标越界".to_string()));
            }
            planning.enumerate_beacons.remove(beacon);
            Ok(true)
        }
        PlanningAction::SetEnumeratedBeacon { beacon, plan } => {
            let current = planning
                .enumerate_beacons
                .get_mut(beacon)
                .ok_or_else(|| RuntimeError::InvalidValue("枚举插件塔下标越界".to_string()))?;
            if *current != plan
                && let Some(store) = store
            {
                crate::validate::module_config(
                    Some(store),
                    ModuleSite::Plan(plan.strategy),
                    &plan.module_config,
                )?;
            }
            Ok(replace(current, plan))
        }
        PlanningAction::SetEnumeratedBeaconStrategy { beacon, strategy } => {
            let current = planning
                .enumerate_beacons
                .get_mut(beacon)
                .ok_or_else(|| RuntimeError::InvalidValue("枚举插件塔下标越界".to_string()))?;
            if current.strategy == crate::BeaconLayoutStrategy::Custom
                && strategy != crate::BeaconLayoutStrategy::Custom
                && let Some(store) = store
            {
                crate::validate::automatic_layout(store, current.module_config.beacons.iter())?;
            }
            Ok(replace(&mut current.strategy, strategy))
        }
        PlanningAction::EnumeratedBeaconModule { beacon, action } => {
            let plan = planning
                .enumerate_beacons
                .get_mut(beacon)
                .ok_or_else(|| RuntimeError::InvalidValue("枚举插件塔下标越界".to_string()))?;
            apply_module_action(
                &mut plan.module_config,
                action,
                store,
                ModuleSite::Plan(plan.strategy),
            )
        }
    }
}

fn ensure_unique_target(factory: &FactoryDocument, id: TargetId) -> Result<(), RuntimeError> {
    if factory.targets.iter().any(|target| target.id == id) {
        Err(RuntimeError::DuplicateId("目标"))
    } else {
        Ok(())
    }
}

fn ensure_unique_expression(
    factory: &FactoryDocument,
    id: TargetExpressionId,
) -> Result<(), RuntimeError> {
    if factory
        .target_expressions
        .iter()
        .any(|expression| expression.id == id)
    {
        Err(RuntimeError::DuplicateId("目标表达式"))
    } else {
        Ok(())
    }
}

fn ensure_unique_external(
    factory: &FactoryDocument,
    id: ExternalInputId,
) -> Result<(), RuntimeError> {
    if factory.external_inputs.iter().any(|input| input.id == id) {
        Err(RuntimeError::DuplicateId("外部输入"))
    } else {
        Ok(())
    }
}

trait HasId {
    type Id;
    fn id(&self) -> Self::Id;
}

fn find_term_mut(
    factory: &mut FactoryDocument,
    expression: TargetExpressionId,
    term: TargetTermId,
) -> Result<&mut TargetTerm, RuntimeError> {
    let expression = find_expression_mut(&mut factory.target_expressions, expression)?;
    find_by_id_mut(
        &mut expression.terms,
        term,
        RuntimeError::TargetTermNotFound(term),
    )
}

fn find_located_expression_mut(
    items: &mut [crate::document::LocatedTargetExpression],
    id: TargetExpressionId,
) -> Result<&mut crate::document::LocatedTargetExpression, RuntimeError> {
    find_by_id_mut(
        items,
        id,
        RuntimeError::InvalidValue("目标表达式不存在".into()),
    )
}

fn find_located_term_mut(
    universe: &mut crate::document::UniverseDocument,
    expression: TargetExpressionId,
    term: TargetTermId,
) -> Result<&mut crate::document::LocatedTargetTerm, RuntimeError> {
    let expression = find_located_expression_mut(&mut universe.target_expressions, expression)?;
    find_by_id_mut(
        &mut expression.terms,
        term,
        RuntimeError::InvalidValue("目标表达式项不存在".into()),
    )
}

fn find_target_mut(
    items: &mut [FlowTarget],
    id: TargetId,
) -> Result<&mut FlowTarget, RuntimeError> {
    find_by_id_mut(items, id, RuntimeError::TargetNotFound(id))
}

fn find_expression_mut(
    items: &mut [TargetExpression],
    id: TargetExpressionId,
) -> Result<&mut TargetExpression, RuntimeError> {
    find_by_id_mut(items, id, RuntimeError::TargetExpressionNotFound(id))
}

fn find_external_mut(
    items: &mut [ExternalInput],
    id: ExternalInputId,
) -> Result<&mut ExternalInput, RuntimeError> {
    find_by_id_mut(items, id, RuntimeError::ExternalInputNotFound(id))
}

fn find_by_id_mut<T: HasId>(
    items: &mut [T],
    id: T::Id,
    error: RuntimeError,
) -> Result<&mut T, RuntimeError>
where
    T::Id: PartialEq,
{
    items.iter_mut().find(|item| item.id() == id).ok_or(error)
}

fn index_by_id<T>(items: &[T], id: T::Id) -> Result<usize, RuntimeError>
where
    T: HasId,
    T::Id: Copy + PartialEq,
{
    items
        .iter()
        .position(|item| item.id() == id)
        .ok_or(RuntimeError::InvalidOperation("找不到物品"))
}

fn remove_by_id<T>(items: &mut Vec<T>, id: T::Id) -> Result<bool, RuntimeError>
where
    T: HasId,
    T::Id: Copy + PartialEq,
{
    let index = index_by_id(items, id)?;
    items.remove(index);
    Ok(true)
}

macro_rules! impl_has_id {
    ($($row:ty => $id:ty),* $(,)?) => {
        $(impl HasId for $row {
            type Id = $id;
            fn id(&self) -> Self::Id { self.id }
        })*
    };
}
impl_has_id! {
    FlowTarget => TargetId,
    TargetExpression => TargetExpressionId,
    TargetTerm => TargetTermId,
    ExternalInput => ExternalInputId,
    MechanicEntry => MechanicId,
    crate::document::LocatedExternalInput => ExternalInputId,
    crate::document::LocatedTargetExpression => TargetExpressionId,
    crate::document::LocatedTargetTerm => TargetTermId,
    crate::document::UniverseMechanicEntry => MechanicId,
}

fn move_item<T>(items: &mut Vec<T>, index: usize, position: usize) -> bool {
    if index >= items.len() {
        return false;
    }
    let position = position.min(items.len().saturating_sub(1));
    if index == position {
        return false;
    }
    let item = items.remove(index);
    items.insert(position, item);
    true
}

fn replace<T: PartialEq>(current: &mut T, next: T) -> bool {
    if *current == next {
        false
    } else {
        *current = next;
        true
    }
}

fn non_empty(value: String, fallback: &str) -> String {
    if value.trim().is_empty() {
        fallback.to_string()
    } else {
        value
    }
}

fn validate_finite(name: &str, value: f64) -> Result<(), RuntimeError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(RuntimeError::InvalidValue(format!("{name}必须是有限数")))
    }
}

fn validate_non_negative(name: &str, value: f64) -> Result<(), RuntimeError> {
    validate_finite(name, value)?;
    if value < 0.0 {
        Err(RuntimeError::InvalidValue(format!("{name}不能为负")))
    } else {
        Ok(())
    }
}

fn validate_positive(name: &str, value: f64) -> Result<(), RuntimeError> {
    validate_finite(name, value)?;
    if value <= 0.0 {
        Err(RuntimeError::InvalidValue(format!("{name}必须为正数")))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{
        AppMessage, FactoryAction, FactoryTemplate, MechanicAction, MechanicListAction,
        ProjectAction,
    };
    use metatorio_core::{DualVar, IdWithQuality};
    use std::collections::HashSet;

    #[test]
    fn new_project_pins_active_context() {
        let mut state = RuntimeState::default();
        state.active_context = Some("ctx-x".to_string());
        state
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "p".to_string(),
            }))
            .unwrap();
        let project = &state.document().projects[0];
        assert_eq!(
            project.context_id.as_deref(),
            Some("ctx-x"),
            "新建项目应固定到当前上下文"
        );
    }

    // ── 撤销/重做 ──────────────────────────────────────────────────

    #[test]
    fn undo_and_redo_restore_document_and_keep_revision_forward() {
        let (mut state, project, _factory) = state_with_factory();
        let revision_before = state.revision;
        state
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetName {
                    name: "renamed".to_string(),
                },
            })
            .unwrap();
        let status = state.history_status();
        assert!(status.can_undo && !status.can_redo);
        assert_eq!(status.undo_label.as_deref(), Some("重命名项目"));

        let undone = state.undo().unwrap();
        assert_eq!(state.project(project).unwrap().name, "project");
        assert!(
            undone.revision > revision_before,
            "撤销是文档变更，revision 必须前进"
        );
        assert!(
            undone
                .commands
                .iter()
                .any(|command| matches!(command, RuntimeCommand::Persist { .. })),
            "撤销后应落盘：{:?}",
            undone.commands
        );
        assert!(state.history_status().can_redo);

        state.redo().unwrap();
        assert_eq!(state.project(project).unwrap().name, "renamed");
        assert!(!state.history_status().can_redo);
    }

    #[test]
    fn undo_reports_the_affected_focus() {
        let (mut state, project, _factory) = state_with_factory();
        state
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetName {
                    name: "x".to_string(),
                },
            })
            .unwrap();
        let undone = state.undo().unwrap();
        assert_eq!(
            undone.history.focus.and_then(|focus| focus.project),
            Some(project)
        );
    }

    #[test]
    fn noop_edit_does_not_push_history() {
        let (mut state, project, _factory) = state_with_factory();
        let before = state.history_status().undo_label;
        state
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetName {
                    name: "project".to_string(),
                },
            })
            .unwrap();
        assert_eq!(
            state.history_status().undo_label,
            before,
            "同名写入不应入历史"
        );
    }

    #[test]
    fn new_edit_clears_the_redo_stack() {
        let (mut state, project, _factory) = state_with_factory();
        let rename = |name: &str| AppMessage::Project {
            project,
            action: ProjectAction::SetName {
                name: name.to_string(),
            },
        };
        state.dispatch(rename("a")).unwrap();
        state.undo().unwrap();
        assert!(state.history_status().can_redo);
        state.dispatch(rename("b")).unwrap();
        assert!(!state.history_status().can_redo, "新编辑应清空重做栈");
        state.redo().unwrap();
        assert_eq!(state.project(project).unwrap().name, "b");
    }

    #[test]
    fn undo_new_project_removes_it_and_redo_restores_it() {
        let mut state = RuntimeState::default();
        let result = state
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "p".to_string(),
            }))
            .unwrap();
        let project = state.document().projects[0].id;
        let factories = &state.document().projects[0].factories;
        assert_eq!(result.created.projects, vec![project]);
        assert_eq!(factories.len(), 1);
        let factory = &factories[0];
        let factory_id = factory.id;
        assert_eq!(result.created.factories, vec![factory_id]);
        assert!(factory.mechanics.is_empty());
        assert!(factory.targets.is_empty());
        assert!(factory.external_inputs.is_empty());
        assert!(factory.target_expressions.is_empty());
        assert_eq!(factory.settings.planet.as_deref(), Some("nauvis"));
        assert_ne!(project.0, factory_id.0);
        state.undo().unwrap();
        assert!(state.document().projects.is_empty());
        state.redo().unwrap();
        assert_eq!(state.document().projects[0].id, project);
        assert_eq!(state.document().projects[0].factories[0].id, factory_id);
    }

    #[test]
    fn undo_does_not_reuse_object_ids() {
        let mut state = RuntimeState::default();
        state
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "first".to_string(),
            }))
            .unwrap();
        let first = state.document().projects[0].id;
        state.undo().unwrap();
        state
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "second".to_string(),
            }))
            .unwrap();
        let second = state.document().projects[0].id;
        assert!(
            second.0 > first.0,
            "撤销后新建对象不能复用旧 id（{first:?} -> {second:?}）"
        );
    }

    #[test]
    fn undo_close_project_focuses_the_restored_project() {
        let (mut state, project, _factory) = state_with_factory();
        state.close_project(project).unwrap();
        assert!(state.document().projects.is_empty());
        let undone = state.undo().unwrap();
        assert_eq!(state.document().projects.len(), 1);
        assert_eq!(
            undone.history.focus.and_then(|focus| focus.project),
            Some(project)
        );
    }

    #[test]
    fn import_is_undoable() {
        let mut state = RuntimeState::default();
        let imported = AppDocument {
            schema_version: crate::document::DOCUMENT_SCHEMA_VERSION,
            projects: vec![ProjectDocument {
                id: ProjectId(1),
                name: "imported".to_string(),
                ..ProjectDocument::default()
            }],
        };
        state.import_projects(&imported);
        assert_eq!(state.document().projects.len(), 1);
        assert!(state.history_status().can_undo, "导入应记入历史");
        state.undo().unwrap();
        assert!(state.document().projects.is_empty(), "撤销导入应移除项目");
    }

    #[test]
    fn import_reserves_closed_project_id_without_renumbering_unrelated_ids() {
        let mut state = RuntimeState::new(AppDocument {
            projects: vec![ProjectDocument {
                id: ProjectId(10),
                ..Default::default()
            }],
            ..Default::default()
        });
        state.close_project(ProjectId(10)).unwrap();
        let incoming = AppDocument {
            projects: [10, 7, 11]
                .map(|id| ProjectDocument {
                    id: ProjectId(id),
                    ..Default::default()
                })
                .to_vec(),
            ..Default::default()
        };
        state.import_projects(&incoming);
        assert!(state.document().projects[0].id.0 > 11);
        assert_eq!(state.document().projects[1..], incoming.projects[1..]);
        state.undo().unwrap();
        state.undo().unwrap();
        assert_eq!(state.document().projects[0].id, ProjectId(10));
    }

    #[test]
    fn import_remaps_every_nested_id_and_reserves_later_projects() {
        use serde_json::json;
        let project: ProjectDocument = serde_json::from_value(json!({
            "id": 1,
            "factories": [{"id": 2, "targets": [{"id": 3}],
                "external_inputs": [{"id": 4}], "mechanics": [{"id": 5}],
                "target_expressions": [{"id": 6, "terms": [{"id": 7}]}]}],
            "universes": [{"id": 8, "targets": [{"id": 9}],
                "external_inputs": [{"id": 10, "flow": {"location": {"kind": "space"}, "flow": "Electricity"}, "penalty": 1.0}],
                "mechanics": [{"id": 11}],
                "target_expressions": [{"id": 12, "terms": [{"id": 13}]}]}]
        })).unwrap();
        let mut state = RuntimeState::new(AppDocument {
            projects: vec![project.clone()],
            ..Default::default()
        });
        let original = state.document().clone();
        state.import_projects(&AppDocument {
            projects: vec![
                project,
                ProjectDocument {
                    id: ProjectId(14),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        // Inspect serialized IDs independently of the allocator's inventory helper.
        fn ids(value: &serde_json::Value, out: &mut Vec<u64>) {
            match value {
                serde_json::Value::Object(map) => {
                    if let Some(id) = map.get("id").and_then(serde_json::Value::as_u64) {
                        out.push(id);
                    }
                    for value in map.values() {
                        ids(value, out);
                    }
                }
                serde_json::Value::Array(values) => {
                    for value in values {
                        ids(value, out);
                    }
                }
                _ => {}
            }
        }
        let mut all_ids = Vec::new();
        ids(
            &serde_json::to_value(&state.document()).unwrap(),
            &mut all_ids,
        );
        assert_eq!(all_ids.len(), 27);
        assert_eq!(all_ids.iter().copied().collect::<HashSet<_>>().len(), 27);
        assert_eq!(state.document().projects[0], original.projects[0]);
        assert!(state.allocate_id::<ProjectId>().0 > *all_ids.iter().max().unwrap());
        state.undo().unwrap();
        assert_eq!(state.document(), &original);
        state.redo().unwrap();
        assert_eq!(state.document().projects.len(), 3);
    }

    #[test]
    fn import_reserves_ids_for_all_incoming_universes() {
        let (mut state, _project, _factory) = state_with_factory();
        state.ids.next = 11;
        let imported = AppDocument {
            schema_version: crate::document::DOCUMENT_SCHEMA_VERSION,
            projects: vec![ProjectDocument {
                id: ProjectId(100),
                name: "imported".to_string(),
                universes: vec![
                    crate::document::UniverseDocument {
                        id: crate::id::UniverseId(2),
                        ..Default::default()
                    },
                    crate::document::UniverseDocument {
                        id: crate::id::UniverseId(11),
                        ..Default::default()
                    },
                ],
                ..ProjectDocument::default()
            }],
        };
        state.import_projects(&imported);
        let ids: Vec<u64> = state
            .document()
            .projects
            .iter()
            .flat_map(|project| project.universes.iter().map(|universe| universe.id.0))
            .collect();
        let unique: std::collections::BTreeSet<u64> = ids.iter().copied().collect();
        assert_eq!(ids.len(), 2);
        assert_eq!(
            unique.len(),
            ids.len(),
            "导入后 universe id 必须唯一: {ids:?}"
        );
    }
    #[test]
    fn universe_mechanic_edits_do_not_resolve_ids_from_another_universe() {
        use crate::message::UniverseAction;
        let document = serde_json::from_value(serde_json::json!({
            "projects": [{"id": 1, "universes": [
                {"id": 2, "mechanics": [{"id": 3}]},
                {"id": 4, "mechanics": [{"id": 5}]}
            ]}]
        }))
        .unwrap();
        let mut state = RuntimeState::new(document);
        let before = state.clone();
        let mechanic = MechanicId(5);
        let actions = [
            UniverseAction::SetMechanicEnabled {
                mechanic,
                enabled: false,
            },
            UniverseAction::SetMechanicLocation {
                mechanic,
                location: Location::Space,
            },
            UniverseAction::SetTransportItem {
                mechanic,
                item: Default::default(),
            },
            UniverseAction::SetLocalMechanic {
                mechanic,
                mechanic_json: serde_json::to_string(&Mechanic::Recipe(Default::default()))
                    .unwrap(),
            },
            UniverseAction::Mechanic {
                mechanic,
                action: MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
                    recipe: Default::default(),
                }),
            },
        ];
        for action in actions {
            let error = state
                .dispatch(AppMessage::Universe {
                    project: ProjectId(1),
                    universe: crate::UniverseId(2),
                    action,
                })
                .unwrap_err();
            assert_eq!(
                error,
                RuntimeError::UniverseMechanicNotFound {
                    project: ProjectId(1),
                    universe: crate::UniverseId(2),
                    mechanic,
                }
            );
            assert_eq!(
                state, before,
                "failed edits must preserve document, history, IDs and revision"
            );
        }
    }

    fn state_with_factory() -> (RuntimeState, ProjectId, FactoryId) {
        let mut state = RuntimeState::default();
        state
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "project".to_string(),
            }))
            .unwrap();
        let project = state.document().projects[0].id;
        state
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "factory".to_string(),
                    template: FactoryTemplate::Empty,
                },
            })
            .unwrap();
        let factory = state.project(project).unwrap().factories[0].id;
        (state, project, factory)
    }

    /// 纯元数据/顺序变更只需落盘，不应追加 `Recompute`——否则改名、拖排序
    /// 都会白跑一次（可能长达数秒的）整厂求解。
    #[test]
    fn metadata_only_changes_persist_without_recomputing() {
        let (mut state, project, factory) = state_with_factory();
        // 准备可排序的对象：2 个机制 / 2 个目标 / 2 个外部输入。
        for _ in 0..2 {
            state
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::MechanicList(MechanicListAction::Add {
                        kind: MechanicKind::Recipe,
                    }),
                })
                .unwrap();
        }
        for name in ["iron-plate", "copper-plate"] {
            state
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Flow(FlowAction::AddToTarget {
                        flow: DualVar::Item(IdWithQuality::new(name, "normal")),
                        amount: 1.0,
                    }),
                })
                .unwrap();
        }
        for name in ["iron-ore", "copper-ore"] {
            state
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::Flow(FlowAction::AddToExternalInput {
                        flow: DualVar::Item(IdWithQuality::new(name, "normal")),
                        penalty: 1.0,
                    }),
                })
                .unwrap();
        }
        let mechanics: Vec<MechanicId> = state
            .factory(project, factory)
            .unwrap()
            .mechanics
            .iter()
            .map(|entry| entry.id)
            .collect();
        let targets: Vec<TargetId> = state
            .factory(project, factory)
            .unwrap()
            .targets
            .iter()
            .map(|target| target.id)
            .collect();
        let inputs: Vec<ExternalInputId> = state
            .factory(project, factory)
            .unwrap()
            .external_inputs
            .iter()
            .map(|input| input.id)
            .collect();

        let assert_meta_only = |result: DispatchResult, what: &str| {
            assert!(result.changed, "{what} 应标记文档已变更");
            assert!(
                result.commands.contains(&RuntimeCommand::Persist {
                    project,
                    path: None,
                }),
                "{what} 应仍然落盘：{:?}",
                result.commands
            );
            assert!(
                !result
                    .commands
                    .iter()
                    .any(|command| matches!(command, RuntimeCommand::Recompute { .. })),
                "{what} 不应触发求解：{:?}",
                result.commands
            );
        };

        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::SetName {
                    name: "renamed".to_string(),
                },
            })
            .unwrap();
        assert_meta_only(outcome, "改名");

        let outcome = state
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::SetTimeScale {
                    time_scale: crate::document::TimeScale::Minutes,
                },
            })
            .unwrap();
        assert_meta_only(outcome, "显示时间单位");

        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Reorder {
                    mechanic: mechanics[1],
                    position: 0,
                }),
            })
            .unwrap();
        assert_meta_only(outcome, "机制排序");

        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Target(TargetAction::Reorder {
                    target: targets[1],
                    position: 0,
                }),
            })
            .unwrap();
        assert_meta_only(outcome, "目标排序");

        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::ExternalInput(ExternalInputAction::Reorder {
                    input: inputs[1],
                    position: 0,
                }),
            })
            .unwrap();
        assert_meta_only(outcome, "外部输入排序");

        // 对照：真正影响求解的变更仍然要重解。
        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Target(TargetAction::SetAmount {
                    target: targets[0],
                    amount: 42.0,
                }),
            })
            .unwrap();
        assert!(
            outcome
                .commands
                .contains(&RuntimeCommand::Recompute { project, factory }),
            "改目标量必须重解：{:?}",
            outcome.commands
        );
    }

    /// 自动规划/清理的回写必须走与 reducer 相同的收尾流程：bump revision、
    /// 标记 dirty、产生 Persist/Recompute 命令。否则机制被换掉了却不落盘、
    /// GUI 也收不到变更广播。
    #[test]
    fn mechanic_writeback_goes_through_reducer_bookkeeping() {
        let (mut state, project, factory) = state_with_factory();
        let recipe = MechanicKind::Recipe
            .default_mechanic()
            .expect("recipe 机制可用");
        let before = state.revision;

        let outcome = state
            .replace_factory_mechanics(project, factory, vec![recipe.clone(), recipe])
            .unwrap();
        assert!(outcome.changed, "回写应标记文档已变更");
        assert_eq!(state.revision, before + 1, "回写应 bump revision");
        assert!(state.dirty_projects.contains(&project), "回写应标记 dirty");
        assert!(outcome.commands.contains(&RuntimeCommand::Persist {
            project,
            path: None,
        }));
        assert!(
            outcome
                .commands
                .contains(&RuntimeCommand::Recompute { project, factory })
        );
        let mechanics = &state.factory(project, factory).unwrap().mechanics;
        assert_eq!(mechanics.len(), 2);
        assert_ne!(
            mechanics[0].id, mechanics[1].id,
            "回写的机制应各自分配新 id"
        );
    }

    #[test]
    fn preserving_auto_plan_appends_without_changing_existing_ids_or_enabled_flags() {
        let (mut state, project, factory) = state_with_factory();
        let make = |name: &str| {
            Mechanic::Recipe(metatorio_core::RecipeMechanic {
                recipe: metatorio_core::IdWithQuality::new(name, "normal"),
                machine: metatorio_core::IdWithQuality::new("machine", "normal"),
                module_config: Default::default(),
                fuel: None,
            })
        };
        let original = make("original");
        let disabled = make("disabled");
        let added = make("added");
        state
            .replace_factory_mechanics(project, factory, vec![original.clone(), disabled])
            .unwrap();
        let mechanic = state.factory(project, factory).unwrap().mechanics[1].id;
        state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::SetEnabled {
                    mechanic,
                    enabled: false,
                }),
            })
            .unwrap();
        let before = state.factory(project, factory).unwrap().mechanics.clone();
        let toggled = state
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::Planning(PlanningAction::SetPreserveExistingMechanics {
                    preserve: true,
                }),
            })
            .unwrap();
        assert!(toggled.changed);
        assert!(
            state
                .project(project)
                .unwrap()
                .planning
                .preserve_existing_mechanics
        );
        let result = state
            .apply_auto_plan(project, factory, vec![added.clone(), added.clone()])
            .unwrap();
        let after = &state.factory(project, factory).unwrap().mechanics;
        assert_eq!(&after[..2], before.as_slice());
        assert_eq!(after.len(), 3);
        assert_eq!(result.created.mechanics.len(), 1);
        assert!(state.factory(project, factory).unwrap().strict_source);
        let result = state
            .apply_auto_plan(project, factory, vec![original, added])
            .unwrap();
        assert!(!result.changed);
        assert!(result.commands.is_empty());
        let old: PlanningPreferences = serde_json::from_str("{}").unwrap();
        assert!(!old.preserve_existing_mechanics);
    }

    /// 自动规划回写：替换机制**并**把工厂标记为严格供给；三态行为都要对——
    /// - 机制不同 → 换列表 + 补标记（同一次 finish：一次 revision/Persist/Recompute）；
    /// - 机制等价但未严格供给 → **不动机制列表**（保住机制 id，前端选择态不失效），
    ///   只补标记（仍要落盘 + 重解，因为求解语义变了）；
    /// - 机制等价且已严格供给 → `changed = false`、无副作用命令（调用方可直接重解）。
    #[test]
    fn auto_plan_writeback_forces_strict_source() {
        let (mut state, project, factory) = state_with_factory();
        let recipe = MechanicKind::Recipe
            .default_mechanic()
            .expect("recipe 机制可用");
        assert!(
            !state.factory(project, factory).unwrap().strict_source,
            "前置：默认不是严格供给"
        );

        // 1) 机制不同：换列表 + 补标记，只有一次 revision bump。
        let before = state.revision;
        let outcome = state
            .apply_auto_plan(project, factory, vec![recipe.clone()])
            .unwrap();
        assert!(outcome.changed);
        assert_eq!(
            state.revision,
            before + 1,
            "标记与列表应在同一次 finish 里落盘"
        );
        assert!(
            state.factory(project, factory).unwrap().strict_source,
            "自动规划回写必须把工厂标记为严格供给"
        );
        assert!(outcome.commands.contains(&RuntimeCommand::Persist {
            project,
            path: None,
        }));
        assert!(
            outcome
                .commands
                .contains(&RuntimeCommand::Recompute { project, factory })
        );

        // 2) 机制等价 + 已严格供给：无变化、无副作用命令。
        let without = state.factory(project, factory).unwrap().mechanics.len();
        let outcome = state
            .apply_auto_plan(project, factory, vec![recipe.clone()])
            .unwrap();
        assert!(!outcome.changed, "计划与标记都没变时不应报 changed");
        assert!(outcome.commands.is_empty(), "{:?}", outcome.commands);

        // 3) 机制等价但标记为假：只补标记，机制 id 保持不变。
        state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::SetStrictSource { strict: false },
            })
            .unwrap();
        let ids_before: Vec<MechanicId> = state
            .factory(project, factory)
            .unwrap()
            .mechanics
            .iter()
            .map(|entry| entry.id)
            .collect();
        let outcome = state
            .apply_auto_plan(project, factory, vec![recipe])
            .unwrap();
        assert!(outcome.changed, "只补标记也要落盘并重解（求解语义变了）");
        assert!(state.factory(project, factory).unwrap().strict_source);
        let ids_after: Vec<MechanicId> = state
            .factory(project, factory)
            .unwrap()
            .mechanics
            .iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(
            ids_before, ids_after,
            "计划未变时不该重新分配机制 id（会让前端选择态失效）"
        );
        assert_eq!(
            state.factory(project, factory).unwrap().mechanics.len(),
            without
        );
    }

    /// 清理回写：按用量删减/重排，同样走 reducer 收尾。
    #[test]
    fn cleanup_writeback_removes_and_reorders_by_usage() {
        let (mut state, project, factory) = state_with_factory();
        for _ in 0..4 {
            state
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::MechanicList(MechanicListAction::Add {
                        kind: MechanicKind::Recipe,
                    }),
                })
                .unwrap();
        }
        let ids: Vec<MechanicId> = state
            .factory(project, factory)
            .unwrap()
            .mechanics
            .iter()
            .map(|entry| entry.id)
            .collect();

        // 判据是「用量恰为 0」：
        // - ids[0] 给 1e-12（极小但非零）→ 精确解里它在用，必须**保留**；
        // - ids[3] 没有记录（视为 0）→ 删掉。
        let mut used = HashMap::new();
        used.insert(ids[2], 10.0);
        used.insert(ids[1], 1.0);
        used.insert(ids[0], 1e-12);

        let before = state.revision;
        let outcome = state
            .apply_cleanup(project, factory, CleanupAction::RemoveUnused, &used)
            .unwrap();
        assert_eq!(state.revision, before + 1);
        let remaining: Vec<MechanicId> = state
            .factory(project, factory)
            .unwrap()
            .mechanics
            .iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(
            remaining,
            vec![ids[0], ids[1], ids[2]],
            "只应删掉用量为 0 的机制"
        );
        assert!(outcome.commands.contains(&RuntimeCommand::Persist {
            project,
            path: None,
        }));
        assert!(
            outcome
                .commands
                .contains(&RuntimeCommand::Recompute { project, factory })
        );

        let outcome = state
            .apply_cleanup(project, factory, CleanupAction::SortBySolutionRate, &used)
            .unwrap();
        assert!(outcome.changed);
        let reordered: Vec<MechanicId> = state
            .factory(project, factory)
            .unwrap()
            .mechanics
            .iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(reordered, vec![ids[2], ids[1], ids[0]], "应按用量降序重排");
    }

    /// `CloseProject` 命令（「保存后关闭」的第二步）必须真的把项目移出工作区。
    #[test]
    fn close_project_removes_it_from_the_workspace() {
        let (mut state, project, _factory) = state_with_factory();
        let outcome = state.close_project(project).unwrap();
        assert!(outcome.changed);
        assert!(state.project(project).is_err(), "项目应已被移除");
        assert!(
            outcome.commands.is_empty(),
            "关闭项目不再产生副作用命令：{:?}",
            outcome.commands
        );
    }

    /// 新建对象必须回传 id，调用方（尤其 MCP agent）不必再读一次文档。
    #[test]
    fn created_ids_are_reported_for_new_objects() {
        let (mut state, project, factory) = state_with_factory();

        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Recipe,
                }),
            })
            .unwrap();
        assert_eq!(outcome.created.mechanics.len(), 1);
        let mechanic = outcome.created.mechanics[0];

        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Item(IdWithQuality::new("iron-plate", "normal")),
                    amount: 1.0,
                }),
            })
            .unwrap();
        assert_eq!(outcome.created.targets.len(), 1);

        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToExternalInput {
                    flow: DualVar::Item(IdWithQuality::new("iron-ore", "normal")),
                    penalty: 1.0,
                }),
            })
            .unwrap();
        assert_eq!(outcome.created.external_inputs.len(), 1);

        // 克隆机制：报告新的机制 id（与源不同）。
        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Clone { mechanic }),
            })
            .unwrap();
        assert_eq!(outcome.created.mechanics.len(), 1);
        assert_ne!(outcome.created.mechanics[0], mechanic);

        // 改名不新建任何对象。
        let outcome = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::SetName {
                    name: "renamed".to_string(),
                },
            })
            .unwrap();
        assert!(outcome.created.is_empty(), "{:?}", outcome.created);

        // 新建项目与工厂。
        let outcome = state
            .dispatch(AppMessage::Application(ApplicationAction::NewProject {
                name: "p2".to_string(),
            }))
            .unwrap();
        assert_eq!(outcome.created.projects.len(), 1);
        let second = outcome.created.projects[0];
        let outcome = state
            .dispatch(AppMessage::Project {
                project: second,
                action: ProjectAction::AddFactory {
                    name: "f".to_string(),
                    template: FactoryTemplate::Empty,
                },
            })
            .unwrap();
        assert_eq!(outcome.created.factories.len(), 1);
    }

    #[test]
    fn document_message_changes_state_and_schedules_side_effects() {
        let (mut state, project, factory) = state_with_factory();
        let result = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Recipe,
                }),
            })
            .unwrap();
        assert!(result.changed);
        assert!(result.commands.contains(&RuntimeCommand::Persist {
            project,
            path: None,
        }));
        assert!(
            result
                .commands
                .contains(&RuntimeCommand::Recompute { project, factory })
        );
        assert_eq!(state.factory(project, factory).unwrap().mechanics.len(), 1);
    }

    #[test]
    fn document_changes_request_quality_limit_check() {
        let (mut state, project, factory) = state_with_factory();
        let result = state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Item(IdWithQuality::new("iron-plate", "uncommon")),
                    amount: 1.0,
                }),
            })
            .unwrap();
        assert!(
            result
                .commands
                .contains(&RuntimeCommand::EnsureQualityLimit { project })
        );
    }

    #[test]
    fn enumerated_module_removal_requires_exact_quality_match() {
        // 用户报告 bug：添加带品质的枚举插件后永远删不掉。根因是前端
        // removeEnumeratedModule 硬编码 quality="normal"，与存储的
        // IdWithQuality 精确匹配失败。本测试固化 runtime 语义：
        // RemoveEnumeratedModule 按完整 IdWithQuality 匹配（用 normal
        // 删 legendary 必须失败，用同品质删除必须成功）。
        let (mut state, project, _factory) = state_with_factory();
        let legendary = IdWithQuality::new("efficiency-module-3", "legendary");
        let normal = IdWithQuality::new("efficiency-module-3", "normal");
        let planning = |state: &mut RuntimeState, action| {
            state
                .dispatch(AppMessage::Project {
                    project,
                    action: ProjectAction::Planning(action),
                })
                .unwrap()
        };
        let modules = |state: &RuntimeState| {
            state
                .project(project)
                .unwrap()
                .planning
                .enumerate_modules
                .clone()
        };

        // 添加带品质的插件（applyBestModules 用主品质添加的场景）
        assert!(
            planning(
                &mut state,
                PlanningAction::AddEnumeratedModule {
                    module: legendary.clone(),
                }
            )
            .changed
        );
        assert!(modules(&state).contains(&legendary));
        // 重复添加同品质被拒
        assert!(
            !planning(
                &mut state,
                PlanningAction::AddEnumeratedModule {
                    module: legendary.clone(),
                }
            )
            .changed
        );

        // 前端旧逻辑：用 normal 删除 → 精确匹配失败，删不掉
        assert!(
            !planning(
                &mut state,
                PlanningAction::RemoveEnumeratedModule {
                    module: normal.clone(),
                }
            )
            .changed
        );
        assert!(
            modules(&state).contains(&legendary),
            "normal 品质删除不应影响 legendary 条目"
        );

        // 修复后的前端：用完整品质删除 → 成功
        assert!(
            planning(
                &mut state,
                PlanningAction::RemoveEnumeratedModule {
                    module: legendary.clone(),
                }
            )
            .changed
        );
        assert!(!modules(&state).contains(&legendary));
    }

    #[test]
    fn wrong_mechanic_action_is_rejected_without_mutating_the_document() {
        let (mut state, project, factory) = state_with_factory();
        state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Mining,
                }),
            })
            .unwrap();
        let mechanic = state.factory(project, factory).unwrap().mechanics[0].id;
        let before = state.clone();
        let error = state.dispatch(AppMessage::Factory {
            project,
            factory,
            action: FactoryAction::Mechanic {
                mechanic,
                action: MechanicAction::Recipe(RecipeMechanicAction::SetRecipe {
                    recipe: IdWithQuality::new("iron-plate", "normal"),
                }),
            },
        });
        assert!(matches!(error, Err(RuntimeError::InvalidOperation(_))));
        assert_eq!(state.document(), before.document());
        assert_eq!(state.revision, before.revision);
    }

    #[test]
    fn target_and_module_actions_use_stable_ids_and_validate_indices() {
        let (mut state, project, factory) = state_with_factory();
        state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Flow(FlowAction::AddToTarget {
                    flow: DualVar::Electricity,
                    amount: 100.0,
                }),
            })
            .unwrap();
        let target = state.factory(project, factory).unwrap().targets[0].id;
        state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Target(TargetAction::SetAmount {
                    target,
                    amount: 200.0,
                }),
            })
            .unwrap();
        assert_eq!(
            state.factory(project, factory).unwrap().targets[0].amount,
            200.0
        );

        state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Recipe,
                }),
            })
            .unwrap();
        let mechanic = state.factory(project, factory).unwrap().mechanics[0].id;
        state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Mechanic {
                    mechanic,
                    action: MechanicAction::Recipe(RecipeMechanicAction::Module(
                        ModuleAction::SetModuleSlot {
                            slot: 0,
                            module: Some(IdWithQuality::new("speed-module-1", "normal")),
                        },
                    )),
                },
            })
            .unwrap();
        let Mechanic::Recipe(recipe) =
            &state.factory(project, factory).unwrap().mechanics[0].mechanic
        else {
            panic!("expected recipe mechanic");
        };
        assert_eq!(recipe.module_config.modules.len(), 1);
        assert_eq!(recipe.module_config.modules[0].id, "speed-module-1");

        let error = state.dispatch(AppMessage::Factory {
            project,
            factory,
            action: FactoryAction::Mechanic {
                mechanic,
                action: MechanicAction::Recipe(RecipeMechanicAction::Module(
                    ModuleAction::RemoveBeacon { beacon: 1 },
                )),
            },
        });
        assert!(matches!(error, Err(RuntimeError::InvalidValue(_))));
    }

    #[test]
    fn add_beacon_requires_valid_and_unique_beacon() {
        let (mut state, project, factory) = state_with_factory();
        state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Recipe,
                }),
            })
            .unwrap();
        let mechanic = state.factory(project, factory).unwrap().mechanics[0].id;
        let module = |action: ModuleAction| AppMessage::Factory {
            project,
            factory,
            action: FactoryAction::Mechanic {
                mechanic,
                action: MechanicAction::Recipe(RecipeMechanicAction::Module(action)),
            },
        };

        // 空 id 拒绝
        let error = state.dispatch(module(ModuleAction::AddBeacon {
            beacon: IdWithQuality::default(),
        }));
        assert!(matches!(error, Err(RuntimeError::InvalidValue(_))));

        // 合法添加：默认 count=1 / share=1.0
        state
            .dispatch(module(ModuleAction::AddBeacon {
                beacon: IdWithQuality::new("beacon", "normal"),
            }))
            .unwrap();
        let Mechanic::Recipe(recipe) =
            &state.factory(project, factory).unwrap().mechanics[0].mechanic
        else {
            panic!("expected recipe mechanic");
        };
        assert_eq!(recipe.module_config.beacons.len(), 1);
        assert_eq!(recipe.module_config.beacons[0].count, 1);
        assert_eq!(recipe.module_config.beacons[0].share, 1.0);

        // 重复插件塔（同 id 同品质）拒绝
        let error = state.dispatch(module(ModuleAction::AddBeacon {
            beacon: IdWithQuality::new("beacon", "normal"),
        }));
        assert!(matches!(error, Err(RuntimeError::InvalidValue(_))));

        // 同种插件塔不同品质：允许（重复按 IdWithQuality 判等，不是按 name）
        state
            .dispatch(module(ModuleAction::AddBeacon {
                beacon: IdWithQuality::new("beacon", "uncommon"),
            }))
            .unwrap();
        let Mechanic::Recipe(recipe) =
            &state.factory(project, factory).unwrap().mechanics[0].mechanic
        else {
            panic!("expected recipe mechanic");
        };
        assert_eq!(recipe.module_config.beacons.len(), 2);

        // SetBeacon 换到另一个已有插件塔（同 id 同品质）拒绝；
        // 换成同种但不同品质允许；换成新插件塔允许
        let error = state.dispatch(module(ModuleAction::SetBeacon {
            beacon: 1,
            value: IdWithQuality::new("beacon", "normal"),
        }));
        assert!(matches!(error, Err(RuntimeError::InvalidValue(_))));
        state
            .dispatch(module(ModuleAction::SetBeacon {
                beacon: 1,
                value: IdWithQuality::new("beacon", "rare"),
            }))
            .unwrap();
        state
            .dispatch(module(ModuleAction::SetBeacon {
                beacon: 1,
                value: IdWithQuality::new("another-beacon", "normal"),
            }))
            .unwrap();
    }

    #[test]
    fn fluid_fuel_and_fluid_heat_actions_validate_kind_and_value() {
        let (mut state, project, factory) = state_with_factory();
        let add_mechanic = |state: &mut RuntimeState, kind: MechanicKind| {
            state
                .dispatch(AppMessage::Factory {
                    project,
                    factory,
                    action: FactoryAction::MechanicList(MechanicListAction::Add { kind }),
                })
                .unwrap();
            state
                .factory(project, factory)
                .unwrap()
                .mechanics
                .last()
                .unwrap()
                .id
        };
        let act = |state: &mut RuntimeState, mechanic, action: MechanicAction| {
            state.dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Mechanic { mechanic, action },
            })
        };

        let mechanic = add_mechanic(&mut state, MechanicKind::FluidFuel);
        // 流体燃料只选流体：热值由流体本身决定，没有可编辑温度
        act(
            &mut state,
            mechanic,
            MechanicAction::FluidFuel(FluidFuelMechanicAction::SetFluid {
                fluid: "rocket-fuel".to_string(),
            }),
        )
        .unwrap();
        let Mechanic::FluidFuel(fuel) =
            &state.factory(project, factory).unwrap().mechanics[0].mechanic
        else {
            panic!("expected fluid-fuel mechanic");
        };
        assert_eq!(fuel.fluid, "rocket-fuel");

        // 空流体拒绝
        let mechanic = add_mechanic(&mut state, MechanicKind::FluidHeat);
        let error = act(
            &mut state,
            mechanic,
            MechanicAction::FluidHeat(FluidHeatMechanicAction::SetFluid {
                fluid: String::new(),
            }),
        );
        assert!(matches!(error, Err(RuntimeError::InvalidValue(_))));

        // 种类不匹配拒绝：对 fluid-heat 机制发 fluid-fuel 动作
        let error = act(
            &mut state,
            mechanic,
            MechanicAction::FluidFuel(FluidFuelMechanicAction::SetFluid {
                fluid: "rocket-fuel".to_string(),
            }),
        );
        assert!(matches!(error, Err(RuntimeError::InvalidOperation(_))));
    }

    #[test]
    fn solar_actions_set_panel_and_accumulator() {
        let (mut state, project, factory) = state_with_factory();
        state
            .dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::MechanicList(MechanicListAction::Add {
                    kind: MechanicKind::Solar,
                }),
            })
            .unwrap();
        let mechanic = state.factory(project, factory).unwrap().mechanics[0].id;
        let act = |state: &mut RuntimeState, action: MechanicAction| {
            state.dispatch(AppMessage::Factory {
                project,
                factory,
                action: FactoryAction::Mechanic { mechanic, action },
            })
        };
        act(
            &mut state,
            MechanicAction::Solar(SolarMechanicAction::SetSolarPanel {
                solar_panel: IdWithQuality::new("solar-panel", "normal"),
            }),
        )
        .unwrap();
        act(
            &mut state,
            MechanicAction::Solar(SolarMechanicAction::SetAccumulator {
                accumulator: IdWithQuality::new("accumulator", "normal"),
            }),
        )
        .unwrap();
        let Mechanic::Solar(solar) =
            &state.factory(project, factory).unwrap().mechanics[0].mechanic
        else {
            panic!("expected solar mechanic");
        };
        assert_eq!(solar.solar_panel.id, "solar-panel");
        assert_eq!(solar.accumulator.id, "accumulator");

        // 种类不匹配拒绝：对 solar 机制发 reactor 动作
        let error = act(
            &mut state,
            MechanicAction::Reactor(ReactorMechanicAction::SetReactor {
                reactor: IdWithQuality::new("nuclear-reactor", "normal"),
            }),
        );
        assert!(matches!(error, Err(RuntimeError::InvalidOperation(_))));
    }

    #[test]
    fn undo_and_redo_universe_edit_emit_recompute_universe() {
        let (mut state, project, _factory) = state_with_factory();
        let added = state
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddUniverse {
                    name: "u".to_string(),
                },
            })
            .unwrap();
        let universe = added.created.universes[0];

        state
            .dispatch(AppMessage::Universe {
                project,
                universe,
                action: crate::message::UniverseAction::AddTarget {
                    flow: metatorio_core::LocatedDualVar {
                        location: metatorio_core::Location::Planet("nauvis".to_string()),
                        flow: DualVar::Item(IdWithQuality::new("iron-plate", "normal")),
                    },
                    amount: 10.0,
                },
            })
            .unwrap();

        let undone = state.undo().unwrap();
        assert!(
            undone.commands.iter().any(|c| matches!(
                c,
                RuntimeCommand::RecomputeUniverse {
                    project: p,
                    universe: u
                } if *p == project && *u == universe
            )),
            "撤销宇宙工厂编辑应触发 RecomputeUniverse: {:?}",
            undone.commands
        );

        let redone = state.redo().unwrap();
        assert!(
            redone.commands.iter().any(|c| matches!(
                c,
                RuntimeCommand::RecomputeUniverse {
                    project: p,
                    universe: u
                } if *p == project && *u == universe
            )),
            "重做宇宙工厂编辑应触发 RecomputeUniverse: {:?}",
            redone.commands
        );
    }

    #[test]
    fn import_projects_remaps_duplicate_factory_ids_and_preserves_next_id() {
        let (mut state, project, _factory) = state_with_factory();
        // 先新建再撤销，确保 next_id 高水位高于当前文档最大 ID
        state
            .dispatch(AppMessage::Project {
                project,
                action: ProjectAction::AddFactory {
                    name: "temp".to_string(),
                    template: FactoryTemplate::Empty,
                },
            })
            .unwrap();
        state.undo().unwrap();
        let high_water_before = state.ids.next;

        // 导入包含两个项目且各自含有相同 factory id 的文档
        let imported = AppDocument {
            schema_version: 2,
            projects: vec![
                ProjectDocument {
                    id: ProjectId(100),
                    name: "p1".to_string(),
                    factories: vec![FactoryDocument {
                        id: FactoryId(200),
                        name: "f1".to_string(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ProjectDocument {
                    id: ProjectId(101),
                    name: "p2".to_string(),
                    factories: vec![FactoryDocument {
                        id: FactoryId(200),
                        name: "f2".to_string(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
        };
        state.import_projects(&imported);

        let f_ids: Vec<FactoryId> = state
            .document()
            .projects
            .iter()
            .flat_map(|p| p.factories.iter().map(|f| f.id))
            .collect();
        let unique_f_ids: HashSet<FactoryId> = f_ids.iter().copied().collect();
        assert_eq!(
            f_ids.len(),
            unique_f_ids.len(),
            "工厂 ID 不应重复: {f_ids:?}"
        );
        assert!(state.ids.next >= high_water_before);
    }
}
