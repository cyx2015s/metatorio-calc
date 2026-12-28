//! Net effect of a native editor's proposal. It can issue several ordinary
//! commands on one scope and attach annotations to its rows. Comparing the
//! authored components avoids publishing speculative IDs, guard versions,
//! derived indices or a new history branch for an edit that cancelled itself.
use super::rows::{Constant, Constraints};
use super::*;
use crate::settings::live_changes;

impl RuntimeState {
    pub(crate) fn unchanged_proposal(
        &self,
        base: &Self,
        project: ProjectId,
        scope: AnalysisScope,
    ) -> Result<bool, RuntimeError> {
        // A single successful command has already passed the reducer's
        // no-op check. Only compositions can cancel across publications.
        if self.revision() == base.revision() {
            return Ok(true);
        }
        if self.revision() == base.revision().wrapping_add(1) {
            return Ok(false);
        }

        let id = base.world.owner(project, Some(scope))?;
        let a = base.world();
        let b = self.world();
        if self.world.owner(project, Some(scope))? != id
            || a.get::<Title>(id) != b.get::<Title>(id)
            || a.get::<Constraints>(id) != b.get::<Constraints>(id)
            || a.get::<crate::FactoryEnvironment>(id) != b.get::<crate::FactoryEnvironment>(id)
            || live_changes(a, b, id, None)?.0
            || InspectionSettings::read(a, id) != InspectionSettings::read(b, id)
        {
            return Ok(false);
        }
        // Link order and live entity identity are both authored facts.
        // Comparing a column only visits its detached pages. Third-party
        // row annotations include their opaque payload and linked handles.
        Ok(a.same_components::<Links<MechanicId>>(b)
            && a.same_components::<Enabled>(b)
            && a.same_components::<Location>(b)
            && mechanism::same_columns(a, b)
            && a.same_components::<RowAnnotations>(b)
            && a.same_components::<Links<ExternalInputId>>(b)
            && a.same_components::<Links<TargetId>>(b)
            && a.same_components::<Links<TargetExpressionId>>(b)
            && a.same_components::<Links<TargetTermId>>(b)
            && a.same_components::<Constant>(b)
            && match scope {
                AnalysisScope::Factory(_) => same_flows::<metatorio_core::DualVar>(a, b),
                AnalysisScope::Universe(_) => same_flows::<metatorio_core::LocatedDualVar>(a, b),
            })
    }
}

fn same_flows<F: PartialEq + Send + Sync + 'static>(a: &World, b: &World) -> bool {
    a.same_components::<ExternalInput<F>>(b)
        && a.same_components::<FlowTarget<F>>(b)
        && a.same_components::<TargetTerm<F>>(b)
}
