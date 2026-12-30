//! Offline catalog comparison: cargo run --release -p metatorio-data --example catalog_bench -- DUMP [PASSES].
//! Compare the full digest on the same input and toolchain before comparing timings.
//! Full Debug formatting is solely for differential testing. It is not a file format.
use metatorio_data::{
    store::{PrototypeGroup as G, PrototypeStore},
    *,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fmt::{self, Write},
    hint::black_box,
    time::Instant,
};
use xxhash_rust::xxh3::{Xxh3, xxh3_64};

#[derive(Default)]
struct Digest(Xxh3);
impl Write for Digest {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.update(s.as_bytes());
        Ok(())
    }
}
impl Digest {
    fn add(&mut self, value: impl fmt::Debug) {
        writeln!(self, "{value:?}").unwrap();
    }
    fn hex(&self) -> String {
        format!("{:016x}", self.0.digest())
    }
}

// Allow both owned and borrowed record headers without cloning the catalog.
fn text(s: &str) -> &str {
    s
}

fn audit(store: &PrototypeStore) -> (Value, usize) {
    let types: BTreeMap<_, _> = PROTOTYPES.iter().map(|s| (s.name, s.columns)).collect();
    let mut groups = Vec::new();
    for spec in PROTOTYPES {
        let group = spec.group;
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    let mut totals = BTreeMap::<&str, usize>::new();
    let mut group_stats = BTreeMap::new();
    let mut count = 0;
    let mut bytes = 0;
    let mut scripts = 0;
    let temperatures = store.fluid_temperatures();
    for group in groups {
        let mut digest = Digest::default();
        let mut n = 0;
        for row in store.group(group) {
            let name = text(&row.name);
            let kind = text(&row.type_);
            let direct = store.get(group, name).unwrap();
            assert_eq!(text(&direct.name), name);
            assert_eq!(text(&direct.type_), kind);
            digest.add((name, kind));
            n += 1;
            for column in types[kind] {
                let key = column.name;
                assert!(row.has(key) && direct.has(key), "{kind}/{name}: {key}");
                bytes += std::mem::size_of_val(row.get(key).unwrap());
                *totals.entry(key).or_default() += 1;
                digest.add(key);
                let component = row.get(key).unwrap();
                assert!(std::ptr::addr_eq(component, direct.get(key).unwrap()));
                digest.add(component);
            }
            assert!(!row.has("NoSuchComponent") && row.get("NoSuchComponent").is_none());
            match group {
                G::Entity => {
                    assert_eq!(text(&store.entity(name).unwrap().name), name);
                    let effect = store.scripted_beacon_module(name).map(|m| m.effect);
                    scripts += usize::from(effect.is_some());
                    digest.add((
                        effect,
                        store.beacon_slots_missing(name),
                        store
                            .restrictions()
                            .is_some_and(|r| r.has_channel_beacon(name)),
                    ));
                }
                G::Item => {
                    assert_eq!(text(&store.item(name).unwrap().name), name);
                    digest.add(store.item_weight(name));
                }
                G::Fluid => digest.add(temperatures.get(name)),
                G::AirbornePollutant => digest.add(store.knows_pollutant(name)),
                _ => {}
            }
        }
        count += n;
        group_stats.insert(format!("{group:?}"), (n, digest.hex()));
    }
    assert_eq!(count, store.len());
    let mut derived = Digest::default();
    derived.add(store.quality_order());
    derived.add(store.order_info());
    derived.add(store.reverse_order_info());
    derived.add(store.technology_dependents());
    derived.add(
        store
            .science_pack_names()
            .map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>(),
    );
    derived.add(temperatures);
    derived.add(store.weight_constants());
    derived.add(store.profile_id());
    derived.add(store.restrictions().map(|r| r.has_beacon_channels()));
    (
        json!({"records":count,"groups":group_stats,"columns":totals,"scripts":scripts,"derived":derived.hex()}),
        bytes,
    )
}

fn mix(h: u64, x: u64) -> u64 {
    h.rotate_left(11)
        .wrapping_add(x)
        .wrapping_mul(0x9e3779b185ebca87)
}

fn run() -> Result<Value, Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or("usage: catalog_bench DUMP [PASSES]")?;
    let passes = args
        .next()
        .map(|n| n.to_string_lossy().parse::<u64>())
        .transpose()?
        .unwrap_or(24);
    if passes == 0 || args.next().is_some() {
        return Err("expected a positive pass count".into());
    }
    let raw = std::fs::read(path)?;
    let now = Instant::now();
    let input: Value = serde_json::from_slice(&raw)?;
    let parse_ns = now.elapsed().as_nanos();
    let now = Instant::now();
    let store = PrototypeStore::load(&input)?;
    let load_ns = now.elapsed().as_nanos();
    drop(input);

    // These are sequential first touches. Separate derived indices can share prerequisites.
    let first = Instant::now();
    let first_item = store.group(G::Item).next();
    if let Some(item) = first_item {
        black_box(store.item_weight(text(&item.name)));
    }
    let weights_ns = first.elapsed().as_nanos();
    let now = Instant::now();
    black_box(store.fluid_temperatures());
    let temps_ns = now.elapsed().as_nanos();
    let now = Instant::now();
    black_box(store.order_info());
    black_box(store.reverse_order_info());
    black_box(store.technology_dependents());
    black_box(store.quality_order());
    black_box(store.science_pack_names().count());
    let rest_ns = now.elapsed().as_nanos();

    // Keep the key set and random stream out of all timed loops.
    let keys = [G::Entity, G::Item, G::Recipe, G::Technology].map(|group| {
        store
            .group(group)
            .map(|r| text(&r.name).to_owned())
            .collect::<Vec<_>>()
    });
    let mut rng = 0x4d455441544f5249_u64;
    let probes: Vec<_> = (0..65_536)
        .map(|i| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let k = i % 4;
            let name = if i % 11 == 0 || keys[k].is_empty() {
                "\0missing"
            } else {
                keys[k][rng as usize % keys[k].len()].as_str()
            };
            (k, name)
        })
        .collect();

    let mut timings = BTreeMap::new();
    let mut checks = BTreeMap::new();
    let mut bench = |key: &str, ops: usize, work: &dyn Fn(&PrototypeStore) -> u64| {
        let now = Instant::now();
        let mut checksum = 0;
        for i in 0..passes {
            let value = black_box(work(black_box(&store)));
            if i == 0 {
                checksum = value;
            } else {
                assert_eq!(checksum, value, "unstable {key}");
            }
        }
        let elapsed = now.elapsed().as_nanos();
        timings.insert(
            key.to_owned(),
            json!({"ns":elapsed,"operations":passes*ops as u64}),
        );
        checks.insert(key.to_owned(), format!("{checksum:016x}"));
    };
    bench("recipes", keys[2].len(), &|s| {
        s.group(G::Recipe).fold(0, |h, row| {
            let c = row.component::<RecipeComponent>().unwrap();
            mix(
                h,
                c.energy_required.to_bits()
                    ^ ((c.ingredients.len() as u64) << 24)
                    ^ ((c.results.len() as u64) << 8)
                    ^ c.enabled as u64,
            )
        })
    });
    bench("machines", keys[0].len(), &|s| {
        s.group(G::Entity).fold(0, |h, row| {
            let speed = row
                .component::<CraftingMachineComponent>()
                .map_or(0, |c| c.crafting_speed.to_bits());
            let drill = row
                .component::<MiningDrillComponent>()
                .map_or(0, |c| c.mining_speed.to_bits());
            let tower = row
                .component::<BeaconComponent>()
                .map_or(0, |c| c.module_slots as u64);
            mix(h, speed ^ drill ^ tower)
        })
    });
    bench("mixed", probes.len(), &|s| {
        probes.iter().fold(0, |h, &(kind, name)| {
            let value = match kind {
                0 => s.entity(name).and_then(|r| {
                    r.component::<EntityComponent>()
                        .map(|c| 1 + u64::from(c.collision_box.is_some()))
                }),
                1 => s
                    .item(name)
                    .and_then(|r| r.component::<ItemComponent>().map(|c| c.stack_size as u64)),
                2 => s.get(G::Recipe, name).and_then(|r| {
                    r.component::<RecipeComponent>()
                        .map(|c| c.energy_required.to_bits())
                }),
                _ => s.get(G::Technology, name).and_then(|r| {
                    r.component::<TechnologyComponent>()
                        .map(|c| c.effects.len() as u64)
                }),
            };
            mix(h, value.unwrap_or(u64::MAX))
        })
    });
    bench("weights", keys[1].len(), &|s| {
        keys[1].iter().fold(0, |h, name| {
            mix(h, s.item_weight(name).map_or(0, |w| w.weight.to_bits()))
        })
    });
    bench("scripted", keys[0].len(), &|s| {
        keys[0].iter().fold(0, |h, name| {
            mix(
                h,
                s.scripted_beacon_module(name)
                    .map(|m| m.effect)
                    .map_or(0, |c| {
                        c.speed.to_bits() ^ c.productivity.to_bits() ^ c.consumption.to_bits()
                    }),
            )
        })
    });
    bench("temperature_table", 1, &|s| {
        s.fluid_temperatures().iter().fold(0, |h, (name, ts)| {
            ts.iter().fold(mix(h, name.len() as u64), |h, &t| {
                mix(h, t.degrees().to_bits())
            })
        })
    });
    let (catalog, inline_bytes) = audit(&store);
    Ok(json!({
        "input":format!("{:016x}",xxh3_64(&raw)),"passes":passes,
        "digest":{"catalog":catalog,"queries":checks},"timings":timings,
        "cold_ns":{"parse":parse_ns,"load":load_ns,"weights":weights_ns,"temperatures":temps_ns,"other_indices":rest_ns},
        "inline_component_bytes":inline_bytes
    }))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", run()?);
    Ok(())
}
