//! The installed process and a downstream placement checker are independent.
//! Default offsite, explicit assignment, codec and check replay. Equipment
//! placement cannot certify loading logistics or power in the game.
#![cfg(feature = "highs")]

use ecs_app::{App, order::Node};
use metatorio_blueprint::{
    Blueprint, DevicePlacement, EquipmentCheck, EquipmentContract, FluidPortRegistry,
    InstalledDevice, LayoutOptions, Planner, ProductionDemand, ProductionRow, Proposal,
    build_with_planner, decode_blueprint_string, schema::BlueprintEntity, verify_generated,
};
use metatorio_core::{Context, DualVar, Process};
use metatorio_data::store::{CatalogBuilder, PrototypeCatalog, PrototypeStore};
use metatorio_games::{Games, Provider};
use metatorio_runtime::{
    factorio::{
        self,
        processes::{self, Mechanism},
    },
    *,
};
use serde_json::json;

fn item(name: &str) -> DualVar {
    DualVar::Item(name.into())
}

struct Loop;
impl Mechanism for Loop {
    type Choice = String;
    type Output = Process;
    fn generate(&self, _: &PrototypeCatalog) -> Result<Vec<String>, String> {
        Ok(vec!["recycle".into()])
    }

    fn expand(&self, _: &PrototypeCatalog, id: &Self::Choice) -> Result<Process, String> {
        assert_eq!(id, "recycle");
        Ok(Process {
            required_tile: None,
            machine: "sieve".into(),
            watts: 1_000.,
            ports: vec![
                (item("slurry"), -2.),
                (item("plate"), 2.),
                (item("seed"), -120.),
                (item("seed"), 120.),
            ],
        })
    }
}

fn solve(with_contract: bool) -> (SolveSnapshot, FluidPortRegistry) {
    let raw = json!({
        "item":{"slurry":{"stack_size":10},"wire":{"stack_size":10},"plate":{"stack_size":10},"seed":{"stack_size":10},
            "sieve-kit":{"place_result":"sieve","stack_size":1}},
        "recipe":{"wire":{"enabled":true,"energy_required":1,
            "ingredients":[{"type":"item","name":"plate","amount":1}],
            "results":[{"type":"item","name":"wire","amount":1}]}},
        "assembling-machine":{"press":{"crafting_categories":["crafting"],"crafting_speed":1,
            "energy_source":{"type":"void"},"collision_box":[[-1.5,-1.5],[1.5,1.5]]}},
        "container":{"sieve":{"inventory_size":5,"collision_box":[[-1,-1],[1,1]]}}
    });
    let mut app = App::new().add(factorio::install);
    let mut producer = processes::provider("wet", 1, "Wet separator", "Recirculating screen", Loop);
    if with_contract {
        producer = producer.prepare(|install| {
            install.provide::<dyn factorio::CatalogPass>(Node::new(
                "wet.install",
                Box::new(InstallSieve),
            ))
        });
    }
    app.provide::<Provider>(producer);
    let mut rt = Runtime::from_document(
        serde_json::from_value(json!({"projects":[{
            "id":1,"context_id":"wet",
            "settings":{"all_accessible":true,"solver":LpSolver::Highs},
            "factories":[{"id":2,"strict_source":true,"strict_sink":true,
                "external_inputs":[
                    {"id":3,"flow":item("slurry"),"penalty":1},
                    {"id":4,"flow":DualVar::Electricity,"penalty":0}],
                "targets":[{"id":5,"flow":item("wire"),"amount":3}]}]
        }]}))
        .unwrap(),
    )
    .unwrap();
    rt.install_games(app.try_finish(Games::assemble).unwrap())
        .unwrap();
    let store = PrototypeStore::load_with(&raw, |b| rt.catalog_passes().attach(b)).unwrap();
    rt.install_context("wet".into(), store).unwrap();
    let p = ProjectId(1);
    let f = FactoryId(2);
    rt.auto_plan(p, f).unwrap();
    let snapshot = rt.solve_snapshot_inputs(p, f).unwrap();
    let ports = FluidPortRegistry::for_store(&snapshot.store);
    (snapshot, ports)
}

#[test]
fn gross_ports_and_duty_survive_as_offsite_work_until_a_placement_contract_is_installed() {
    let (snapshot, registry) = solve(false);
    let (solution, game) = snapshot.solve_with_environment().unwrap();
    let demand =
        ProductionDemand::from_solution(snapshot.delivery(&solution, &game).unwrap(), &registry)
            .unwrap();
    let row = demand
        .activities()
        .find(|r| r.mechanic.process.is_some())
        .unwrap();
    let key = row.mechanic.process.unwrap();
    assert_eq!(
        (key.provider.as_str(), key.id.as_str(), key.revision),
        ("wet", "recycle", 1)
    );
    assert_eq!(row.mechanic.machine.unwrap().id, "sieve");
    assert!(row.mechanic.recipe.is_none() && row.mechanic.fuel.is_none());
    assert_eq!(row.remaining(), 1.5);
    let missing = demand
        .equipment_plan_for(None, [row.sol.mechanic])
        .unwrap_err();
    assert!(missing.to_string().contains("缺少设备契约"), "{missing}");
    let plan = demand.material_plan(&Default::default()).unwrap();
    let [job] = plan.offsite.as_slice() else {
        panic!()
    };
    assert_eq!(job.process.as_ref().unwrap().to_string(), "wet/recycle@1");
    assert_eq!(job.amount, 1.5);
    assert_eq!(job.devices[0].entity.id, "sieve");
    assert_eq!(job.devices[0].equivalents, 1.5);
    assert_eq!(
        job.ports
            .iter()
            .filter(|p| p.flow == item("seed"))
            .map(|p| p.rate)
            .collect::<Vec<_>>(),
        [-180., 180.]
    );
    assert!(
        job.ports
            .iter()
            .any(|p| p.flow == DualVar::Electricity && p.rate == -1_500.)
    );
}

struct InstallSieve;
impl factorio::CatalogPass for InstallSieve {
    fn attach(&self, b: &mut CatalogBuilder<'_>) -> Result<(), String> {
        let sieve = b.catalog().entity("sieve").ok_or("missing sieve")?.id();
        b.attach(sieve, EquipmentContract::new("wet.east", EastAccess)?)
    }
}

struct EastAccess;
impl EquipmentCheck for EastAccess {
    fn source(&self, row: &ProductionRow<'_>, _: &Context<'_>) -> Result<(), String> {
        if !row
            .mechanic
            .process
            .is_some_and(|key| key.provider == "wet" && key.id == "recycle" && key.revision == 1)
            || !row
                .mechanic
                .machine
                .is_some_and(|machine| machine.id == "sieve")
        {
            return Err("unexpected operation".into());
        }
        Ok(())
    }

    fn placement(&self, d: &InstalledDevice<'_>) -> Result<(), String> {
        let (x, y, w, h) = d.rect;
        if (y..y + h).any(|j| d.at((x + w, j)).is_some()) {
            return Err("blocked sieve outlet".into());
        }
        Ok(())
    }
}

// Independent layout code proposes just the two supports. It cannot
// change the required operation, material rates or contract at the site.
struct Pair;
impl Planner for Pair {
    fn id(&self) -> &str {
        "wet.pair"
    }
    fn label(&self) -> &str {
        "Screen pair"
    }
    fn propose<'a>(
        &self,
        d: &'a ProductionDemand<'_>,
        _: &LayoutOptions,
    ) -> Result<Option<Proposal<'a>>, String> {
        let Some(row) = d.activities().find(|r| r.mechanic.process.is_some()) else {
            return Ok(None);
        };
        let id = row.sol.mechanic;
        let mut bp = Blueprint::new("Screen pair", None, vec![]);
        bp.entities.push(BlueprintEntity::new(1, "sieve", 1., 1.));
        bp.entities.push(BlueprintEntity::new(2, "sieve", 4., 1.));
        Proposal::assigned(
            d,
            None,
            [id],
            bp,
            [1, 2].map(|entity| {
                (
                    id,
                    DevicePlacement {
                        entity,
                        load: row.remaining() / 2.,
                    },
                )
            }),
        )
        .map(Some)
    }
}

#[test]
fn separate_checker_survives_provider_composition_and_rechecks_decoded_positions() {
    let (snapshot, registry) = solve(true);
    let (solution, game) = snapshot.solve_with_environment().unwrap();
    let d =
        ProductionDemand::from_solution(snapshot.delivery(&solution, &game).unwrap(), &registry)
            .unwrap();
    let options = LayoutOptions::default();
    let out = build_with_planner(&d, &options, &Pair).unwrap();
    let [job] = out.plan.installations.as_slice() else {
        panic!()
    };
    assert_eq!(job.contract.as_deref(), Some("wet.east"));
    assert_eq!(job.process.as_ref().unwrap().to_string(), "wet/recycle@1");
    assert_eq!(out.plan.offsite.len(), 1);
    assert!(!out.covers_all_activities() && !out.verification.passed);
    assert!(out.verification.routing_passed(), "{:?}", out.verification);
    let mut bp = decode_blueprint_string(&out.blueprint_string).unwrap();
    // A 2×2 sieve is placeable but not eligible as one-tile inventory.
    assert_eq!(registry.storage_slots("sieve"), None);
    assert_eq!(registry.output_container(), None);
    let unplaceable = FluidPortRegistry::from_raw_dump(&json!({
        "container":{"sieve":{"inventory_size":5,"collision_box":[[-1,-1],[1,1]]}}
    }));
    assert!(
        !verify_generated(
            &bp,
            &options,
            &out.plan,
            &out.layout_report,
            d.context().prototype,
            &unplaceable
        )
        .routing_passed()
    );
    let check = |bp: &Blueprint, plan: &_| {
        verify_generated(
            bp,
            &options,
            plan,
            &out.layout_report,
            d.context().prototype,
            &registry,
        )
    };
    assert!(check(&bp, &out.plan).routing_passed());
    let mut plan = out.plan.clone();
    plan.installations[0].process.as_mut().unwrap().revision += 1;
    assert!(!check(&bp, &plan).routing_passed());
    plan.installations[0].process = None;
    assert!(!check(&bp, &plan).routing_passed());
    bp.entities[1].position.x -= 1.;
    let blocked = check(&bp, &out.plan);
    assert!(
        blocked
            .site_errors
            .iter()
            .any(|e| e.contains("blocked sieve outlet")),
        "{blocked:?}"
    );
}
