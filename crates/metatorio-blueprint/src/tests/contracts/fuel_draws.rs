//! Deliberately present the high-emission burner and dirty converter first.
//! Free matching gives a material-feasible but higher-pollution blueprint.
use super::*;
use crate::{ExtractError, FactoryPlan, extract::production_plan};
use metatorio_core::ItemFuelMechanic;
use metatorio_runtime::{MechanicId, document::ExternalInput, solve::FuelDraw};
use serde_json::{Value, json};

fn dump() -> Value {
    let press = |pollution: u32| {
        json!({
            "crafting_categories":["crafting"],"crafting_speed":1,"energy_usage":"600W",
            "collision_box":[[-1,-1],[1,1]],
            "energy_source":{"type":"burner", "fuel_categories":["chemical"],
                "effectivity":1, "fuel_inventory_size":1,"burnt_inventory_size":1,
                "emissions_per_minute":{"pollution":pollution}}
        })
    };
    json!({
        "assembling-machine":{"hot":press(600),"cool":press(60)},
        "recipe":{"press":{"category":"crafting","energy_required":1,
            "ingredients":[{"type":"item","name":"ore","amount":1}],
            "results":[{"type":"item","name":"plate","amount":1}]}},
        "item":{
            "ore":{},"plate":{},"ash":{},
            "dirty":{"fuel_value":"600J","fuel_categories":["bio","chemical"],
                "fuel_emissions_multiplier":3,"burnt_result":"ash"},
            "light":{"fuel_value":"1200J","fuel_categories":["chemical"],"fuel_emissions_multiplier":0.5},
            "plain":{"fuel_value":"600J","fuel_categories":["chemical"]}
        },
        "quality":{"normal":{"level":0},"rare":{"level":2}}
    })
}

fn draw(id: u64, watts: f64) -> FuelDraw {
    FuelDraw {
        source: MechanicId(id),
        watts,
        emission_delta: vec![],
    }
}

fn rows(status: &mut SolveStatus) -> &mut Vec<MechanicSolution> {
    let SolveStatus::Solved { mechanics, .. } = status else {
        unreachable!()
    };
    mechanics
}

fn two_burners() -> (FactoryDocument, SolveStatus) {
    let (mut f, mut s) = solved(&[("press", "hot", 1.), ("press", "cool", 2.)]);
    for (name, quality, amount) in [
        ("dirty", "rare", 1.),
        ("light", "normal", 0.5),
        ("plain", "normal", 1.),
    ] {
        let id = MechanicId(f.mechanics.len() as u64 + 1);
        f.mechanics.push(MechanicEntry {
            id,
            mechanic: Mechanic::ItemFuel(ItemFuelMechanic {
                item: IdWithQuality::new(name, quality),
            }),
            ..Default::default()
        });
        rows(&mut s).push(MechanicSolution {
            mechanic: id,
            amount,
            rate: amount / 2.,
            cost: 0.,
            scale: 2.,
            is_virtual: false,
            fuel_draws: None,
        });
    }
    rows(&mut s)[0].fuel_draws = Some(vec![draw(4, 600.)]);
    rows(&mut s)[1].fuel_draws = Some(vec![draw(3, 600.)]);
    (f, s)
}

fn plan(raw: &Value, f: &FactoryDocument, s: &SolveStatus) -> Result<FactoryPlan, ExtractError> {
    production_plan(
        f,
        s,
        &PrototypeStore::load(raw).unwrap(),
        &FluidPortRegistry::from_raw_dump(raw),
        &GameState::default(),
        &LayoutOptions::default(),
    )
}

fn rates(plan: &FactoryPlan, machine: &str) -> [f64; 4] {
    let mut rates = [0.; 4];
    for b in plan.branches.iter().filter(|b| b.machine == machine) {
        for (i, name) in ["dirty@rare", "light", "plain", "ash@rare"]
            .iter()
            .enumerate()
        {
            let ports = if i == 3 {
                &b.item_outputs
            } else {
                &b.item_inputs
            };
            for (key, rate) in ports {
                if key == *name {
                    rates[i] += rate;
                }
            }
        }
    }
    rates
}

#[test]
fn reservations_keep_emissions_and_ash_on_the_solved_machine() {
    let raw = dump();
    let (mut f, mut s) = two_burners();
    // 10 * 0.5 + 1 * (3 + 1) = 9/s; the free assignment below gives 31.5/s.
    for _ in 0..2 {
        let p = plan(&raw, &f, &s).unwrap();
        assert_eq!(rates(&p, "hot"), [0., 0.5, 0., 0.]);
        assert_eq!(rates(&p, "cool"), [1., 0., 1., 1.]);
        f.mechanics.reverse();
        rows(&mut s).reverse();
    }
    for row in rows(&mut s) {
        row.fuel_draws = None;
    }
    let legacy = plan(&raw, &f, &s).unwrap();
    assert_eq!(rates(&legacy, "hot"), [1., 0., 0., 1.]);
    assert_eq!(rates(&legacy, "cool"), [0., 0.5, 1., 0.]);
}

#[test]
fn a_shared_converter_is_charged_once_across_mixed_draws_and_an_unrestricted_burner() {
    let (f, mut s) = two_burners();
    let r = rows(&mut s);
    r[0].fuel_draws = None;
    r[1].fuel_draws = Some(vec![draw(3, 150.), draw(4, 600.)]);
    // Reserve before the first anonymous user. Only 450 W of dirty fuel
    // remain, so it must draw another 150 W from the neutral converter.
    let p = plan(&dump(), &f, &s).unwrap();
    assert_eq!(rates(&p, "hot"), [0.75, 0., 0.25, 0.75]);
    assert_eq!(rates(&p, "cool"), [0.25, 0.5, 0.75, 0.25]);
}

#[test]
fn invalid_bindings_cannot_be_fixed_by_rematching_or_anonymous_imports() {
    let raw = dump();
    let (f, s) = two_burners();
    let rejected = |raw: &Value, f: &FactoryDocument, s: &SolveStatus| {
        let result = plan(raw, f, s);
        assert!(matches!(result, Err(ExtractError::Fuel(_))), "{result:?}");
    };
    for bad in [
        draw(3, 0.),
        draw(3, -1.),
        draw(3, f64::NAN),
        draw(3, f64::INFINITY),
        draw(5, 600.), // neutral
        draw(1, 600.), // not a converter
        draw(6, 600.), // missing
        draw(3, 601.), // supply overdraw
        draw(4, 1.),   // already reserved for the other row
    ] {
        let mut s = s.clone();
        rows(&mut s)[1].fuel_draws = Some(vec![bad]);
        rejected(&raw, &f, &s);
    }
    let mut over = s.clone();
    rows(&mut over)[0].fuel_draws = Some(vec![draw(3, 1.), draw(4, 600.)]);
    rows(&mut over)[1].fuel_draws = None;
    rejected(&raw, &f, &over); // consumer overdraw
    let mut incompatible = raw.clone();
    incompatible["item"]["dirty"]["fuel_categories"] = json!(["bio"]);
    rejected(&incompatible, &f, &s);
    let mut no_slot = raw.clone();
    no_slot["assembling-machine"]["cool"]["energy_source"]["burnt_inventory_size"] = json!(0);
    rejected(&no_slot, &f, &s);
    let mut misplaced = s.clone();
    rows(&mut misplaced)[2].fuel_draws = Some(vec![draw(4, 600.)]);
    rejected(&raw, &f, &misplaced);
    let mut duplicate = s.clone();
    let source = rows(&mut duplicate)[2].clone();
    rows(&mut duplicate).push(source);
    rejected(&raw, &f, &duplicate);
    let mut empty = s.clone();
    rows(&mut empty)[1].fuel_draws = Some(vec![]);
    rejected(&raw, &f, &empty); // total energy is enough only by using unassigned dirty fuel
}

#[test]
fn inferred_material_stays_neutral_only_for_metered_classes() {
    let mut raw = dump();
    raw["assembling-machine"]["cool"]["energy_source"]["fuel_categories"] = json!(["other"]);
    raw["item"]["other"] =
        json!({"fuel_value":"600J","fuel_categories":["other"],"fuel_emissions_multiplier":2});
    let (mut f, mut s) = solved(&[("press", "hot", 1.), ("press", "cool", 1.)]);
    rows(&mut s)[0].fuel_draws = Some(vec![]);
    let SolveStatus::Solved { flows, .. } = &mut s else {
        unreachable!()
    };
    for category in ["chemical", "other"] {
        let flow = DualVar::ItemFuel {
            category: vec![category.into()],
            has_burnt_result: true,
        };
        flows.push(FlowBalance {
            flow: flow.clone(),
            amount: -600.,
            rate: -600.,
            scale: 1.,
        });
        f.external_inputs.push(ExternalInput {
            flow,
            ..Default::default()
        });
    }
    // The cheaper chemical fuel has a non-unit multiplier. It cannot
    // realize a 1x external balance, unlike an independent legacy class.
    for name in ["light", "plain", "other"] {
        f.external_inputs.push(ExternalInput {
            flow: item(name),
            penalty: 1.,
            ..Default::default()
        });
    }
    let p = plan(&raw, &f, &s).unwrap();
    assert_eq!(
        p.inferred_fuels,
        vec![("other".to_owned(), 1.), ("plain".to_owned(), 1.)]
    );
    raw["item"]["plain"]["fuel_emissions_multiplier"] = json!(2);
    assert!(matches!(plan(&raw, &f, &s), Err(ExtractError::Fuel(_))));
    rows(&mut s)[0].fuel_draws = None;
    let p = plan(&raw, &f, &s).unwrap();
    assert_eq!(
        p.inferred_fuels,
        vec![("light".to_owned(), 0.5), ("other".to_owned(), 1.)]
    );
}

#[test]
fn a_small_solved_item_rate_does_not_cancel_its_watts() {
    let (f, mut s) = two_burners();
    let mut raw = dump();
    raw["item"]["dirty"]["fuel_value"] = json!("6TJ");
    rows(&mut s)[2].amount = 1e-10; // 600 W
    let p = plan(&raw, &f, &s).unwrap();
    let r = rates(&p, "cool");
    assert!((r[0] - 1e-10).abs() < 1e-22 && r[0] == r[3], "{r:?}");
}

#[test]
fn augmenting_paths_move_free_watts_only() {
    let (f, mut s) = two_burners();
    let r = rows(&mut s);
    r[1].amount = 1.;
    r[1].rate = 1.;
    r[0].fuel_draws = None;
    r[1].fuel_draws = Some(vec![]);
    r.swap(2, 4); // present neutral first, then light and dirty

    // Hot tentatively takes all the neutral supply. Reassigning its
    // unbound watts frees the only usable fuel for the metered cool press.
    let p = plan(&dump(), &f, &s).unwrap();
    assert_eq!(rates(&p, "cool"), [0., 0., 1., 0.]);
    assert_eq!(rates(&p, "hot"), [0., 0.5, 0., 0.]);

    // If the only compatible supply for the second press is already
    // reserved, the same augmenting path must be closed.
    let mut raw = dump();
    raw["assembling-machine"]["cool"]["energy_source"]["fuel_categories"] = json!(["bio"]);
    rows(&mut s)[0].fuel_draws = Some(vec![draw(3, 600.)]);
    rows(&mut s)[1].fuel_draws = None;
    assert!(matches!(plan(&raw, &f, &s), Err(ExtractError::Fuel(_))));
    rows(&mut s)[0].fuel_draws = None;
    assert_eq!(
        rates(&plan(&raw, &f, &s).unwrap(), "cool"),
        [1., 0., 0., 1.]
    );
}
