//! Rust callers can construct data which the JSON decoder cannot produce.
//! Check the borrowed file payload before installing entities or replacing a
//! file. Keep placeholders, disabled drafts and opaque inspector text intact.
use super::{FactoryDocument, ProjectDocument};
use crate::document::annotations::RowBindings;
use crate::settings::builtin_settings;
use metatorio_factorio_model::{
    RuntimeError,
    validate::{check_numbers, validate_finite},
};
use metatorio_factorio_model::{budget::Budget, validate::persisted_flow};

impl ProjectDocument {
    pub(crate) fn validate_persisted(&self) -> Result<RowBindings, RuntimeError> {
        self.check_import(false)
    }

    pub(crate) fn check_import(&self, legacy_lists: bool) -> Result<RowBindings, RuntimeError> {
        builtin_settings().check_persisted_defaults(self)?;
        for scope in &self.scopes {
            scope.check_storage(legacy_lists).map_err(|e| {
                RuntimeError::InvalidValue(format!("项目 #{} 工厂 #{}：{e}", self.id.0, scope.id.0))
            })?;
        }
        RowBindings::check(self)
    }
}

impl FactoryDocument {
    fn check_storage(&self, legacy_lists: bool) -> Result<(), RuntimeError> {
        if self.settings.location.is_some() {
            if self.settings.planet.is_some() {
                return Err(RuntimeError::InvalidValue(
                    "工厂不能同时声明 location 和旧版 planet".into(),
                ));
            }
            self.settings
                .environment()
                .check()
                .map_err(RuntimeError::InvalidValue)?;
        }
        builtin_settings().validate_layer(&self.overrides)?;
        Budget::validate_persisted(&self.budgets)?;
        if !legacy_lists {
            self.check_unique_resources()?;
        }
        let at = |table: &str, i: usize, error: RuntimeError| {
            RuntimeError::InvalidValue(format!("{table}[{i}]：{error}"))
        };
        for (i, row) in self.targets.iter().enumerate() {
            persisted_flow(&row.flow.flow)
                .and_then(|_| validate_finite("amount", row.amount))
                .map_err(|e| at("targets", i, e))?;
        }
        for (i, row) in self.external_inputs.iter().enumerate() {
            persisted_flow(&row.flow.flow)
                .and_then(|_| validate_finite("penalty", row.penalty))
                .map_err(|e| at("external_inputs", i, e))?;
        }
        for (i, expr) in self.target_expressions.iter().enumerate() {
            validate_finite("constant", expr.constant)
                .map_err(|e| at("target_expressions", i, e))?;
            for (j, term) in expr.terms.iter().enumerate() {
                persisted_flow(&term.flow.flow)
                    .and_then(|_| validate_finite("coefficient", term.coefficient))
                    .map_err(|e| at("target_expressions", i, at("terms", j, e)))?;
            }
        }
        for (i, row) in self.mechanics.iter().enumerate() {
            check_numbers(row.mechanic.components()).map_err(|e| at("mechanics", i, e))?;
        }
        Ok(())
    }
}
