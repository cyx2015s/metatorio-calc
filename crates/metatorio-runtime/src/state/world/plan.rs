//! Match optimizer and frontier requests against the working World.
//! Selection is by physical configuration. File IDs are never used to
//! resolve a selected row a second time (older files may reuse an ID).
use super::*;
use crate::auto_plan::existing::{self, Bucket, Configuration, Index};
use metatorio_core::{Context, GameState};
use read::{ReadContent, ReadRow, ReadScope};

#[derive(Default)]
struct Applied {
    changed: bool,
    created: Vec<MechanicId>,
}

impl RuntimeState {
    /// 自动规划按严格供给求解。行选择、严格供给和前沿折点的预算
    /// 共享同一个工作副本，任何一项失败都不能留下历史或输出命令。
    pub(crate) fn commit_plan(
        &mut self,
        project: ProjectId,
        plan: ProductionPlan,
        store: &PrototypeStore,
        limits: Option<crate::BudgetEdit>,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let (scope, rows, mut label) = match plan {
            ProductionPlan::Factory(id, plan) => (
                AnalysisScope::Factory(id),
                edit.install_factory_plan(project, id, plan, store)?,
                "自动规划",
            ),
            ProductionPlan::Universe(id, plan) => (
                AnalysisScope::Universe(id),
                edit.install_universe_plan(project, id, plan, store)?,
                "宇宙自动规划",
            ),
        };
        let mut changed = rows.changed;
        if let Some(limits) = limits {
            crate::validate::validate_budgets(
                store,
                &limits.budgets,
                matches!(scope, AnalysisScope::Universe(_)),
            )?;
            changed |= edit.set_budgets(project, scope, limits)?;
            label = "应用工厂预算与前沿方案";
        }
        let mut outcome = Outcome::solve_if(changed, project, scope);
        outcome.created.mechanics = rows.created;
        edit.commit_edit(outcome, label, Some(store))
    }
}

impl<'a> ReadRow<'a> {
    // An explicit Rust proposal can carry non-JSON numbers or a transport
    // that the normal editor would reject. Inspect only new or reactivated
    // rows, before publishing the branch. Retained legacy drafts stay intact.
    fn check_proposal(self, store: &PrototypeStore) -> Result<(), RuntimeError> {
        match self.content {
            ReadContent::Local(row) => {
                rows::check_numbers(row)?;
                if let Some(location) = self.location {
                    crate::validate::validate_location(Some(store), location)?;
                }
                crate::validate::proposed_components(store, self.id, row)
            }
            ReadContent::RocketExport(item) | ReadContent::OrbitalDrop(item) => {
                crate::validate::cargo(Some(store), self.location.expect("cargo site"), item)
            }
        }
    }

    pub(super) fn matches_located(self, m: &LocatedMechanic) -> bool {
        match (m, self.content) {
            (LocatedMechanic::Local(m), ReadContent::Local(row)) => {
                self.location == Some(&m.location) && row == m.mechanic.components()
            }
            (LocatedMechanic::RocketExport(m), ReadContent::RocketExport(row))
            | (LocatedMechanic::OrbitalDrop(m), ReadContent::OrbitalDrop(row)) => {
                self.location == Some(&m.location) && row == &m.item
            }
            _ => false,
        }
    }

    fn bucket(self) -> Bucket<'a> {
        match self.content {
            ReadContent::Local(local) => existing::local(local, self.location),
            ReadContent::RocketExport(item) => Bucket::Export(self.location.expect("origin"), item),
            ReadContent::OrbitalDrop(item) => {
                Bucket::Drop(self.location.expect("destination"), item)
            }
        }
    }
}

enum Selection {
    Append(Vec<usize>),
    Replace {
        selected: Vec<Option<usize>>,
        enable: Vec<usize>,
    },
}

// Index only requests. The original table may be much larger than the
// selected set, and a single row may carry a very large physical loadout.
fn select<M: Configuration>(
    ctx: &Context<'_>,
    scope: ReadScope<'_>,
    plan: &[M],
    preserve: bool,
    matches: impl Fn(&Context<'_>, &M, ReadRow<'_>) -> bool,
) -> Selection {
    let lookup = |index: &Index<'_, M>, row: ReadRow<'_>| {
        index.find_by(row.bucket(), |m| matches(ctx, m, row))
    };
    if preserve {
        return Selection::Append(existing::missing(
            ctx,
            plan.iter().enumerate().map(|(i, m)| (m, i)),
            scope.rows().filter(|r| r.enabled),
            lookup,
        ));
    }
    let mut reserve = existing::reservations(ctx, plan, lookup);
    let mut selected = vec![None; plan.len()];
    let mut enable = Vec::new();
    let mut remaining = plan.len();
    // Prefer active twins, then disabled twins in their original order.
    // Only revisit the enabled column. Each physical row is read at most once.
    let enabled = scope.w.reader::<Enabled>();
    let read = read::row_reader(scope.w);
    let rows = order::<MechanicId>(scope.w, scope.id);
    'passes: for active in [true, false] {
        for (i, &entity) in rows.iter().enumerate() {
            if remaining == 0 {
                break 'passes;
            }
            if enabled(entity).expect("committed row").0 == active
                && let Some(request) = reserve(read(entity))
            {
                selected[request] = Some(i);
                remaining -= 1;
                if !active {
                    enable.push(i);
                }
            }
        }
    }
    Selection::Replace { selected, enable }
}

impl Edit<'_> {
    fn install_factory_plan(
        &mut self,
        project: ProjectId,
        factory: FactoryId,
        plan: Vec<LocalActivity>,
        store: &PrototypeStore,
    ) -> Result<Applied, RuntimeError> {
        let target = AnalysisScope::Factory(factory);
        let selection = self.selection(
            project,
            target,
            store,
            &plan,
            |store, m| crate::validate::check_profile_row(store, None, m),
            |ctx, m, r| {
                r.local()
                    .is_some_and(|row| row.same_operation(m.components(), ctx))
            },
        )?;
        self.publish_rows(project, target, store, plan, selection, |id, mechanic| {
            ReadRow::local_row(id, true, mechanic.components())
        })
    }

    fn install_universe_plan(
        &mut self,
        project: ProjectId,
        universe: UniverseId,
        plan: Vec<LocatedMechanic>,
        store: &PrototypeStore,
    ) -> Result<Applied, RuntimeError> {
        let target = AnalysisScope::Universe(universe);
        let selection = self.selection(
            project,
            target,
            store,
            &plan,
            |store, m| crate::validate::check_located_profile_row(store, None, m),
            |ctx, m, r| match (m, r.local()) {
                (LocatedMechanic::Local(s), Some(row)) => {
                    r.location == Some(&s.location)
                        && existing::same_at(ctx, &s.location, row, s.mechanic.components())
                }
                _ => r.matches_located(m),
            },
        )?;
        self.publish_rows(project, target, store, plan, selection, |id, mechanic| {
            ReadRow::located(id, true, mechanic)
        })
    }

    fn selection<M: Configuration>(
        &self,
        project: ProjectId,
        target: AnalysisScope,
        store: &PrototypeStore,
        plan: &[M],
        validate: impl Fn(&PrototypeStore, &M) -> Result<(), RuntimeError>,
        matches: impl Fn(&Context<'_>, &M, ReadRow<'_>) -> bool,
    ) -> Result<Selection, RuntimeError> {
        let owner = self.world.owner(project, Some(target))?;
        let rows = ReadScope::at(&self.world, owner);
        let preserve = *rows.setting::<crate::settings::fields::PreserveExistingMechanics>()?;
        crate::validate::scope_profile(store, rows, preserve)?;
        if store.restrictions().is_some() {
            for m in plan {
                validate(store, m)?;
            }
        }
        // Resolve the same physical defaults as planning, from this
        // transaction's effective settings. No productivity or research
        // walk is needed to compare the selected devices.
        let mut game = GameState {
            reactor_neighbours: rows
                .setting::<crate::settings::fields::ReactorNeighbours>()?
                .clone(),
            ..Default::default()
        };
        if let Some(site) = rows.factory_environment() {
            crate::solve::apply_environment_to_game_state(
                store,
                &mut game,
                site.planet.as_deref(),
                site.surface.as_deref(),
            );
        }
        Ok(select(
            &Context::new(store, &game),
            rows,
            plan,
            preserve,
            matches,
        ))
    }

    fn publish_rows<M>(
        &mut self,
        project: ProjectId,
        target: AnalysisScope,
        store: &PrototypeStore,
        plan: Vec<M>,
        selection: Selection,
        make: impl for<'a> Fn(MechanicId, &'a M) -> ReadRow<'a>,
    ) -> Result<Applied, RuntimeError> {
        let owner = self.world.owner(project, Some(target))?;
        let mut result = Applied::default();
        match selection {
            Selection::Append(indices) if indices.is_empty() => {}
            Selection::Append(indices) => {
                let mut order = order::<MechanicId>(self.ecs(), owner).to_vec();
                let mut wanted = indices.into_iter().peekable();
                for (i, m) in plan.into_iter().enumerate() {
                    if wanted.next_if_eq(&i).is_some() {
                        let id = self.allocate_id();
                        result.created.push(id);
                        let e = make(id, &m).spawn(&mut self.world.w, owner, self.rev);
                        order.push(e);
                        quality::add_row(&mut self.world.w, owner, e);
                    }
                }
                set_order::<MechanicId>(&mut self.world.w, owner, order);
                result.changed = true;
            }
            Selection::Replace { selected, enable } => {
                // An exact multiset keeps the user's order. A changed table
                // follows the proposal while retaining every matched entity.
                let current = order::<MechanicId>(self.ecs(), owner);
                let exact = selected.len() == current.len() && selected.iter().all(Option::is_some);
                if !enable.is_empty() {
                    {
                        let read = read::row_reader(self.ecs());
                        for &i in &enable {
                            read(current[i]).check_proposal(store)?;
                        }
                    }
                    if exact && let [i] = enable.as_slice() {
                        self.row = Some((project, target, row::Row::Mechanic(*i)));
                    }
                    let w = &mut self.world.w;
                    for &i in &enable {
                        let e = order::<MechanicId>(w, owner)[i];
                        w.insert(e, Enabled(true));
                        w.insert(e, Changed(self.rev));
                    }
                }
                if !exact {
                    result.created = self.replace_selected(owner, plan, selected, make);
                }
                result.changed = !exact || !enable.is_empty();
            }
        }
        if !result.created.is_empty() {
            let read = read::row_reader(self.ecs());
            for &id in &result.created {
                let (_, row) = lookup(self.ecs(), owner, id).expect("newly installed row");
                read(row).check_proposal(store)?;
            }
        }
        if result.changed {
            self.rows_changed(target, owner, true);
        }
        if !part::<rows::Constraints>(self.ecs(), owner).strict_source {
            result.changed |=
                self.change_constraints(project, target, |c| replace(&mut c.strict_source, true))?;
        }
        Ok(result)
    }

    fn replace_selected<M>(
        &mut self,
        owner: Entity,
        plan: Vec<M>,
        selected: Vec<Option<usize>>,
        make: impl for<'a> Fn(MechanicId, &'a M) -> ReadRow<'a>,
    ) -> Vec<MechanicId> {
        let mut old: Vec<_> = nodes::<MechanicId>(self.ecs(), owner).map(Some).collect();
        assert_eq!(selected.len(), plan.len());
        let mut created = Vec::new();
        let mut order = Vec::with_capacity(plan.len());
        for (m, index) in plan.into_iter().zip(selected) {
            let entity = if let Some(i) = index {
                old[i].take().expect("one request per selected entity")
            } else {
                let id = self.allocate_id();
                created.push(id);
                make(id, &m).spawn(&mut self.world.w, owner, self.rev)
            };
            order.push(entity);
        }
        let w = &mut self.world.w;
        for e in old.into_iter().flatten() {
            assert!(w.despawn(e));
        }
        set_order::<MechanicId>(w, owner, order);
        quality::rebuild(w, owner, true, false);
        created
    }
}
