//! A full publication, a paged read and a table delta must agree. Bind
//! one set of resource and value columns, including for an empty page.
use super::*;
use crate::editor::{ExpressionRow, ProductionTable, SiteRow};
use metatorio_core::resource::Resource;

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
        self.editor().serialize(serializer)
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

    fn targets(&self) -> Vec<SiteRow<FlowTarget>> {
        let w = self.world;
        self.selected::<TargetId>()
            .map(|e| {
                let key = part::<Resource>(w, e);
                SiteRow {
                    location: key.location.clone(),
                    dimensions: key.dimensions.clone(),
                    row: FlowTarget {
                        id: *part(w, e),
                        flow: key.flow.clone(),
                        amount: part::<rows::Amount>(w, e).0,
                    },
                }
            })
            .collect()
    }

    fn inputs(&self) -> Vec<SiteRow<ExternalInput>> {
        let w = self.world;
        self.selected::<ExternalInputId>()
            .map(|e| {
                let key = part::<Resource>(w, e);
                SiteRow {
                    location: key.location.clone(),
                    dimensions: key.dimensions.clone(),
                    row: ExternalInput {
                        id: *part(w, e),
                        flow: key.flow.clone(),
                        penalty: part::<rows::Penalty>(w, e).0,
                    },
                }
            })
            .collect()
    }

    fn expressions(&self) -> Vec<ExpressionRow> {
        let w = self.world;
        self.selected::<TargetExpressionId>()
            .map(|id| ExpressionRow {
                id: *part(w, id),
                constant: part::<rows::Constant>(w, id).0,
                terms: nodes::<TargetTermId>(w, id)
                    .map(|e| {
                        let key = part::<Resource>(w, e);
                        SiteRow {
                            location: key.location.clone(),
                            dimensions: key.dimensions.clone(),
                            row: TargetTerm {
                                id: *part(w, e),
                                flow: key.flow.clone(),
                                coefficient: part::<rows::Coefficient>(w, e).0,
                            },
                        }
                    })
                    .collect(),
            })
            .collect()
    }

    fn editor(&self) -> ProductionTable {
        let (w, id) = (self.world, self.owner);
        let c = part::<rows::Constraints>(w, id);
        let settings = part::<metatorio_factorio_model::FactoryEnvironment>(w, id);
        ProductionTable {
            id: *part(w, id),
            name: part::<Title>(w, id).0.clone(),
            overrides: builtin_settings()
                .overrides(w, id)
                .expect("committed settings"),
            inspection_settings: InspectionSettings::read(w, id),
            settings: settings.clone(),
            default_location: settings.default_location(),
            discover_sites: c.discover_sites,
            strict_source: c.strict_source,
            strict_sink: c.strict_sink,
            budgets: c.budgets.clone(),
            mechanics: self
                .selected::<MechanicId>()
                .map(row_reader(w))
                .map(ReadRow::editor_row)
                .collect(),
            targets: self.targets(),
            target_expressions: self.expressions(),
            external_inputs: self.inputs(),
        }
    }
}

impl ReadScope<'_> {
    pub(in crate::state) fn flow_table(self, table: row::Table) -> DocumentTable {
        let view = TableRead::full(self.w, self.id);
        match table {
            row::Table::Targets => DocumentTable::Targets(view.targets()),
            row::Table::TargetExpressions => DocumentTable::TargetExpressions(view.expressions()),
            row::Table::ExternalInputs => DocumentTable::ExternalInputs(view.inputs()),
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
                let scopes = nodes::<FactoryId>(w, id)
                    .map(table)
                    .map(|t| t.editor())
                    .collect();
                let plans =
                    w.get::<rows::ProjectPlans>(id)
                        .map(|plans| crate::editor::ProcessSummary {
                            revision: guard::deps(w, id).inventory,
                            providers: plans
                                .requirements()
                                .map(|(k, v)| (k.to_owned(), v))
                                .collect(),
                        });
                rows::read_project(w, id, scopes, plans)
            })
            .collect();
        crate::editor::EditorDocument { projects }
    }
}
