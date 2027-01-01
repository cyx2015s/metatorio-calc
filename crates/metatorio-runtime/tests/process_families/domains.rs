//! A third-party microgrid rule. The yard and the electrical circuit are
//! independent relations. Neither belongs to the definition of the item.
use super::{DualVar, IdWithQuality, Location, PrototypeStore, item, raw};
use metatorio_core::{
    PrototypeWorld, Temperature,
    dimensions::{Balances, Dimension},
};
use metatorio_production::{BalanceModel, ProductionSolution};
use metatorio_solver::FailureReason;
use metatorio_solver::LpSolver;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Circuit(u16);
impl Dimension for Circuit {}

fn assets() -> PrototypeWorld {
    PrototypeWorld::new(&PrototypeStore::load(&raw()).unwrap())
}

#[test]
fn a_shared_inventory_cannot_short_two_circuits_or_blend_grades() -> Result<(), String> {
    let mut world = assets();
    let main = Location::planet("nauvis").named("Main");
    let east = world.bind_site(&main)?.axis();
    let west = world
        .bind_site(&Location::planet("nauvis").named("Annex"))?
        .axis();
    let a = world.axis(Circuit(1));
    let b = world.axis(Circuit(2));

    let mut ledger = Balances::new(world);
    let common = ledger.domain([east])?;
    let grid = ledger.domain([east, a])?;
    let load = ledger.domain([east, b])?;
    let annex = ledger.domain([west, b])?;
    let electricity = DualVar::electricity();
    let generator = ledger.stock(&electricity, grid)?;
    let motor = ledger.stock(&electricity, load)?;
    let remote = ledger.stock(&electricity, annex)?;
    let metal = ledger.stock(&item("plate"), common)?;
    let rare = ledger.stock(&DualVar::item(IdWithQuality::new("plate", "rare")), common)?;
    let steam = |t| DualVar::fluid("steam".into(), [Temperature::new(t).unwrap(); 2]);
    let hot = ledger.stock(&steam(165.), common)?;
    let cold = ledger.stock(&steam(164.999), common)?;
    let order = ledger.stock(&item("pressed"), common)?;

    let mut model = BalanceModel::from_targets([(order, 9.)].into_iter().collect())
        .with_solver(LpSolver::Highs)
        .with_strict_source(true);
    model.sources.extend([
        (generator, 2.),
        (metal, 3.),
        (hot, 5.),
        (rare, 0.),
        (cold, 0.),
        (remote, 0.),
    ]);
    model
        .activities
        .activity(
            "press",
            1.,
            [(motor, -1.), (metal, -1.), (hot, -1.), (order, 1.)]
                .into_iter()
                .collect(),
        )
        .unwrap();
    assert!(matches!(
        model.clone().solve(),
        ProductionSolution::NotSolved {
            reason: FailureReason::Infeasible,
            ..
        }
    ));

    // A cable plugin receives its axes in the opposite order. It never
    // sees the press, its ingredients, or any prototype naming convention.
    let outlet = ledger.domain([b, east])?;
    let inlet = ledger.domain([a, east])?;
    model
        .activities
        .activity(
            "line",
            0.,
            [
                (ledger.stock(&electricity, inlet)?, -1.),
                (ledger.stock(&electricity, outlet)?, 0.9),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();
    let answer = model.solve();
    let ProductionSolution::Solved {
        cost,
        purchases,
        prim,
        ..
    } = answer
    else {
        panic!("{answer:?}")
    };
    // Nine cycles. Ten units from A, nine plates and nine hot steam.
    assert!((cost - (9. + 10. * 2. + 9. * 3. + 9. * 5.)).abs() < 1e-9);
    assert!((prim["line"] - 10.).abs() < 1e-9);
    let power = purchases
        .iter()
        .find(|t| ledger.get(t.resource).unwrap().flow == &electricity)
        .unwrap();
    let debit = ledger.get(power.resource).unwrap();
    assert_eq!(debit.dimension::<Circuit>(), Some(&Circuit(1)));
    assert_eq!(debit.dimension::<Location>(), Some(&main));
    assert_eq!(debit.port, ledger.get(motor).unwrap().port);
    Ok(())
}

#[test]
fn a_fork_may_share_axes_but_never_an_unrelated_matrix_row() -> Result<(), String> {
    let mut base = assets();
    let a = base.axis(Circuit(1));
    let mut other = base.clone();
    let b = other.axis(Circuit(2));
    let mut left = Balances::new(base);
    let mut right = Balances::new(other);
    assert!(right.domain([a, b]).is_err());
    assert!(left.domain([b]).is_err());
    let local = left.domain([a])?;
    let remote = right.domain([a])?;
    let x = left.stock(&item("plate"), local)?;
    assert!(right.stock(&item("wire"), local).is_err());
    let y = right.stock(&item("wire"), remote)?;
    assert_ne!(x, y);
    assert!(right.get(x).is_none());
    Ok(())
}

/// Assemble identical sparse coefficients either as owned addresses or as
/// rows bound by the real compiler. Time a price pass separately, including
/// all hash lookups. This measures the key representation, not HiGHS.
#[test]
#[ignore = "release-only sparse coordinate comparison"]
fn sparse_grid_prices() {
    use metatorio_solver::AIndexMap;
    use std::{hint::black_box, time::Instant};
    fn measure<K: std::hash::Hash + Eq + Clone>(
        kind: &str,
        mut key: impl FnMut(usize, usize) -> K,
    ) -> f64 {
        let start = Instant::now();
        let mut prices = AIndexMap::default();
        let mut coefficients = Vec::with_capacity(1 << 20);
        for _ in 0..64 {
            for cell in 0..2048 {
                for j in 0..8 {
                    let grade = (cell * 7 + j) % 512;
                    let k = key(cell, grade);
                    prices.entry(k.clone()).or_insert((grade + 1) as f64);
                    coefficients.push((k, j as f64 - 3.));
                }
            }
        }
        let build = start.elapsed();
        let start = Instant::now();
        let mut total = 0.;
        for _ in 0..8 {
            total = black_box(&coefficients)
                .iter()
                .map(|(key, v)| prices[key] * v)
                .sum();
            black_box(total);
        }
        eprintln!(
            "{kind}: {} rows, {} bytes/term, build {build:?}, price {:?}, total={total}",
            prices.len(),
            size_of::<(K, f64)>(),
            start.elapsed() / 8
        );
        total
    }
    let mut world = assets();
    let ports: Vec<_> = (0..512).map(|i| item(&format!("variant-{i}"))).collect();
    let sites: Vec<_> = (0..64)
        .map(|i| Location::planet("nauvis").named(format!("yard-{i}")))
        .collect();
    let grids: Vec<_> = (0..32).map(Circuit).collect();
    let mut contexts = Vec::new();
    for site in &sites {
        let yard = world.bind_site(site).unwrap().axis();
        for &grid in &grids {
            contexts.push([yard, world.axis(grid)]);
        }
    }
    let baseline = || {
        measure("address", |c, i| {
            (sites[c / 32].clone(), grids[c % 32], ports[i].clone())
        })
    };
    let indexed = || {
        let mut rows = Balances::new(world.clone());
        let domains: Vec<_> = contexts
            .iter()
            .map(|&coords| rows.domain(coords).unwrap())
            .collect();
        measure("compiled", |c, i| {
            rows.stock(&ports[i], domains[c]).unwrap()
        })
    };
    for i in 0..6 {
        let (a, b) = if i % 2 == 0 {
            (baseline(), indexed())
        } else {
            (indexed(), baseline())
        };
        assert_eq!(a, b);
    }
}
