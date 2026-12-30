use serde_json::json;

pub const MACHINE: &str = "assembling-machine-1";
pub const PRODUCT: &str = "vonix-den-mk01";
pub const RECIPE: &str = "vonix-den-mk01-free";
pub const CARBON: &str = "carbon-black";

// Minimal independent fixture using the relevant Py 3.1.9 fields. Neither
// the sole ingredient nor the product is a fuel. No spent items or modules.
pub fn raw() -> serde_json::Value {
    json!({
        "planet": {"nauvis": {"pollutant_type":"pollution"}},
        "airborne-pollutant":{"pollution":{}},
        "fuel-category":{"biomass":{},"chemical":{}},
        "quality":{"normal":{"level":0}},
        "item":{
            (MACHINE):{"place_result":MACHINE,"stack_size":1},
            "soil":{"stack_size":100}, (PRODUCT):{"stack_size":1},
            (CARBON):{"fuel_categories":["biomass"],"fuel_value":"2.5MJ","fuel_emissions_multiplier":3.5,"stack_size":100},
            "wood":{"fuel_categories":["biomass"],"fuel_value":"2MJ","stack_size":100}
        },
        "assembling-machine":{(MACHINE):{
            "crafting_categories":["crafting"],"crafting_speed":1,
            "energy_usage":"75kW","collision_box":[[-1.2,-1.2],[1.2,1.2]],
            "energy_source":{"type":"burner","effectivity":1,"fuel_categories":["chemical","biomass"],
                "fuel_inventory_size":1,"burnt_inventory_size":1,"emissions_per_minute":{"pollution":12}}
        }},
        "recipe":{(RECIPE):{"enabled":true,"energy_required":1,
            "ingredients":[{"type":"item","name":"soil","amount":20}],
            "results":[{"type":"item","name":PRODUCT,"amount":1}]}}
    })
}
