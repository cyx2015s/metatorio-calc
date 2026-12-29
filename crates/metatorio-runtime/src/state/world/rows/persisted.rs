//! Rust callers can construct data which the JSON decoder cannot produce.
//! Check the borrowed file payload before installing entities or replacing a
//! file. Keep placeholders, disabled drafts and opaque inspector text intact.
use super::*;
use crate::{
    analysis::Budget, document::annotations::RowBindings, flow::FlowKey, validate::persisted_flow,
};

impl ProjectDocument {
    pub(crate) fn validate_persisted(&self) -> Result<RowBindings, RuntimeError> {
        builtin_settings().check_persisted_defaults(self)?;
        for f in &self.factories {
            f.table_data()
                .check_storage(false, |m| Some(&m.mechanic))
                .map_err(|e| {
                    RuntimeError::InvalidValue(format!("项目 #{} 工厂 #{}：{e}", self.id.0, f.id.0))
                })?;
        }
        for u in &self.universes {
            u.table_data()
                .check_storage(true, |m| match &m.mechanic {
                    LocatedMechanic::Local(local) => Some(&local.mechanic),
                    LocatedMechanic::RocketExport(_) | LocatedMechanic::OrbitalDrop(_) => None,
                })
                .map_err(|e| {
                    RuntimeError::InvalidValue(format!(
                        "项目 #{} 宇宙工厂 #{}：{e}",
                        self.id.0, u.id.0
                    ))
                })?;
        }
        RowBindings::check(self)
    }
}

impl<M, F: FlowKey> Contents<'_, M, F> {
    fn check_storage(
        &self,
        located: bool,
        local: impl Fn(&M) -> Option<&LocalActivity>,
    ) -> Result<(), RuntimeError> {
        builtin_settings().validate_layer(self.overrides)?;
        Budget::validate_persisted(self.budgets, located)?;
        let at = |table: &str, i: usize, error: RuntimeError| {
            RuntimeError::InvalidValue(format!("{table}[{i}]：{error}"))
        };
        for (i, row) in self.targets.iter().enumerate() {
            persisted_flow(row.flow.flow())
                .and_then(|_| validate_finite("amount", row.amount))
                .map_err(|e| at("targets", i, e))?;
        }
        for (i, row) in self.external_inputs.iter().enumerate() {
            persisted_flow(row.flow.flow())
                .and_then(|_| validate_finite("penalty", row.penalty))
                .map_err(|e| at("external_inputs", i, e))?;
        }
        for (i, expr) in self.target_expressions.iter().enumerate() {
            validate_finite("constant", expr.constant)
                .map_err(|e| at("target_expressions", i, e))?;
            for (j, term) in expr.terms.iter().enumerate() {
                persisted_flow(term.flow.flow())
                    .and_then(|_| validate_finite("coefficient", term.coefficient))
                    .map_err(|e| at("target_expressions", i, at("terms", j, e)))?;
            }
        }
        for (i, row) in self.mechanics.iter().enumerate() {
            let Some(row) = local(row) else { continue };
            check_numbers(row.components()).map_err(|e| at("mechanics", i, e))?;
        }
        Ok(())
    }
}

pub(in crate::state::world) fn check_numbers(
    parts: metatorio_core::mechanic::MechanicComponents<'_>,
) -> Result<(), RuntimeError> {
    if let Some(&Some(heat)) = parts.heat {
        validate_finite("heat_temperature", heat)?;
    }
    if let Some(config) = parts.modules {
        for (i, tower) in config.beacons.iter().enumerate() {
            validate_finite("share", tower.share)
                .map_err(|e| RuntimeError::InvalidValue(format!("beacons[{i}]：{e}")))?;
        }
    }
    Ok(())
}
