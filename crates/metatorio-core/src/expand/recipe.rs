//! Per-craft, pre-net terms shared by expansion, physical ports and scalar pricing.
//! The ordinary expansion iterates borrowed prototypes directly. Only a planner
//! that will reuse a recipe across combinations needs to cache its terms.

use super::*;
use crate::energy::{checked_operating_flow, electric_drain_watts};
use metatorio_data::types::{FluidIngredient, FluidProduct, ItemProduct, Production};

/// Physical port keys before choosing a machine or netting returned fluid.
#[inline]
pub fn recipe_fluid_inlet(ctx: &Context, fluid: &FluidIngredient) -> Option<[Temperature; 2]> {
    ctx.prototype.recipe_fluid_inlet(fluid)
}

#[inline]
pub fn recipe_fluid_outlet(ctx: &Context, fluid: &FluidProduct) -> [Temperature; 2] {
    let t = fluid
        .temperature
        .unwrap_or_else(|| fluid_temperature(ctx, &fluid.name));
    Temperature::new(t)
        .expect("finite recipe temperature")
        .point()
}

pub struct RecipeTerms<'a> {
    ctx: &'a Context<'a>,
    recipe: &'a RecipeComponent,
    inlets: &'a [[Temperature; 2]],
    machine: &'a CraftingMachineComponent,
    fuel: Option<FuelSpec<'a>>,
    silo: Option<&'a RocketSiloComponent>,
    quality: usize,
    /// Crafts per second before modules and any power limit.
    pub base_rate: f64,
    usage: EnergyAmount,
    /// Machine drain and allocated beacon draw, independent of modules.
    pub fixed_watts: f64,
}

pub enum RecipeProduct<'a> {
    Item(&'a ItemProduct, Production),
    Fluid(DualVar, Production),
    RocketCapacity(DualVar, f64),
}

impl<'a> RecipeTerms<'a> {
    pub fn new(mechanic: &'a RecipeMechanic, ctx: &'a Context<'a>) -> Option<Self> {
        Self::from_roles(&MechanicComponents::recipe(mechanic), ctx)
    }

    pub fn from_components(fields: MechanicComponents<'a>, ctx: &'a Context<'a>) -> Option<Self> {
        if fields.kind != MechanicKind::Recipe || !fields.valid_shape() {
            return None;
        }
        Self::from_roles(&fields, ctx)
    }

    fn from_roles(fields: &MechanicComponents<'a>, ctx: &'a Context<'a>) -> Option<Self> {
        let selection = fields.recipe?;
        let device = fields.machine?;
        let modules = fields.modules?;
        let record = ctx.prototype.get(PrototypeGroup::Recipe, &selection.id)?;
        let recipe = record.component::<RecipeComponent>()?;
        let inlets = record.recipe_inlets().ok()?;
        let crafter = ctx.prototype.entity(&device.id)?;
        let machine = crafter.recipe_machine(&selection.id, recipe).ok()?;
        crate::modules::ModuleHost::Crafting(machine, Some(recipe))
            .check_installed(ctx.prototype, device, modules)
            .ok()?;
        let recipe_time = if recipe.energy_required > 0.0 {
            recipe.energy_required
        } else {
            0.5
        };
        let quality = quality_by_level(ctx, quality_level(ctx, &device.quality));
        let speed = machine.speed_at_quality(&device.quality, quality);
        let usage = machine.energy_at_quality(&device.quality, quality);
        let drain = electric_drain_watts(&machine.energy_source, machine.energy_usage, true);
        let beacons = modules
            .get_consumption_for(ctx, machine.effect_receiver.as_ref())
            .max(0.0);
        Some(Self {
            ctx,
            recipe,
            inlets,
            machine,
            fuel: explicit_fuel(fields.fuel?.as_ref()),
            silo: crafter.component::<RocketSiloComponent>(),
            quality: quality_level(ctx, &selection.quality),
            base_rate: speed / recipe_time,
            usage,
            fixed_watts: drain + beacons,
        })
    }

    /// Operating flows only. Add `fixed_watts` once, outside the multiplier.
    /// Every returned demand scales with consumption, emissions
    /// additionally scale with pollution, and fulfillment is independent of
    /// modules. Explicit fuels and heat buffers can cap throughput or change
    /// the resource key itself. They require ordinary expansion.
    pub fn scalable_energy_flows(&self) -> Option<Flow> {
        if self.fuel.is_some() {
            return None;
        }
        match self.machine.energy_source {
            EnergySource::Heat(_) => return None,
            EnergySource::Electric(_)
            | EnergySource::Void
            | EnergySource::Burner(_)
            | EnergySource::Fluid(_) => {}
        }
        let mut fulfillment = 1.0;
        let flow = self.energy(&Effect::default(), &mut fulfillment)?;
        (fulfillment == 1.0).then_some(flow)
    }

    fn energy(&self, effects: &Effect, fulfillment: &mut f64) -> Option<Flow> {
        checked_operating_flow(
            self.ctx,
            &self.machine.energy_source,
            self.usage,
            effects,
            self.fuel.as_ref(),
            fulfillment,
        )
    }

    /// Positive quantities per craft, before applying the consumption sign.
    pub fn ingredients(&self) -> impl Iterator<Item = (DualVar, f64)> + '_ {
        self.recipe
            .ingredients
            .iter()
            .scan(self.inlets.iter(), |inlets, ingredient| {
                Some(match ingredient {
                    Ingredient::Item(item) => {
                        let q = recipe_ingredient_quality(self.ctx, self.quality, item);
                        (
                            DualVar::Item(IdWithQuality::new(
                                &item.name,
                                quality_name(self.ctx, q),
                            )),
                            f64::from(item.amount),
                        )
                    }
                    Ingredient::Fluid(fluid) => (
                        DualVar::Fluid {
                            name: fluid.name.clone(),
                            temperature: *inlets.next().expect("one inlet per fluid ingredient"),
                        },
                        fluid.amount,
                    ),
                })
            })
    }

    pub fn item_key(&self, item: &ItemProduct, level: usize) -> DualVar {
        let q = recipe_output_quality(self.ctx, self.quality, item, level);
        DualVar::Item(IdWithQuality::new(&item.name, quality_name(self.ctx, q)))
    }

    pub fn for_each_product(&self, mut emit: impl FnMut(RecipeProduct<'a>)) {
        if let Some(silo) = self.silo {
            let parts = silo.rocket_parts_required.max(1) as f64;
            let flow = if silo.launch_to_space_platforms {
                DualVar::RocketWeightCapacity
            } else {
                DualVar::RocketSlotCapacity
            };
            let capacity = launch_capacity(self.ctx.prototype, silo);
            emit(RecipeProduct::RocketCapacity(flow, capacity / parts));
            if self.ctx.batch_balances {
                emit(RecipeProduct::RocketCapacity(
                    super::launch::batch_port(silo.launch_to_space_platforms, capacity),
                    capacity / parts,
                ));
            }
            return;
        }
        for product in &self.recipe.results {
            match product {
                Product::Item(item) => emit(RecipeProduct::Item(item, item.normalized_output())),
                Product::Fluid(fluid) => {
                    let flow = DualVar::Fluid {
                        name: fluid.name.clone(),
                        temperature: recipe_fluid_outlet(self.ctx, fluid),
                    };
                    emit(RecipeProduct::Fluid(flow, fluid.normalized_output()));
                }
            }
        }
    }
}

pub(super) fn expand_recipe_into(
    fields: &MechanicComponents<'_>,
    ctx: &Context,
    temp: &mut TempFlow,
    products: Option<&mut TempFlow>,
) -> Option<()> {
    let terms = RecipeTerms::from_roles(fields, ctx)?;
    let effects = recipe_effects(
        terms.machine,
        terms.recipe,
        ctx.game
            .recipe_productivity
            .get(&fields.recipe?.id)
            .copied()
            .unwrap_or_default(),
        fields.modules?.combined_effect(
            ctx,
            Some(&fields.machine?.id),
            terms.machine.effect_receiver.as_ref(),
        ),
    );
    let mut fulfillment = 1.0;
    for (flow, rate) in terms.energy(&effects, &mut fulfillment)? {
        temp.add(flow, rate);
    }
    if terms.fixed_watts != 0.0 {
        temp.add(DualVar::Electricity, -terms.fixed_watts);
    }
    let scale = terms.base_rate * (1.0 + effects.speed).max(0.0) * fulfillment;
    for (flow, amount) in terms.ingredients() {
        temp.add(flow, -amount * scale);
    }

    let temp = products.unwrap_or(temp);
    let distribution =
        calc_quality_distribution(ctx, effects.quality, terms.quality, quality_limit(ctx));
    let amount = |p: Production| (p.base + p.productivity * effects.productivity) * scale;
    terms.for_each_product(|product| match product {
        RecipeProduct::Item(item, p) => {
            let total = amount(p);
            for (level, probability) in distribution.iter().copied().enumerate() {
                if probability != 0.0 {
                    temp.add(terms.item_key(item, level), total * probability);
                }
            }
        }
        RecipeProduct::Fluid(flow, p) => temp.add(flow, amount(p)),
        RecipeProduct::RocketCapacity(flow, capacity) => {
            temp.add(flow, capacity * scale * (1.0 + effects.productivity))
        }
    });
    Some(())
}
