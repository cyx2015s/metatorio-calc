//! The paired fixtures use ambient and explicit addressing, in that order.
use metatorio_factorio_project::{FactoryDocument, ProjectDocument};

#[allow(dead_code)]
pub fn paired(project: &mut ProjectDocument) -> (&mut FactoryDocument, &mut FactoryDocument) {
    let [local, placed] = project.scopes.as_mut_slice() else {
        panic!("expected two factory orders");
    };
    (local, placed)
}
