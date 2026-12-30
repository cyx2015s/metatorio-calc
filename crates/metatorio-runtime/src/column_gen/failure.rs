use super::{CargoRoutes, PricingGroup, pricing::pricing_group_io};
use crate::flow::FlowKey as Key;
use metatorio_core::{Context, DualVar, LocatedDualVar};
use metatorio_production::{BalanceModel, FailureReason};
use metatorio_solver::{AIndexSet, Error, IndexKey, Sparse};

/// A callback that failed or made an invalid proposal must never be
/// silently replaced by the budget verification fallback.
#[derive(Debug)]
pub(crate) enum Failure<I> {
    /// Input and extension errors carry their original code across both
    /// planning policies. They cannot become a budget retry or a missing flow.
    Input(crate::RuntimeError),
    /// A restricted matrix was not built or not verified. Only this
    /// variant may trigger a full budget replay. Backend status alone
    /// never certifies that every pending loadout and route was priced.
    Unresolved {
        reason: FailureReason,
        description: String,
    },
    Model {
        reason: FailureReason,
        description: String,
        no_provider: Vec<I>,
        no_consumer: Vec<I>,
    },
}

impl<I> From<crate::RuntimeError> for Failure<I> {
    fn from(error: crate::RuntimeError) -> Self {
        Self::Input(error)
    }
}

impl<I> Failure<I> {
    pub(super) fn pricing(message: String) -> Self {
        Self::Input(crate::RuntimeError::InvalidValue(message))
    }

    pub(super) fn into_error(
        self,
        diagnostic: impl FnOnce(FailureReason, String, Vec<I>, Vec<I>) -> crate::Diagnostic,
    ) -> crate::RuntimeError {
        let (reason, description, no_provider, no_consumer) = match self {
            Self::Input(error) => return error,
            Self::Unresolved {
                reason,
                description,
            } => (reason, description, Vec::new(), Vec::new()),
            Self::Model {
                reason,
                description,
                no_provider,
                no_consumer,
            } => (reason, description, no_provider, no_consumer),
        };
        crate::RuntimeError::Diagnostic(Box::new(diagnostic(
            reason,
            description,
            no_provider,
            no_consumer,
        )))
    }

    pub(super) fn model(reason: FailureReason, description: impl Into<String>) -> Self {
        Self::Model {
            reason,
            description: description.into(),
            no_provider: Vec::new(),
            no_consumer: Vec::new(),
        }
    }

    pub(super) fn unresolved(reason: FailureReason, description: impl Into<String>) -> Self {
        Self::Unresolved {
            reason,
            description: description.into(),
        }
    }

    pub(super) fn backend(error: impl std::fmt::Display) -> Self {
        Self::unresolved(FailureReason::Backend, error.to_string())
    }

    pub(super) fn invalid(error: impl std::fmt::Display) -> Self {
        Self::model(FailureReason::InvalidModel, error.to_string())
    }

    pub(super) fn unsupported(error: String) -> Self {
        Self::unresolved(FailureReason::UnsupportedModel, error)
    }

    pub(super) fn master(context: &str, error: Error) -> Self {
        Self::unresolved((&error).into(), format!("{context}: {error}"))
    }

    pub(super) fn assembly(context: &str, error: Error) -> Self {
        Self::unresolved(
            FailureReason::during_assembly(&error),
            format!("{context}: {error}"),
        )
    }
}

/// Phase I can price every step in a chain. Keep a directional hint only
/// if the active columns and all still-delayed families lack that direction.
/// An overestimate of possible support can only suppress a hint.
pub(super) struct Gaps<I> {
    providers: AIndexSet<I>,
    consumers: AIndexSet<I>,
}

impl<I: Key> Gaps<I> {
    pub(super) fn of<R: IndexKey>(
        active: BalanceModel<I, R>,
        prices: &Sparse<I>,
    ) -> Result<Self, Failure<I>> {
        let (mut providers, mut consumers) =
            active.phase_one_gaps(prices).map_err(Failure::backend)?;
        providers.retain(|k| !k.flow().internal());
        consumers.retain(|k| !k.flow().internal());
        Ok(Self {
            providers,
            consumers,
        })
    }

    pub(super) fn exclude_groups(
        &mut self,
        ctx: &Context<'_>,
        groups: &[PricingGroup],
        locate: impl Fn(DualVar) -> I,
    ) -> Result<(), Failure<I>> {
        for (i, group) in groups.iter().enumerate() {
            if self.providers.is_empty() && self.consumers.is_empty() {
                break;
            }
            if i.is_multiple_of(256) {
                crate::solve::check_solve_cancelled()?;
            }
            let (inputs, outputs) = pricing_group_io(group, ctx);
            for key in inputs {
                self.consumers.swap_remove(&locate(key));
            }
            for key in outputs {
                self.providers.swap_remove(&locate(key));
            }
        }
        Ok(())
    }

    pub(super) fn infeasible(self, notices: &[String]) -> Failure<I> {
        let mut message = String::from("当前候选范围内无可行解");
        for (label, keys) in [("无供给", &self.providers), ("无消耗", &self.consumers)] {
            if !keys.is_empty() {
                message.push_str(&format!("，{label}的流共 {} 项", keys.len()));
            }
        }
        Failure::Model {
            reason: FailureReason::Infeasible,
            description: crate::auto_plan::with_planning_notices(message, notices),
            no_provider: self.providers.into_iter().collect(),
            no_consumer: self.consumers.into_iter().collect(),
        }
    }
}

impl Gaps<LocatedDualVar> {
    pub(super) fn exclude_routes(
        &mut self,
        routes: &CargoRoutes,
        prices: &Sparse<LocatedDualVar>,
    ) -> Result<(), Failure<LocatedDualVar>> {
        for (key, &price) in prices {
            let gaps = if price > 0. {
                &mut self.providers
            } else {
                &mut self.consumers
            };
            if gaps.contains(key) {
                routes
                    .visit_direction(key, price > 0., |planet, item, route| {
                        if routes.can_offer(route, planet, item) {
                            gaps.swap_remove(key);
                        }
                        Ok(())
                    })
                    .map_err(Failure::backend)?;
            }
        }
        Ok(())
    }
}
