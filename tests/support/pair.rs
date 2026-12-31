//! Mutate both versions of a test order regardless of layout or numeric IDs.
use metatorio_runtime::{FactoryDocument, ProjectDocument, StoredScope, UniverseDocument};

#[allow(dead_code)]
pub fn paired(project: &mut ProjectDocument) -> (&mut FactoryDocument, &mut UniverseDocument) {
    use StoredScope::{Factory, Universe};
    match project.scopes.as_mut_slice() {
        [Factory(f), Universe(u)] | [Universe(u), Factory(f)] => (f, u),
        _ => panic!("expected a factory and a universe"),
    }
}
