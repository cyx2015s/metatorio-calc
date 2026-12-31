//! cargo run --release -p metatorio-core --example accessibility -- <dump.json> [--trace]
//! Timings exclude file I/O, JSON parsing of the dump and serializing the
//! results. With --trace the output also includes the complete node order.
use metatorio_core::{AccessibilityOptions, Accessible, build_graph};
use metatorio_data::store::PrototypeStore;
use std::{env, fs, time::Instant};

fn main() {
    let mut args = env::args_os().skip(1);
    let path = args.next().expect("data-raw-dump.json [--trace]");
    let trace = args.next().is_some_and(|s| s == "--trace");
    let data = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let start = Instant::now();
    let store = PrototypeStore::load(&data).unwrap();
    println!(
        "{}",
        serde_json::json!({"load_us":start.elapsed().as_micros()})
    );
    let start = Instant::now();
    let graph = build_graph(&store);
    let mut options = AccessibilityOptions::default();
    let report = |case: &str, options: &AccessibilityOptions, start: Instant| {
        let result = graph.compute(options);
        let elapsed = start.elapsed();
        println!(
            "{}",
            serde_json::json!({
                "case":case, "us":elapsed.as_micros(), "count":result.entities().len(),
                "order":trace.then(|| result.addresses().collect::<Vec<_>>())
            })
        );
    };
    report("cold", &options, start);
    report("repeat", &options, Instant::now());
    for (case, blocked) in [
        ("pack", Accessible::item("automation-science-pack".into())),
        (
            "tech",
            Accessible::technology("production-science-pack".into()),
        ),
        ("origin", Accessible::planet("nauvis".into())),
    ] {
        options.forced_inaccessible.clear();
        options.forced_inaccessible.insert(blocked);
        report(case, &options, Instant::now());
    }
    options.forced_inaccessible.clear();
    options.ignore_surface_conditions = true;
    report("relaxed", &options, Instant::now());
    options.all_accessible = true;
    report("all", &options, Instant::now());

    let mut names: Vec<_> = store.science_pack_names().collect();
    names.sort_unstable();
    let packs: Vec<_> = names
        .into_iter()
        .map(|name| Accessible::item(name.to_owned()))
        .collect();
    let start = Instant::now();
    let order = graph.milestone_order(&packs);
    let elapsed = start.elapsed();
    println!(
        "{}",
        serde_json::json!({
            "case":"milestones","us":elapsed.as_micros(),"count":order.len(),"order":order
        })
    );
}
