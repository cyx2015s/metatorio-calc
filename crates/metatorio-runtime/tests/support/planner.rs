//! Pin the host before it freezes a task. No global flags or worker-local
//! state: both runs keep the same solver, candidate and pricing providers.
use metatorio_factorio_engine::planning::Planning;
use metatorio_games::Preference;
use metatorio_runtime::Runtime;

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

#[path = "../../../../tests/support/pair.rs"]
mod pair;
#[allow(unused_imports)]
pub use pair::paired;
