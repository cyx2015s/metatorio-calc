//! Optional projection of Factorio catalog components into display facts.
use ecs_app::App;
use metatorio_data::locale::{localized_name, plain_text};
use metatorio_data::{
    BeaconComponent, BoilerComponent, BurnerGeneratorComponent, CraftingMachineComponent,
    EntityComponent, FluidComponent, FusionGeneratorComponent, FusionReactorComponent,
    GeneratorComponent, ItemComponent, MiningDrillComponent, PrototypeBaseComponent,
    QualityComponent, ReactorComponent, RecipeComponent, ResourceEntityComponent,
    store::PrototypeGroup,
};
use metatorio_games::Provider;
use metatorio_runtime::factorio::browse::{
    Browser, FlowAmount, Prototype, PrototypeDetail, install_service,
};
use metatorio_runtime::prototype::{
    EditorFacts, effective_probability, effective_recipe_categories, effective_resource_category,
    surface_condition_text,
};
use std::sync::Arc;

pub fn install(app: &mut App) {
    install_service(app);
    app.provide::<Provider>(
        Provider::new::<Browser>(
            "details",
            "原型详情",
            "原型组件、本地化名称和计算依据",
            Arc::new(details),
        )
        .preferred(),
    );
}

/// Plugins may reuse the built-in projection and add their own facts.
pub fn details(
    Prototype {
        store,
        locale,
        kind,
        name,
    }: Prototype<'_>,
) -> Result<Option<PrototypeDetail>, String> {
    // The generated namespace resolves ordinary requests. A UI equipment
    // alias may only select a real member of that family. Unknown groups
    // never silently pick a same-named entity.
    let record = if let Some(group) = PrototypeGroup::named(kind) {
        store.get(group, name)
    } else if let Some(family) = metatorio_runtime::prototype::EQUIPMENT
        .iter()
        .find(|f| f.catalog == kind)
    {
        store.entity(name).filter(|&r| family.accepts(r))
    } else {
        metatorio_data::PROTOTYPES
            .iter()
            .find(|s| s.name == kind)
            .and_then(|s| store.get(s.group, name))
            .filter(|r| r.type_ == kind)
    };
    let Some(record) = record else {
        return Ok(None);
    };
    let mut detail = PrototypeDetail {
        editor: EditorFacts::read(store, record),
        name: record.name.clone(),
        localized_name: localized_name(locale, kind, &record.name),
        kind: kind.into(),
        ..Default::default()
    };
    if let Some(base) = record.component::<PrototypeBaseComponent>() {
        detail.subgroup = base.subgroup.clone();
        detail.order = base.order.clone();
        detail.hidden = base.hidden;
    }
    if let Some(item) = record.component::<ItemComponent>() {
        detail.stack_size = Some(f64::from(item.stack_size));
        detail.fuel_value_j = item.fuel_value.map(|value| value.amount);
        detail.fuel_categories = item.fuel_categories.clone();
        detail.burnt_result = item.burnt_result.clone();
        detail.spoil_result = item.spoil_result.clone().unwrap_or_default();
        detail.spoil_ticks = item.spoil_ticks;
        detail.plant_result = item.plant_result.clone().unwrap_or_default();
        detail.launchable = !item.rocket_launch_products.is_empty();
        detail.rocket_launch_products = item
            .rocket_launch_products
            .iter()
            .map(|product| product.name.clone())
            .collect();
    }
    if let Some(recipe) = record.component::<RecipeComponent>() {
        detail.categories = effective_recipe_categories(recipe);
        detail.category = Some(detail.categories.join(", "));
        detail.energy_required = Some(recipe.energy_required);
        detail.maximum_productivity = Some(recipe.maximum_productivity);
        detail.surface_conditions = recipe
            .surface_conditions
            .iter()
            .map(|condition| {
                let mut display = condition.clone();
                if let Some(label) = locale.get(&format!("surface-property/{}", condition.property))
                {
                    display.property = plain_text(label);
                }
                surface_condition_text(&display)
            })
            .collect();
        detail.ingredients = recipe.ingredients.iter().map(ingredient_flow).collect();
        detail.results = recipe.results.iter().map(product_flow).collect();
        if recipe.energy_required > 0.0 {
            for flow in detail
                .ingredients
                .iter_mut()
                .chain(detail.results.iter_mut())
            {
                let rate = flow.amount / recipe.energy_required;
                flow.base_rate = rate.is_finite().then_some(rate);
            }
        }
    }
    if let Some(machine) = record.component::<CraftingMachineComponent>() {
        detail.crafting_speed = Some(machine.crafting_speed);
        detail.allowed_module_categories = machine
            .allowed_module_categories
            .clone()
            .unwrap_or_default();
        detail.energy_usage_j = Some(machine.energy_usage.amount);
        detail.categories = machine.crafting_categories.clone();
    }
    if let Some(drill) = record.component::<MiningDrillComponent>() {
        detail.categories = drill.resource_categories.clone();
        detail.allowed_module_categories =
            drill.allowed_module_categories.clone().unwrap_or_default();
    }
    if let Some(beacon) = record.component::<BeaconComponent>() {
        detail.allowed_module_categories =
            beacon.allowed_module_categories.clone().unwrap_or_default();
    }
    if let Some(r#gen) = record.component::<GeneratorComponent>() {
        detail.effectivity = Some(r#gen.effectivity);
        detail.max_power_output_j = r#gen.max_power_output.map(|value| value.amount);
        detail.maximum_temperature = Some(r#gen.maximum_temperature);
        detail.fluid_usage_per_tick = Some(r#gen.fluid_usage_per_tick);
        detail.fluid_filter = r#gen.fluid_box.filter.clone();
    }
    if let Some(burner_gen) = record.component::<BurnerGeneratorComponent>() {
        detail.effectivity = Some(burner_gen.burner.effectivity);
        detail.max_power_output_j = Some(burner_gen.max_power_output.amount);
        detail.fuel_categories = burner_gen.burner.fuel_categories.clone();
    }
    if let Some(boiler) = record.component::<BoilerComponent>() {
        detail.energy_consumption_j = Some(boiler.energy_consumption.amount);
        detail.target_temperature = boiler.target_temperature;
        detail.fluid_filter = boiler.fluid_box.filter.clone();
    }
    if let Some(reactor) = record.component::<ReactorComponent>() {
        detail.heat_output_j = reactor
            .can_supply_heat()
            .then_some(reactor.consumption.amount);
        detail.neighbour_bonus = Some(reactor.neighbour_bonus);
        detail.heating_radius = Some(reactor.heating_radius);
    }
    if let Some(reactor) = record.component::<FusionReactorComponent>() {
        detail.fluid_filter = reactor.input_fluid_box.filter.clone();
        detail.output_fluid_filter = reactor.output_fluid_box.filter.clone();
        detail.fluid_usage_per_tick = Some(reactor.max_fluid_usage);
        detail.target_temperature = reactor.target_temperature.or_else(|| {
            reactor
                .output_fluid_box
                .filter
                .as_deref()
                .and_then(|name| store.get(PrototypeGroup::Fluid, name))
                .and_then(|r| r.component::<FluidComponent>())
                .map(|f| f.default_temperature)
        });
        detail.fusion_fuel_power_j = reactor
            .output_fluid_box
            .filter
            .as_deref()
            .and_then(|name| store.get(PrototypeGroup::Fluid, name))
            .and_then(|r| r.component::<FluidComponent>())
            .map(|f| {
                reactor.max_fluid_usage
                    * f.heat_capacity().amount
                    * detail.target_temperature.unwrap_or(0.0)
                    / reactor.burner.effectivity
            });
        detail.energy_consumption_j = Some(reactor.power_input.amount);
        detail.neighbour_bonus = Some(reactor.neighbour_bonus);
    }
    if let Some(generator) = record.component::<FusionGeneratorComponent>() {
        detail.fluid_filter = generator.input_fluid_box.filter.clone();
        detail.output_fluid_filter = generator.output_fluid_box.filter.clone();
        detail.fluid_usage_per_tick = Some(generator.max_fluid_usage);
        detail.max_power_output_j = generator.energy_source.output_flow_limit.map(|p| p.amount);
        detail.effectivity = Some(generator.effectivity);
    }
    if let Some(resource) = record.component::<ResourceEntityComponent>() {
        detail.categories = vec![effective_resource_category(resource)];
        if let Some(entity) = record.component::<EntityComponent>()
            && let Some(minable) = entity.minable()
        {
            detail.energy_required = Some(minable.mining_time);
            detail.results = minable.results.iter().map(product_flow).collect();
            if let Some(result) = &minable.result {
                detail.results.push(FlowAmount {
                    kind: "item".into(),
                    name: result.clone(),
                    amount: f64::from(minable.count.unwrap_or(1)),
                    probability: 1.0,
                    ..Default::default()
                });
            }
            if let Some(fluid) = &minable.required_fluid {
                detail.ingredients.push(FlowAmount {
                    kind: "fluid".into(),
                    name: fluid.clone(),
                    amount: minable.fluid_amount / 10.0,
                    probability: 1.0,
                    ..Default::default()
                });
            }
            if minable.mining_time > 0.0 {
                for flow in detail
                    .ingredients
                    .iter_mut()
                    .chain(detail.results.iter_mut())
                {
                    let rate = flow.amount / minable.mining_time;
                    flow.base_rate = rate.is_finite().then_some(rate);
                }
            }
        }
    }

    if let Some(fluid) = record.component::<FluidComponent>() {
        detail.default_temperature = Some(fluid.default_temperature);
        detail.maximum_temperature = Some(fluid.max_temperature());
    }
    if let Some(quality) = record.component::<QualityComponent>() {
        detail.quality_level = Some(quality.level);
        detail.quality_next = quality.next.clone();
        detail.quality_next_probability = Some(quality.next_probability);
        detail.quality_crafting_speed = quality.crafting_machine_speed_multiplier;
        detail.quality_module_speed = quality.module_speed_multiplier;
        detail.quality_module_productivity = quality.module_productivity_multiplier;
    }
    detail.calculation = crate::calculation_detail(store, record);
    Ok(Some(detail))
}

fn ingredient_flow(ingredient: &metatorio_data::types::Ingredient) -> FlowAmount {
    use metatorio_data::types::Ingredient;
    match ingredient {
        Ingredient::Item(item) => FlowAmount {
            kind: "item".to_string(),
            name: item.name.clone(),
            amount: f64::from(item.amount),
            quality_min: item.quality_min.clone(),
            quality_max: item.quality_max.clone(),
            quality_change: (item.quality_change != 0).then_some(i32::from(item.quality_change)),
            ..Default::default()
        },
        Ingredient::Fluid(fluid) => FlowAmount {
            kind: "fluid".to_string(),
            name: fluid.name.clone(),
            amount: fluid.amount,
            temperature: fluid.temperature,
            min_temperature: fluid.minimum_temperature,
            max_temperature: fluid.maximum_temperature,
            ..Default::default()
        },
    }
}

fn product_flow(product: &metatorio_data::types::Product) -> FlowAmount {
    use metatorio_data::types::{Product, Production};
    match product {
        Product::Item(item) => {
            let Production { base, productivity } = item.normalized_output();
            FlowAmount {
                kind: "item".to_string(),
                name: item.name.clone(),
                amount: base,
                probability: effective_probability(
                    item.probability_info.independent_probability,
                    item.probability_info.shared_probability.min,
                    item.probability_info.shared_probability.max,
                ),
                amount_min: item.amount_min.map(f64::from),
                amount_max: item.amount_max.map(f64::from),
                productivity,
                quality_min: item.quality_min.clone(),
                quality_max: item.quality_max.clone(),
                quality_change: (item.quality_change != 0)
                    .then_some(i32::from(item.quality_change)),
                ..Default::default()
            }
        }
        Product::Fluid(fluid) => {
            let Production { base, productivity } = fluid.normalized_output();
            FlowAmount {
                kind: "fluid".to_string(),
                name: fluid.name.clone(),
                amount: base,
                probability: effective_probability(
                    fluid.probability_info.independent_probability,
                    fluid.probability_info.shared_probability.min,
                    fluid.probability_info.shared_probability.max,
                ),
                amount_min: fluid.amount_min,
                amount_max: fluid.amount_max,
                productivity,
                temperature: fluid.temperature,
                ..Default::default()
            }
        }
    }
}
