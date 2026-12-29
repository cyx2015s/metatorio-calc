use metatorio_data::{
    CraftingMachineComponent, RecipeComponent,
    crafting::{FluidBoxClaim, FluidSlotError, RecipeMismatch, assign_fluid_boxes},
    types::{FluidIngredient, FluidProduct},
};
use serde_json::{Value, json};

fn machine(boxes: Value) -> CraftingMachineComponent {
    serde_json::from_value(json!({"fluid_boxes":boxes})).unwrap()
}

#[test]
fn missing_or_empty_boxes_never_supply_recipe_capacity() {
    let only_product: RecipeComponent = serde_json::from_value(json!({
        "results":[{"type":"fluid","name":"oil","amount":1}]
    }))
    .unwrap();
    let only_input: RecipeComponent = serde_json::from_value(json!({
        "ingredients":[{"type":"fluid","name":"oil","amount":1}]
    }))
    .unwrap();
    let absent: CraftingMachineComponent = serde_json::from_value(json!({})).unwrap();
    for host in [
        absent,
        machine(json!([])),
        machine(json!({})),
        machine(json!([{}])),
        machine(json!([{"production_type":"input-output"}])),
        machine(json!([{"production_type":"none"}])),
    ] {
        assert_eq!(host.fluid_boxes.outputs(), 0);
        assert_eq!(
            host.check_recipe_fluids(&only_input),
            Err(RecipeMismatch::InputSlots(FluidSlotError::Capacity {
                required: 1,
                available: 0
            }))
        );
        assert_eq!(
            host.check_recipe_fluids(&only_product),
            Err(RecipeMismatch::OutputSlots(FluidSlotError::Capacity {
                required: 1,
                available: 0
            }))
        );
        assert!(
            host.check_recipe_fluids(&RecipeComponent::default())
                .is_ok()
        );
    }
}

#[test]
fn indexes_survive_both_component_formats_and_are_direction_local() {
    let ingredient = json!({"type":"fluid","name":"oil","amount":5,"fluidbox_index":2,
        "optional_fluidbox_indexes":[1,5]});
    let product = json!({"type":"fluid","name":"gas","amount":10,"fluidbox_index":3,
        "optional_fluidbox_indexes":[1,8],"independent_probability":0.75});
    let input: FluidIngredient = serde_json::from_value(ingredient.clone()).unwrap();
    let output: FluidProduct = serde_json::from_value(product.clone()).unwrap();
    assert_eq!(output.probability_info.independent_probability, 0.75);
    for (source, typed) in [
        (&ingredient, serde_json::to_value(input).unwrap()),
        (&product, serde_json::to_value(output).unwrap()),
    ] {
        assert_eq!(typed["fluidbox_index"], source["fluidbox_index"]);
        assert_eq!(
            typed["optional_fluidbox_indexes"],
            source["optional_fluidbox_indexes"]
        );
    }
    let recipe: RecipeComponent = serde_json::from_value(json!({
        "ingredients":[ingredient],"results":[product]
    }))
    .unwrap();
    // Interleaved input and output slots have separate number spaces.
    // Filters on an assembler cannot disqualify a recipe.
    let host = machine(json!([
        {"production_type":"output"},{"production_type":"input"},
        {"production_type":"input","filter":"water"},{"production_type":"output"},
        {"production_type":"none"},{"production_type":"output","filter":"water"}
    ]));
    assert_eq!(host.check_recipe_fluids(&recipe), Ok(()));
    let boxes = &host.fluid_boxes;
    assert_eq!(boxes.boxes().len(), 6);
    assert_eq!(
        assign_fluid_boxes(boxes.inputs(), recipe.fluid_inputs()).unwrap(),
        [vec![1, 0]]
    );
    assert_eq!(
        assign_fluid_boxes(boxes.outputs(), recipe.fluid_outputs()).unwrap(),
        [vec![2, 0]]
    );
    let small = machine(json!([
        {"production_type":"input"},{"production_type":"input"},
        {"production_type":"output"},{"production_type":"output"}
    ]));
    assert_eq!(
        small.check_recipe_fluids(&recipe),
        Err(RecipeMismatch::OutputSlots(FluidSlotError::OutOfRange {
            index: 3,
            available: 2
        }))
    );
}

fn slot(index: u32, optional: &[u32]) -> FluidBoxClaim {
    FluidBoxClaim {
        fluidbox_index: index,
        optional_fluidbox_indexes: optional.to_vec(),
    }
}

#[test]
fn slot_identity_accepts_lua_integer_spelling_but_not_rounding() {
    let valid: FluidBoxClaim = serde_json::from_value(json!({
        "fluidbox_index": 2.0, "optional_fluidbox_indexes":[1.0,4]
    }))
    .unwrap();
    assert_eq!(valid, slot(2, &[1, 4]));
    for invalid in [json!(-1), json!(0.9), json!(1.9), json!(4294967296u64)] {
        assert!(
            serde_json::from_value::<FluidIngredient>(json!({
                "name":"water","amount":1,"fluidbox_index":invalid
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<FluidProduct>(json!({
                "name":"oil","amount":2,"fluidbox_index":1,"optional_fluidbox_indexes":[invalid]
            }))
            .is_err()
        );
    }
}

#[test]
fn fixed_claims_reserve_only_present_slots_before_automatic_distribution() {
    let auto = slot(0, &[1, 2]);
    let second = slot(2, &[3, 6]);
    assert_eq!(
        assign_fluid_boxes(3, [&auto, &auto]).unwrap(),
        [vec![0, 1], vec![2]]
    );
    assert_eq!(
        assign_fluid_boxes(5, [&auto, &second, &auto]).unwrap(),
        [vec![0, 3], vec![1, 2], vec![4]]
    );
    assert_eq!(
        assign_fluid_boxes(2, [&auto, &second]).unwrap(),
        [vec![0], vec![1]]
    );
    assert_eq!(
        assign_fluid_boxes(3, [&auto, &second, &auto]),
        Err(FluidSlotError::Capacity {
            required: 4,
            available: 3
        })
    );
    assert_eq!(
        assign_fluid_boxes(4, [&second, &slot(3, &[])]),
        Err(FluidSlotError::Occupied { index: 3 })
    );
    assert_eq!(
        assign_fluid_boxes(4, [&second, &second]),
        Err(FluidSlotError::Occupied { index: 2 })
    );
    assert_eq!(
        assign_fluid_boxes(128, [&slot(128, &[65, 1])]).unwrap(),
        [vec![127, 64, 0]]
    );
    assert_eq!(
        assign_fluid_boxes(128, [&slot(128, &[65]), &slot(65, &[])]),
        Err(FluidSlotError::Occupied { index: 65 })
    );
}

#[test]
fn repeated_fluid_names_at_distinct_temperatures_are_separate_storages() {
    // A Py recipe returns the same material at two different temperatures.
    let recipe: RecipeComponent = serde_json::from_value(json!({
        "results":[{"type":"fluid","name":"water","temperature":20,"amount":1},
                   {"type":"fluid","name":"water","temperature":10,"amount":1}]
    }))
    .unwrap();
    let output = json!({"production_type":"output"});
    assert_eq!(
        machine(json!([output])).check_recipe_fluids(&recipe),
        Err(RecipeMismatch::OutputSlots(FluidSlotError::Capacity {
            required: 2,
            available: 1
        }))
    );
    assert!(
        machine(json!([output, output, output]))
            .check_recipe_fluids(&recipe)
            .is_ok()
    );
    assert_eq!(
        assign_fluid_boxes(3, recipe.fluid_outputs()).unwrap(),
        [vec![0, 1], vec![2]]
    );
}
