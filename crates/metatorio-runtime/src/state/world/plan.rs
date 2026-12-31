//! Match optimizer and frontier requests against the working World.
//! Selection is by physical configuration. File IDs are never used to
//! resolve a selected row a second time (older files may reuse an ID).
use super::*;
use crate::analysis::{Candidate, PlanEntry};
use crate::auto_plan::existing::{self, Index};
use metatorio_core::{Context, GameState};
use read::{ReadContent, ReadRow, ReadScope};

/// A solver describes physically resolved sites. A direct Rust proposal
/// describes the placement its author wants written to the table.
pub(crate) enum PlacementPolicy {
    Preserve,
    FollowDefault,
}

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
        scope: FactoryId,
        plan: &[impl PlanEntry],
        store: &PrototypeStore,
        limits: Option<crate::BudgetEdit>,
        placement: PlacementPolicy,
    ) -> Result<DispatchResult, RuntimeError> {
        let mut edit = self.transaction();
        let rows = edit.install_plan(project, scope, plan, store, placement, limits.as_ref())?;
        let mut label = "自动规划";
        let mut changed = rows.changed;
        if let Some(limits) = limits {
            crate::validate::validate_budgets(store, &limits.budgets)?;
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
    fn check_proposal(
        self,
        store: &PrototypeStore,
        default: Option<&Location>,
    ) -> Result<(), RuntimeError> {
        match self.content {
            ReadContent::Local(row) => {
                rows::check_numbers(row)?;
                if let Some(location) = self.location {
                    crate::validate::validate_location(Some(store), location)?;
                }
                metatorio_core::expand::installation(store, row.process, self.location.or(default))
                    .map_err(RuntimeError::InvalidValue)?;
                crate::validate::proposed_components(store, self.id, row)
            }
            ReadContent::Cargo(_, item, platform) => crate::validate::cargo(
                Some(store),
                metatorio_core::OrbitalLink {
                    ground: self.location.expect("cargo site"),
                    platform,
                },
                item,
            ),
        }
    }
}

impl<'a> Candidate<'a> {
    fn row(self, id: MechanicId) -> ReadRow<'a> {
        let (location, content) = self.parts();
        ReadRow {
            id,
            enabled: true,
            location,
            content,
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
fn select<M: PlanEntry>(
    ctx: &Context<'_>,
    scope: ReadScope<'_>,
    plan: &[M],
    preserve: bool,
    default: Option<&Location>,
) -> Selection {
    let lookup = |index: &Index<'_, M>, row: ReadRow<'_>| {
        let site = row.location.or(default);
        index.find_by(row.content.bucket(site).saved(ctx.prototype), |m| {
            m.candidate().matches(ctx, site, row.content)
        })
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
    fn install_plan(
        &mut self,
        project: ProjectId,
        target: FactoryId,
        plan: &[impl PlanEntry],
        store: &PrototypeStore,
        placement: PlacementPolicy,
        limits: Option<&crate::BudgetEdit>,
    ) -> Result<Applied, RuntimeError> {
        let owner = self.world.owner(project, Some(target))?;
        let rows = ReadScope::at(&self.world, owner);
        let preserve = *rows.setting::<crate::settings::fields::PreserveExistingMechanics>()?;
        crate::validate::scope_profile(store, rows, preserve)?;
        if store.restrictions().is_some() {
            for choice in plan {
                let (site, content) = choice.candidate().parts();
                crate::validate::check_profile_selection(store, None, site, content)?;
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
        let site = rows.factory_environment();
        crate::solve::apply_environment_to_game_state(
            store,
            &mut game,
            site.planet.as_deref(),
            site.surface.as_deref(),
        );
        let ctx = Context::new(store, &game);
        let default = site.default_location();
        // Solver selections already carry physical coordinates. Only a
        // caller supplying relative entries needs a borrowed normalization.
        // Matching never rewrites the original World placement.
        let selection =
            if default.is_some() && plan.iter().any(|m| m.candidate().parts().0.is_none()) {
                let bound = plan
                    .iter()
                    .map(|m| m.candidate().at_default(default.as_ref()))
                    .collect::<Vec<_>>();
                select(&ctx, rows, &bound, preserve, default.as_ref())
            } else {
                select(&ctx, rows, plan, preserve, default.as_ref())
            };
        // A fixed order at the same physical site makes the intention
        // ambiguous. Keep that site explicit rather than moving its supply
        // chain when the user changes the default later.
        let follow = matches!(placement, PlacementPolicy::FollowDefault)
            && default.as_ref().is_some_and(|home| {
                !rows
                    .balance_keys()
                    .any(|k| k.location.as_ref() == Some(home))
                    && !limits
                        .map_or(rows.budgets(), |e| e.budgets.as_slice())
                        .iter()
                        .flat_map(|b| b.metric.locations())
                        .any(|site| site == home)
            });
        let mut result = Applied::default();
        let mut spawn = |edit: &mut Self, index: usize| {
            let id = edit.allocate_id();
            result.created.push(id);
            let mut row = plan[index].candidate().row(id);
            if follow
                && row.location == default.as_ref()
                && let ReadContent::Local(fields) = row.content
                && fields.process.is_none_or(|key| {
                    metatorio_core::Processes::active(store)
                        .by_key(key)
                        .is_some_and(|mode| mode.required_site().is_none())
                })
            {
                row.location = None;
            }
            row.spawn(&mut edit.world.w, owner, edit.rev)
        };
        match selection {
            Selection::Append(indices) if indices.is_empty() => {}
            Selection::Append(indices) => {
                let mut order = order::<MechanicId>(self.ecs(), owner).to_vec();
                for i in indices {
                    let e = spawn(self, i);
                    order.push(e);
                    quality::add_row(&mut self.world.w, owner, e);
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
                            read(current[i]).check_proposal(store, default.as_ref())?;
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
                    self.replace_selected(owner, selected, spawn);
                }
                result.changed = !exact || !enable.is_empty();
            }
        }
        if !result.created.is_empty() {
            let read = read::row_reader(self.ecs());
            for &id in &result.created {
                let (_, row) = lookup(self.ecs(), owner, id).expect("newly installed row");
                read(row).check_proposal(store, default.as_ref())?;
            }
        }
        if result.changed {
            self.rows_changed(owner, true);
        }
        if !part::<rows::Constraints>(self.ecs(), owner).strict_source {
            result.changed |=
                self.change_constraints(project, target, |c| replace(&mut c.strict_source, true))?;
        }
        Ok(result)
    }

    fn replace_selected(
        &mut self,
        owner: Entity,
        selected: Vec<Option<usize>>,
        mut spawn: impl FnMut(&mut Self, usize) -> Entity,
    ) {
        let mut old: Vec<_> = nodes::<MechanicId>(self.ecs(), owner).map(Some).collect();
        let mut order = Vec::with_capacity(selected.len());
        for (index, existing) in selected.into_iter().enumerate() {
            let entity = match existing {
                Some(i) => old[i].take().expect("one request per selected entity"),
                None => spawn(self, index),
            };
            order.push(entity);
        }
        let w = &mut self.world.w;
        for e in old.into_iter().flatten() {
            assert!(w.despawn(e));
        }
        set_order::<MechanicId>(w, owner, order);
        quality::rebuild(w, owner, true, false);
    }
}
