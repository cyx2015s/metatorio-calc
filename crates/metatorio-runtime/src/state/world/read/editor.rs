//! A full publication, a paged read and a table delta must agree. Bind
//! resource columns by the table's actual ID type, never by the first row.
use super::*;
use crate::{
    editor::{ExpressionRow, ProductionTable, SiteRow},
    flow::FlowKey,
};
use metatorio_core::LocatedDualVar;

/// Slice the ordered entity IDs *before* decoding components. The editor
/// and its pages use identical role names, including explicit null values.
/// Only a whole-file read can populate the frozen file-entry cache.
struct TableRead<'a> {
    world: &'a World,
    owner: Entity,
    window: std::ops::Range<usize>,
}

impl<'a> read::ReadScope<'a> {
    /// The range applies to each collection separately. A target
    /// expression and its terms always remain together.
    pub fn editor_page(self, window: std::ops::Range<usize>) -> impl serde::Serialize + 'a {
        TableRead {
            world: self.w,
            owner: self.id,
            window,
        }
    }
}

impl serde::Serialize for TableRead<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match scope_key(self.world, self.owner) {
            AnalysisScope::Factory(_) => self.editor::<FactoryId>().serialize(serializer),
            AnalysisScope::Universe(_) => self.editor::<UniverseId>().serialize(serializer),
        }
    }
}

impl<'a> TableRead<'a> {
    fn full(world: &'a World, owner: Entity) -> Self {
        Self {
            world,
            owner,
            window: 0..usize::MAX,
        }
    }

    fn selected<K: Key>(&self) -> impl ExactSizeIterator<Item = Entity> + '_ {
        let children = order::<K>(self.world, self.owner);
        children
            .get(self.window.start..self.window.end.min(children.len()))
            .unwrap_or_default()
            .iter()
            .copied()
    }

    fn targets<F: FlowKey>(&self) -> Vec<SiteRow<FlowTarget>> {
        let read = self.world.reader::<FlowTarget<F>>();
        self.selected::<TargetId>()
            .map(|id| {
                let target = read(id).expect("committed target");
                SiteRow {
                    location: target.flow.location().cloned(),
                    row: FlowTarget {
                        id: target.id,
                        flow: target.flow.flow().clone(),
                        amount: target.amount,
                    },
                }
            })
            .collect()
    }

    fn inputs<F: FlowKey>(&self) -> Vec<SiteRow<ExternalInput>> {
        let read = self.world.reader::<ExternalInput<F>>();
        self.selected::<ExternalInputId>()
            .map(|id| {
                let input = read(id).expect("committed price");
                SiteRow {
                    location: input.flow.location().cloned(),
                    row: ExternalInput {
                        id: input.id,
                        flow: input.flow.flow().clone(),
                        penalty: input.penalty,
                    },
                }
            })
            .collect()
    }

    fn expressions<F: FlowKey>(&self) -> Vec<ExpressionRow> {
        let read = self.world.reader::<TargetTerm<F>>();
        self.selected::<TargetExpressionId>()
            .map(|id| ExpressionRow {
                id: *part(self.world, id),
                constant: part::<rows::Constant>(self.world, id).0,
                terms: nodes::<TargetTermId>(self.world, id)
                    .map(|id| {
                        let term = read(id).expect("committed term");
                        SiteRow {
                            location: term.flow.location().cloned(),
                            row: TargetTerm {
                                id: term.id,
                                flow: term.flow.flow().clone(),
                                coefficient: term.coefficient,
                            },
                        }
                    })
                    .collect(),
            })
            .collect()
    }

    fn editor<I: TableId>(&self) -> ProductionTable<I> {
        let (w, id) = (self.world, self.owner);
        let c = part::<rows::Constraints>(w, id);
        ProductionTable {
            id: *part(w, id),
            name: part::<Title>(w, id).0.clone(),
            overrides: builtin_settings()
                .overrides(w, id)
                .expect("committed settings"),
            inspection_settings: InspectionSettings::read(w, id),
            settings: w.get(id).cloned(),
            strict_source: c.strict_source,
            strict_sink: c.strict_sink,
            budgets: c.budgets.clone(),
            mechanics: self
                .selected::<MechanicId>()
                .map(row_reader(w))
                .map(ReadRow::editor_row)
                .collect(),
            targets: self.targets::<I::Flow>(),
            target_expressions: self.expressions::<I::Flow>(),
            external_inputs: self.inputs::<I::Flow>(),
        }
    }

    fn table<F: FlowKey>(&self, table: row::Table) -> DocumentTable {
        match table {
            row::Table::Targets => DocumentTable::Targets(self.targets::<F>()),
            row::Table::TargetExpressions => {
                DocumentTable::TargetExpressions(self.expressions::<F>())
            }
            row::Table::ExternalInputs => DocumentTable::ExternalInputs(self.inputs::<F>()),
        }
    }
}

impl ReadScope<'_> {
    pub(in crate::state) fn flow_table(self, table: row::Table) -> DocumentTable {
        let view = TableRead::full(self.w, self.id);
        match scope_key(self.w, self.id) {
            AnalysisScope::Factory(_) => view.table::<DualVar>(table),
            AnalysisScope::Universe(_) => view.table::<LocatedDualVar>(table),
        }
    }
}

impl DocumentWorld {
    /// A live document is never round-tripped through its disk representation.
    pub(in crate::state) fn editor_document(&self) -> crate::editor::EditorDocument {
        let w = &self.w;
        let table = |id| TableRead::full(w, id);
        let projects = nodes::<ProjectId>(w, self.root)
            .map(|id| {
                let factories = nodes::<FactoryId>(w, id)
                    .map(table)
                    .map(|t| t.editor::<FactoryId>())
                    .collect();
                let universes = nodes::<UniverseId>(w, id)
                    .map(table)
                    .map(|t| t.editor::<UniverseId>())
                    .collect();
                rows::read_project(w, id, factories, universes)
            })
            .collect();
        crate::editor::EditorDocument { projects }
    }
}
