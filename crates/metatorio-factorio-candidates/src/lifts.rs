//! Whole-payload admission and the active lift grades. The model and
//! sparse pricer share these identities, including private freight ports.
use metatorio_core::{DualVar, dual_var::role as port, expand::launch_capacity};
use metatorio_data::{RocketSiloComponent, store::PrototypeStore};

struct Freight;

pub fn freight(capacity: f64) -> DualVar {
    DualVar::private::<Freight>(capacity.to_bits())
}
pub fn freight_capacity(key: &DualVar) -> Option<f64> {
    key.private_key::<Freight>().map(f64::from_bits)
}

/// A physical debit can settle against a private capacity row. Measurements
/// still charge the public input once, never the conversion which feeds it.
pub fn metered_input(key: &DualVar) -> &DualVar {
    static WEIGHT: std::sync::LazyLock<DualVar> = std::sync::LazyLock::new(DualVar::rocket_weight);
    if freight_capacity(key).is_some() {
        &WEIGHT
    } else {
        key
    }
}

pub fn classes(store: &PrototypeStore, weight: bool) -> Vec<f64> {
    let mut values = store
        .query::<RocketSiloComponent>()
        .filter(|(_, silo)| silo.launch_to_space_platforms == weight)
        .map(|(_, silo)| launch_capacity(store, silo))
        .filter(|v| v.is_finite() && *v > 0.)
        .collect::<Vec<_>>();
    values.sort_unstable_by(f64::total_cmp);
    values.dedup();
    values
}

/// Compile one coordinate system for seeds, offers, physical expansion
/// and replay. If every batch of each unit is interchangeable and W
/// cannot be imported, all eligible weight can use W directly. Overweight
/// exports must then be zero. This is the projection of the exact model:
/// W = -sum(q_i) - H >= 0 forces both abstract draws and oversize to zero.
pub enum Lifts {
    Uniform(f64),
    Graded(Vec<f64>),
}

impl Lifts {
    pub fn compile(store: &PrototypeStore, frame: &metatorio_factorio_model::FactoryFrame) -> Self {
        let lifts = classes(store, true);
        if let [capacity] = lifts.as_slice()
            && frame.strict_source
            && !frame
                .balance_keys()
                .any(|v| v.flow.is::<port::RocketWeightCapacity>())
            && classes(store, false).len() <= 1
        {
            return Self::Uniform(*capacity);
        }
        Self::Graded(lifts)
    }

    pub fn context<'a>(
        &self,
        store: &'a PrototypeStore,
        game: &'a metatorio_core::GameState,
    ) -> metatorio_core::Context<'a> {
        let ctx = metatorio_core::Context::new(store, game);
        match self {
            Self::Uniform(_) => ctx,
            Self::Graded(_) => ctx.for_balance(),
        }
    }

    pub fn debit(&self, weight: f64) -> Debit {
        match self {
            Self::Uniform(max) if weight > *max => Debit::Blocked,
            Self::Uniform(_) => Debit::Public,
            Self::Graded(values) => values
                .get(values.partition_point(|&c| c < weight))
                .map_or(Debit::Public, |&v| Debit::Freight(v)),
        }
    }
}

struct Oversize;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Debit {
    Public,
    Freight(f64),
    Blocked,
}

impl Debit {
    pub fn port(self) -> DualVar {
        match self {
            Self::Public => DualVar::rocket_weight(),
            Self::Freight(capacity) => freight(capacity),
            // Keep user-authored rows observable even if their value must
            // be zero. No physical producer can offer this coordinate.
            Self::Blocked => DualVar::private::<Oversize>(0),
        }
    }

    pub fn class(self) -> Option<f64> {
        match self {
            Self::Freight(v) => Some(v),
            _ => None,
        }
    }
}
pub fn blocked(port: &DualVar) -> bool {
    port.private_key::<Oversize>().is_some()
}
