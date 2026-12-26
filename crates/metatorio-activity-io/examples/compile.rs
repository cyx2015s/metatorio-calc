//! Cold adapter-to-host handoff for a generated four-term catalog.
//! Each run constructs the input, validates and retains a sparse program.
//! No LP solve, JSON parsing, script VM or GUI in this measurement.
use ecs_app::App;
use metatorio_activity_io::{
    Activity, Catalog, Constraint, Fidelity, Model, Term,
    loaders::{self, Adapter, Loader, Loaders},
};
use metatorio_solver::activities::Row;
use std::time::Instant;

fn sample(n: usize) -> Catalog {
    let model = Model {
        id: "production-line".into(),
        cost_unit: "factory-cost".into(),
        assumptions: vec![],
        fidelity: Fidelity::Exact,
    };
    let keys = ["ore", "electricity", "plate", "stress"];
    let rows = keys
        .iter()
        .map(|&key| Constraint {
            id: key.into(),
            unit: "unit".into(),
            bound: Row::Equal(0.),
        })
        .collect();
    let choices = (0..n)
        .map(|i| Activity {
            id: format!("mill-{i}"),
            unit: "mill".into(),
            cost: i as f64 + 1.,
            terms: keys
                .iter()
                .zip([-1., -8., 1., 2.])
                .map(|(&key, rate)| Term {
                    row: key.into(),
                    rate,
                })
                .collect(),
        })
        .collect();
    Catalog::new(model, rows, choices)
}

fn main() {
    let n: usize = std::env::args()
        .nth(1)
        .as_deref()
        .unwrap_or("100000")
        .parse()
        .unwrap();
    let mut app = App::new();
    app.provide::<Adapter>(Adapter::new(
        "mill",
        Loader::new("Mill", "Handoff benchmark", move |_| Ok(sample(n))),
    ));
    let registry = app
        .add(loaders::install)
        .try_finish(Loaders::assemble)
        .unwrap();
    let start = Instant::now();
    let compiled = registry
        .compile("mill", String::new(), None, false)
        .unwrap();
    let program = compiled.program();
    let revision = compiled.revision();
    let compile_ms = start.elapsed().as_secs_f64() * 1000.;
    let terms = program
        .activities()
        .map(|a| a.indexed_terms().len())
        .sum::<usize>();
    assert_eq!(terms, 4 * n);
    println!("n={n} terms={terms} revision={revision} compile_ms={compile_ms:.2}");
}
