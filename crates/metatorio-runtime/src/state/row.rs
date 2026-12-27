//! History stores an address. The value always comes from the committed
//! frame, even when an undo crosses several edits to the same cell.
use super::{AnalysisScope, DocumentCell, DocumentUpdate, MechanicId, ProjectId, read::ReadScope};

pub(super) type Address = (ProjectId, AnalysisScope, Row);
pub(super) type Key = (ProjectId, AnalysisScope, MechanicId);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Mechanic(usize),
    Scalar(DocumentCell),
    Table(Table),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Table {
    Targets,
    TargetExpressions,
    ExternalInputs,
}

impl Row {
    pub(super) fn table(self) -> Option<Table> {
        Some(match self {
            Self::Mechanic(_) => return None,
            Self::Table(table) => table,
            Self::Scalar(DocumentCell::Amount { .. }) => Table::Targets,
            Self::Scalar(DocumentCell::Penalty { .. }) => Table::ExternalInputs,
            Self::Scalar(DocumentCell::Constant { .. } | DocumentCell::Coefficient { .. }) => {
                Table::TargetExpressions
            }
        })
    }
}

pub(super) fn update(
    rows: ReadScope<'_>,
    (project, scope, row): Address,
    base: u64,
) -> Option<DocumentUpdate> {
    Some(match row {
        Row::Mechanic(index) => match scope {
            AnalysisScope::Factory(factory) => DocumentUpdate::FactoryRow {
                base,
                project,
                factory,
                index,
                entry: rows.factory_entry(index)?,
            },
            AnalysisScope::Universe(universe) => DocumentUpdate::UniverseRow {
                base,
                project,
                universe,
                index,
                entry: rows.universe_entry(index)?,
            },
        },
        Row::Table(table) => match scope {
            AnalysisScope::Factory(factory) => DocumentUpdate::FactoryTable {
                base,
                project,
                factory,
                table: rows.flow_table(table),
            },
            AnalysisScope::Universe(universe) => DocumentUpdate::UniverseTable {
                base,
                project,
                universe,
                table: rows.flow_table(table),
            },
        },
        Row::Scalar(cell) => {
            let value = match cell {
                DocumentCell::Amount { index, id } if rows.target_id(index)? == id => {
                    rows.target(index).2
                }
                DocumentCell::Penalty { index, id } if rows.external_input_id(index)? == id => {
                    rows.external_input(index).2
                }
                DocumentCell::Constant { index, id } if rows.expression_id(index)? == id => {
                    rows.expression_constant(index)?
                }
                DocumentCell::Coefficient {
                    index,
                    id,
                    term_index,
                    term,
                } if rows.expression_id(index)? == id
                    && rows.term_id(index, term_index)? == term =>
                {
                    rows.terms(index).nth(term_index)?.2
                }
                _ => return None,
            };
            if !value.is_finite() {
                return None;
            }
            DocumentUpdate::Scalar {
                base,
                project,
                scope,
                cell,
                value,
            }
        }
    })
}
