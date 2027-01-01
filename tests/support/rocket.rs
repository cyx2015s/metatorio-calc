//! Two rocket grades and matching ambient and placed orders.

use metatorio_core::PlanColumn;
use metatorio_core::Resource;
use metatorio_core::{
    DualVar, ItemLaunchMechanic, LaunchChoice, LocalActivity, Location, RecipeMechanic,
};
use metatorio_factorio_model::{
    ExternalInput, ExternalInputId, FlowTarget, MechanicId, ProductionEntry, TargetId,
};
use metatorio_factorio_project::ProjectDocument;
use serde_json::{Value, json};

use super::paired;
pub use paired::{F, P, U, install as runtime};
pub const HOME: &str = "nauvis";

// One craft/s at cost one, plus one plate at cost one. A small rocket costs
// 2 for 500 g (one slot), a large one costs 16 for 2000 g (four slots).
pub fn catalog(weight: bool) -> Value {
    let silo = |units: u32, parts: u32| {
        json!({
            "crafting_categories":["rocket-building"], "fixed_recipe":"rocket-part",
            "crafting_speed":1, "collision_box":[[-0.5,-0.5],[0.5,0.5]],
            "energy_source":{"type":"void"}, "energy_usage":"1kW",
            "surface_conditions":[{"property":"pressure","min":1}],
            "rocket_parts_required":parts, "launch_to_space_platforms":weight,
            "lift_weight":500 * units, "to_be_inserted_to_rocket_inventory_size":units,
            "allowed_effects":["speed"], "module_slots":0
        })
    };
    json!({
        "quality":{"normal":{"level":0}},
        "planet":{"nauvis":{"surface_properties":{"pressure":1000}}},
        "surface":{"space-platform":{"surface_properties":{"pressure":0}}},
        "item":{
            "plate":{"stack_size":100,"weight":100},
            "rocket-part":{"stack_size":1,"weight":100},
            "payload":{"stack_size":1,"weight":500,
                "rocket_launch_products":[{"name":"science","amount":1}]},
            "science":{"stack_size":1,"weight":500},
            "light":{"stack_size":10,"weight":500},
            "heavy":{"stack_size":10,"weight":1500}
        },
        "recipe":{"rocket-part":{
            "category":"rocket-building","energy_required":1,"allow_speed":true,"enabled":true,
            "ingredients":[{"type":"item","name":"plate","amount":1}],
            "results":[{"type":"item","name":"rocket-part","amount":1}]
        }},
        "rocket-silo":{"small":silo(1,1),"large":silo(4,8)}
    })
}

pub fn item(name: &str) -> DualVar {
    DualVar::item(name.into())
}

pub fn at(site: &str, flow: DualVar) -> Resource {
    Resource::new(Location::planet(site), flow)
}

pub fn supply(id: u64, flow: impl Into<Resource>, penalty: f64) -> ExternalInput<Resource> {
    ExternalInput {
        id: ExternalInputId(id),
        flow: flow.into(),
        penalty,
    }
}

pub fn row(id: u64, mechanic: impl Into<PlanColumn>) -> ProductionEntry {
    ProductionEntry {
        id: MechanicId(id),
        enabled: true,
        mechanic: mechanic.into(),
    }
}

pub fn on(site: &str, mechanic: LocalActivity) -> PlanColumn {
    PlanColumn::placed(mechanic, Some(Location::planet(site)))
}

pub fn parts(machine: &str) -> LocalActivity {
    LocalActivity::recipe(RecipeMechanic {
        machine: machine.into(),
        recipe: "rocket-part".into(),
        ..Default::default()
    })
}

pub fn launch(name: &str) -> LocalActivity {
    LocalActivity::item_launch(ItemLaunchMechanic {
        item: "payload".into(),
        launch: LaunchChoice::Silo(name.into()),
    })
}

fn launch_project(mut p: ProjectDocument) -> ProjectDocument {
    p.settings.ignore_productivity = true;
    p.settings.orbital_transport_costs.rocket_export_per_kg = 2.;
    p
}

pub fn order() -> ProjectDocument {
    let mut p = paired::project("launch", [], []);
    p.scopes.retain(|s| s.id == U);
    launch_project(p)
}

pub fn local(rows: impl IntoIterator<Item = LocalActivity>) -> ProjectDocument {
    let mut p = paired::project(
        "launch",
        [([TargetId(4), TargetId(5)], item("science"), 4.)],
        [
            ([ExternalInputId(6), ExternalInputId(8)], item("plate"), 1.),
            (
                [ExternalInputId(7), ExternalInputId(9)],
                item("payload"),
                0.,
            ),
        ],
    );
    for (i, mechanic) in rows.into_iter().enumerate() {
        let local = 10 + 2 * i as u64;
        paired::add_local(
            &mut p,
            [MechanicId(local), MechanicId(local + 1)],
            mechanic,
            true,
        );
    }
    launch_project(p)
}

pub fn ship(p: &mut ProjectDocument, site: &str, name: &str, amount: f64) {
    let u = p.factories_mut().last().unwrap();
    let next = 100 + 3 * u.targets.len() as u64;
    u.targets.push(FlowTarget {
        id: TargetId(next),
        flow: Resource::new(Location::space(), item(name)),
        amount,
    });
    u.external_inputs
        .push(supply(next + 1, at(site, item(name)), 0.));
    u.mechanics.push(row(
        next + 2,
        PlanColumn::placed(
            LocalActivity::process(metatorio_core::ProcessMechanic {
                process: metatorio_core::process::orbital_export(),
                item: Some(name.into()),
                peer: Some(Location::space()),
                ..Default::default()
            }),
            Some(Location::planet(site)),
        ),
    ));
}

pub fn heavy() -> ProjectDocument {
    let mut p = order();
    ship(&mut p, HOME, "heavy", 1.);
    let u = p.factories_mut().last().unwrap();
    u.external_inputs
        .push(supply(10, at(HOME, item("plate")), 1.));
    u.mechanics.push(row(11, on(HOME, parts("small"))));
    p
}
