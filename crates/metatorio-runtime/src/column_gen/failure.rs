use super::{PricingGroup, RouteIndex, pricing::pricing_group_io};
use metatorio_core::resource::FlowView;
use metatorio_core::{Context, Resource};
use metatorio_production::BalanceModel;
use metatorio_production::IndexKey;
use metatorio_solver::FailureReason;
use metatorio_solver::{AIndexSet, Error, Sparse};

/// A callback that failed or made an invalid proposal must never be
/// silently replaced by the budget verification fallback.
#[derive(Debug)]
pub(crate) enum Failure {
    /// Input and extension errors carry their original code across both
    /// planning policies. They cannot become a budget retry or a missing flow.
    Input(metatorio_factorio_project::RuntimeError),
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
        no_provider: Vec<Resource>,
        no_consumer: Vec<Resource>,
    },
}

impl From<metatorio_factorio_project::RuntimeError> for Failure {
    fn from(error: metatorio_factorio_project::RuntimeError) -> Self {
        Self::Input(error)
    }
}

impl Failure {
    pub(super) fn pricing(message: String) -> Self {
        Self::Input(metatorio_factorio_project::RuntimeError::InvalidValue(
            message,
        ))
    }

    pub(super) fn into_error(
        self,
        diagnostic: impl FnOnce(
            FailureReason,
            String,
            Vec<Resource>,
            Vec<Resource>,
        ) -> metatorio_factorio_project::Diagnostic,
    ) -> metatorio_factorio_project::RuntimeError {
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
        metatorio_factorio_project::RuntimeError::Diagnostic(Box::new(diagnostic(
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
pub(super) struct Gaps {
    providers: AIndexSet<Resource>,
    consumers: AIndexSet<Resource>,
}

impl Gaps {
    pub(super) fn of<R: IndexKey>(
        active: BalanceModel<Resource, R>,
        prices: &Sparse<Resource>,
    ) -> Result<Self, Failure> {
        let (mut providers, mut consumers) =
            active.phase_one_gaps(prices).map_err(Failure::backend)?;
        providers.retain(|k| !k.flow().internal());
        consumers.retain(|k| !k.flow().internal());
        Ok(Self {
            providers,
            consumers,
        })
    }

    pub(super) fn infeasible(self, notices: &[String]) -> Failure {
        let mut message = String::from("当前候选范围内无可行解");
        for (label, keys) in [("无供给", &self.providers), ("无消耗", &self.consumers)] {
            if !keys.is_empty() {
                message.push_str(&format!("，{label}的流共 {} 项", keys.len()));
            }
        }
        Failure::Model {
            reason: FailureReason::Infeasible,
            description: metatorio_factorio_candidates::with_planning_notices(message, notices),
            no_provider: self.providers.into_iter().collect(),
            no_consumer: self.consumers.into_iter().collect(),
        }
    }
}

impl Gaps {
    pub(super) fn exclude_groups(
        &mut self,
        ctx: &Context<'_>,
        groups: &[PricingGroup],
        site: Option<&metatorio_core::Location>,
    ) -> Result<(), Failure> {
        for (i, group) in groups.iter().enumerate() {
            if self.providers.is_empty() && self.consumers.is_empty() {
                break;
            }
            if i.is_multiple_of(256) {
                metatorio_factorio_project::check_solve_cancelled()?;
            }
            let (inputs, outputs) = pricing_group_io(group, ctx, site);
            for key in inputs {
                self.consumers.swap_remove(&key);
            }
            for key in outputs {
                self.providers.swap_remove(&key);
            }
        }
        Ok(())
    }

    pub(super) fn exclude_routes(
        &mut self,
        routes: &RouteIndex,
        prices: &Sparse<Resource>,
    ) -> Result<(), Failure> {
        for (key, &price) in prices {
            let gaps = if price > 0. {
                &mut self.providers
            } else {
                &mut self.consumers
            };
            if let Some(location) = key.location.as_ref()
                && gaps.contains(key)
            {
                let terminal = metatorio_core::expand::Terminal {
                    location,
                    dimensions: &key.dimensions,
                };
                routes
                    .visit_direction(terminal, &key.flow, price > 0., |_, _| {
                        gaps.swap_remove(key);
                        Ok(())
                    })
                    .map_err(Failure::backend)?;
            }
        }
        Ok(())
    }
}
