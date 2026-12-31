//! A third-party microgrid rule. The yard and the electrical circuit are
//! independent relations. Neither belongs to the definition of the item.
use super::{DualVar, IdWithQuality, Location, PrototypeStore, item, raw};
use metatorio_core::{
    PrototypeWorld, Temperature,
    dimensions::{Balances, Dimension},
};
use metatorio_production::{BalanceModel, FailureReason, FlowSpec, ProductionSolution};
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
    model.flows.insert(
        "press",
        FlowSpec::variable(
            [(motor, -1.), (metal, -1.), (hot, -1.), (order, 1.)]
                .into_iter()
                .collect(),
            1.,
        ),
    );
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
    model.flows.insert(
        "line",
        FlowSpec::variable(
            [
                (ledger.stock(&electricity, inlet)?, -1.),
                (ledger.stock(&electricity, outlet)?, 0.9),
            ]
            .into_iter()
            .collect(),
            0.,
        ),
    );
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
