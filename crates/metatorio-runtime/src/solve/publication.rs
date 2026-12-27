//! Publication of worker results. Stamps and (only when required) a read
//! frame are taken together. Reports can finish a cold comparison outside
//! the host lock, while writes always finish it in the transaction.
use super::*;
use crate::{
    analysis::{AnalysisScope, AnalysisSnapshot},
    state::read::ReadSnapshot,
};

#[derive(Clone, Copy)]
pub(super) enum PlanSource<'a> {
    Factory(&'a SolveSnapshot),
    Universe(&'a UniverseSnapshot),
}

enum Check {
    Known(bool),
    Read {
        view: ReadSnapshot,
        compare_table: bool,
    },
}

impl<'a> PlanSource<'a> {
    fn inputs(self) -> (&'a ProjectSnapshot, AnalysisScope) {
        match self {
            Self::Factory(f) => (f, AnalysisScope::Factory(f.factory)),
            Self::Universe(u) => (u, AnalysisScope::Universe(u.universe_doc.id)),
        }
    }

    fn check(self, runtime: &Runtime, sealed: Option<InputVersion>, inspections: bool) -> Check {
        if sealed == Some(runtime.input_version()) {
            return Check::Known(true);
        }
        let (snapshot, scope) = self.inputs();
        let state = &runtime.state;
        let Some(live) = state.read_scope(snapshot.project, scope) else {
            return Check::Known(false);
        };
        let Some((_, installed, generation)) = state
            .project_context(snapshot.project)
            .ok()
            .and_then(|binding| runtime.installed(binding).ok())
        else {
            return Check::Known(false);
        };
        // Byte equality misses an input restored during the solve (ABA).
        if snapshot.target != Some(scope)
            || snapshot.session != runtime.workspace_id()
            || snapshot.revision > state.revision
            || live.planning_version() > snapshot.revision
            || generation != snapshot.context_generation
            || !Arc::ptr_eq(&installed.store, &snapshot.store)
        {
            return Check::Known(false);
        }
        // An extracted DTO can be edited without publishing a revision.
        let compare_table = sealed.is_none()
            || !live.unchanged_for_plan(
                snapshot.revision,
                snapshot.store.quality_order(),
                snapshot.project_doc.settings.quality_limit.as_deref(),
            );
        if compare_table || inspections {
            Check::Read {
                view: state.read_snapshot(),
                compare_table,
            }
        } else {
            Check::Known(true)
        }
    }

    fn same_inputs(self, view: &ReadSnapshot) -> bool {
        let (snapshot, scope) = self.inputs();
        // A local edit can be display-only (e.g. reordering prices). Compare
        // just this scope and its effective inputs, never a whole workspace.
        view.calculation_project(snapshot.project, Some(scope), &snapshot.store)
            .is_ok_and(|current| {
                !crate::settings::builtin_settings()
                    .changes(&current, None, &snapshot.project_doc, None)
                    .iter()
                    .any(|change| change.impact.planning())
            })
            && match self {
                Self::Factory(f) => view
                    .factory_document(f.project, f.factory)
                    .is_ok_and(|table| table.same_plan_source(&f.factory_doc)),
                Self::Universe(u) => view
                    .universe_document(u.project, u.universe_doc.id)
                    .is_ok_and(|table| table.same_plan_source(&u.universe_doc)),
            }
    }

    pub(super) fn current(self, runtime: &Runtime, sealed: Option<InputVersion>) -> bool {
        match self.check(runtime, sealed, false) {
            Check::Known(valid) => valid,
            Check::Read { view, .. } => self.same_inputs(&view),
        }
    }
}

impl AnalysisSnapshot {
    fn source(&self) -> PlanSource<'_> {
        match self {
            Self::Factory(f) => PlanSource::Factory(f),
            Self::Universe(u) => PlanSource::Universe(u),
        }
    }

    pub(crate) fn current_at(&self, runtime: &Runtime, sealed: Option<InputVersion>) -> bool {
        self.source().current(runtime, sealed)
    }

    pub(crate) fn check_at<'a>(
        &'a self,
        runtime: &Runtime,
        sealed: Option<InputVersion>,
        inspections: bool,
    ) -> impl FnOnce() -> bool + use<'a> {
        let source = self.source();
        let check = source.check(runtime, sealed, inspections);
        move || match check {
            Check::Known(valid) => valid,
            Check::Read {
                view,
                compare_table,
            } => {
                (!compare_table || source.same_inputs(&view))
                    && (!inspections || self.inspections_match(&view))
            }
        }
    }
}
