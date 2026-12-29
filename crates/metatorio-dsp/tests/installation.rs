#![cfg(feature = "installation")]
use metatorio_dsp::{catalog::*, installation::DIRECTORY};

/// Reads the user's installation without shipping or modifying any game data.
#[test]
#[ignore = "requires a local unmodified Windows installation in METATORIO_DSP_ROOT"]
fn local_vanilla_archive() {
    let path = std::env::var_os("METATORIO_DSP_ROOT").expect("METATORIO_DSP_ROOT");
    let start = std::time::Instant::now();
    let bytes = DIRECTORY.import(std::path::Path::new(&path)).unwrap();
    let elapsed = start.elapsed();
    let c = Catalog::read(&bytes).unwrap();
    let w = c.world();
    eprintln!(
        "read in {elapsed:?}, {} bytes, {} items, {} recipes, {} veins, {} assemblers, {} miners",
        bytes.len(),
        w.iter::<Item>().count(),
        w.iter::<Recipe>().count(),
        w.iter::<Vein>().count(),
        w.iter::<Assembler>().count(),
        w.iter::<Miner>().count()
    );
    assert_eq!(c.process::<UnlockedBy>(40).unwrap().0, [1142]);
    assert_eq!(c.process::<UnlockedBy>(115).unwrap().0, [1134]);
    assert!(c.process::<UnlockedBy>(1).is_none());
    assert_eq!(c.technology(3606).unwrap().max_level, 10000);
    assert_eq!(c.technology(1901).unwrap().discovery_items, [5202]);
    assert_eq!(c.equipment::<BuiltBy>(2302).unwrap().0, [56]);
    assert_eq!(c.process::<Recipe>(1).unwrap().ticks, 60);
    assert!(c.process::<Recipe>(115).is_none());
    let fraction = c.process::<Fractionation>(115).unwrap();
    assert_eq!(
        (
            fraction.feed,
            fraction.product,
            fraction.successes,
            fraction.trials
        ),
        (1120, 1121, 1, 100)
    );
    assert_eq!(c.equipment::<Fractionator>(2314).unwrap().feed_buffer, 40);
    assert_eq!(c.equipment::<Assembler>(2303).unwrap().speed, 0.75);
    assert_eq!(
        c.equipment::<Assembler>(2902).unwrap().department,
        Department::Matrix
    );
    for (item, period) in [(2301, 120), (2306, 72), (2307, 60), (2316, 60)] {
        assert_eq!(c.equipment::<Miner>(item).unwrap().period_ticks, period);
    }
    for (item, direct, inserters, station) in [
        (2301, 1, 0, false),
        (2306, 1, 0, false),
        (2307, 1, 0, false),
        (2316, 9, 0, true),
        (2302, 0, 12, false),
        (2308, 0, 9, false),
        (2314, 3, 0, false),
        (2209, 4, 0, false),
    ] {
        assert_eq!(
            c.equipment::<Connections>(item),
            Some(&Connections {
                direct,
                inserters,
                station
            }),
            "device {item}"
        );
    }
    assert_eq!(w.iter::<Exchanger>().count(), 1);
    assert!(c.equipment::<Exchanger>(2206).is_none());
    assert!(c.equipment::<Exchanger>(2207).is_none());
    assert_eq!(
        c.equipment::<Exchanger>(2209),
        Some(&Exchanger {
            empty: 2206,
            full: 2207,
            joules: 540_000_000,
            joules_per_tick: 900_000,
        })
    );
    assert_eq!(c.equipment::<BuiltBy>(2209).unwrap().0, [77]);
    let power = c.equipment::<Power>(2209).unwrap();
    assert_eq!((power.work_j_per_tick, power.idle_j_per_tick), (0, 0));
    assert_eq!(c.equipment::<Power>(2302).unwrap().work_j_per_tick, 6000);
    assert_eq!(c.equipment::<Belt>(2003).unwrap().cargo_per_second, 30.0);
    assert_eq!(c.vein(1).unwrap().product, 1001);
    assert!(c.item(1120).unwrap().fluid);
}
