//! The optional baseline is the unmodified Factorio dump. This measurement
//! deliberately excludes loading, candidate search, Lua and LP construction.
use super::*;
use std::{hint::black_box, time::Instant};

#[test]
#[ignore = "run in release with METATORIO_TURD_DUMPS (and optionally METATORIO_TURD_BASE)"]
fn measure_projected_expansion() {
    let dir = PathBuf::from(std::env::var_os("METATORIO_TURD_DUMPS").unwrap());
    let mut sources = vec![
        ("unselected", dir.join("unselected.json"), 1.0),
        ("booster", dir.join("path1.json"), 1.1),
    ];
    if let Some(base) = std::env::var_os("METATORIO_TURD_BASE") {
        sources.insert(0, ("base", base.into(), 1.0));
    }
    let game = GameState::default();
    let machine = LocalActivity::recipe(recipe("data-array", SAMPLE));
    let target = item(SAMPLE);
    for (name, path, factor) in sources {
        let store =
            PrototypeStore::load(&serde_json::from_slice(&fs::read(path).unwrap()).unwrap())
                .unwrap();
        let ctx = Context::new(&store, &game);
        let run = |count: usize| {
            let mut total = 0.;
            for _ in 0..count {
                let batch = expand([((), black_box(&machine))], black_box(&ctx));
                total += batch.variables[0].flow[&target];
            }
            close(total / count as f64, factor / 300.);
        };
        run(1_000);
        let mut samples = (0..5)
            .map(|_| {
                let start = Instant::now();
                run(200_000);
                start.elapsed().as_micros()
            })
            .collect::<Vec<_>>();
        eprintln!("{name} us for 200,000: {samples:?}");
        samples.sort_unstable();
        eprintln!("{name} median ns per row: {:.2}", samples[2] as f64 / 200.);
    }
}
