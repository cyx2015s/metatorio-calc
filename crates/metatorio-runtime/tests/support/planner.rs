//! Pin the host before it freezes a task. No global flags or worker-local
//! state: both runs keep the same solver, candidate and pricing providers.
use metatorio_games::Preference;
use metatorio_runtime::{Runtime, solve::planning::Planning};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanMode {
    Optimized,
    Physical,
}

impl PlanMode {
    pub fn install(self, runtime: &mut Runtime) {
        let (expected, preference) = match self {
            Self::Optimized => ("optimize", Preference::Default),
            Self::Physical => ("physical", Preference::Provider("physical".into())),
        };
        let mut games = runtime.games().clone();
        games
            .set_preference("factorio", "plan", preference)
            .unwrap();
        runtime.install_games(games).unwrap();
        assert_eq!(
            runtime.games().select::<Planning>(None).unwrap().id(),
            expected
        );
    }
}

/// These fixtures compare the same order at one site and in a local factory.
/// Keep both borrows together, even when their numeric IDs coincide.
#[allow(dead_code)]
pub fn paired(
    project: &mut metatorio_runtime::ProjectDocument,
) -> (
    &mut metatorio_runtime::FactoryDocument,
    &mut metatorio_runtime::UniverseDocument,
) {
    use metatorio_runtime::StoredScope::{Factory, Universe};
    match project.scopes.as_mut_slice() {
        [Factory(f), Universe(u)] | [Universe(u), Factory(f)] => (f, u),
        _ => panic!("expected a factory and a universe"),
    }
}
