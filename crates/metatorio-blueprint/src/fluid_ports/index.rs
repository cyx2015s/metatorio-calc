//! The cached value never holds the originating store. This keeps the
//! catalog's projection cache acyclic, even for force-specific imports.
use super::*;

pub(super) struct Index(pub(super) FluidPortRegistry);

impl Projection for Index {
    fn build(store: &PrototypeStore) -> Self {
        let mut physical = PhysicalTables {
            direct: direct::load(store),
            ..Default::default()
        };
        for (r, crafter) in store.query::<CraftingMachineComponent>() {
            // Silos have recipe slots too, but their launch behavior does
            // not make them ordinary crafting cells.
            if r.component::<metatorio_data::RocketSiloComponent>()
                .is_none()
            {
                let furnace = r.component::<FurnaceComponent>();
                let reach = furnace.map(|p| p.circuit_wire_max_distance).or_else(|| {
                    r.component::<AssemblingMachineComponent>()
                        .map(|p| p.circuit_wire_max_distance)
                });
                physical.crafting.insert(
                    r.name.clone(),
                    CraftingEntity {
                        size: footprint(r),
                        is_furnace: furnace.is_some(),
                        electric: Some(matches!(crafter.energy_source, EnergySource::Electric(_))),
                        wire_reach: reach.and_then(|d| wire_reach(r, d)),
                        result_offset: crafter
                            .vector_to_place_result
                            .as_ref()
                            .and_then(crate::catalog::parse_vec2),
                    },
                );
            }
            let (machine, source) = MachinePorts::parse(crafter, r.component());
            if let Some(interface) = source {
                physical.energy.insert(r.name.clone(), interface);
            }
            if !machine.faces.is_empty() {
                physical.ports.insert(r.name.clone(), machine);
            }
        }
        for (r, recipe) in store.query::<RecipeComponent>() {
            physical.recipe(&r.name, recipe);
        }

        let constants = store.resource::<LayoutConstants>();
        let signal = |key: &str| constants.is_some_and(|c| c.virtual_signals.contains(key));
        let mut clock_lane_rates = HashMap::new();
        if signal("signal-T") && combinator(store, "arithmetic-combinator", (1, 2), 9., true) {
            for (r, b) in store.query::<TransportBeltComponent>() {
                if b.circuit_wire_max_distance >= 9.
                    && let Some(belt) = r.component::<TransportBeltConnectableComponent>()
                    && belt.speed > 0.
                {
                    clock_lane_rates.insert(r.name.clone(), belt.speed * 60. * 4.);
                }
            }
        }
        let pulse_counter = signal("signal-each")
            && combinator(store, "decider-combinator", (1, 2), 9., true)
            && combinator(store, "constant-combinator", (1, 1), 9., false);
        let inserters = store
            .query::<InserterComponent>()
            .filter_map(|(r, arm)| Some((r.name.clone(), InserterSpec::read(r, arm)?)))
            .collect();
        let channels = store
            .restrictions()
            .filter(|rules| rules.has_beacon_channels())
            .map(|rules| Arc::new(profile::channels::ChannelLayout::new(rules, store)));
        let mut result = FluidPortRegistry {
            physical: Arc::new(physical),
            piping: Arc::new(pipes::Piping::load(store)),
            roboports: construction_bases(store),
            sorting: sorting::Sorting::load(store),
            transfer: transfer::Catalog::load(store),
            reclamation: reclamation::Catalog::load(store),
            // SE overload is a script signal, not implied by a [1,0] transmission curve.
            receiver_limit: signal("se-beacon-overload").then_some(1),
            inserters,
            clock_lane_rates,
            pulse_counter,
            channels,
            cleanup_chest: store.entity("steel-chest").is_some_and(|r| {
                r.component::<metatorio_data::ContainerComponent>()
                    .is_some()
                    && visible(r)
            }),
            ..Default::default()
        };
        result.pipes = result.pipe_family(|_| true);
        Self(result)
    }
}

impl PhysicalTables {
    fn recipe(&mut self, name: &str, recipe: &RecipeComponent) {
        let mut fluids = RecipeFluids::default();
        let mut items = std::collections::HashSet::new();
        let mut liquids = std::collections::HashSet::new();
        for ingredient in &recipe.ingredients {
            match ingredient {
                Ingredient::Item(i) => {
                    items.insert(i.name.as_str());
                }
                Ingredient::Fluid(i) => {
                    liquids.insert(i.name.as_str());
                    fluids.push(FluidPortKind::Input, &i.name, &i.boxes);
                }
            }
        }
        let mut catalysts = Vec::new();
        let mut fluid_catalysts = Vec::new();
        for product in &recipe.results {
            match product {
                Product::Fluid(f) => {
                    if liquids.remove(f.name.as_str()) {
                        fluid_catalysts.push(f.name.clone());
                    }
                    fluids.push(FluidPortKind::Output, &f.name, &f.boxes);
                }
                Product::Item(i) => {
                    if items.remove(i.name.as_str()) {
                        catalysts.push(i.name.clone());
                    }
                }
            }
        }
        if !catalysts.is_empty() {
            self.recipe_catalysts.insert(name.into(), catalysts);
        }
        if !fluid_catalysts.is_empty() {
            self.recipe_fluid_catalysts
                .insert(name.into(), fluid_catalysts);
        }
        if !fluids.is_empty() {
            self.recipe_fluids.insert(name.into(), fluids);
        }

        let solids = || {
            recipe.results.iter().filter_map(|result| match result {
                Product::Item(i) => Some(i),
                Product::Fluid(_) => None,
            })
        };
        let total = output_distribution(solids());
        self.recipe_stats.insert(name.into(), total);
        // Constant belt load can still hide a variable choice of product.
        // Preserve covariance between repeated entries of one product.
        if recipe.results.len() < 2 && total.var_per_craft <= 1e-9 {
            return;
        }
        let mut grouped = HashMap::<_, Vec<_>>::new();
        for item in solids() {
            grouped.entry(item.name.as_str()).or_default().push(item);
        }
        let random: HashMap<_, _> = grouped
            .into_iter()
            .filter_map(|(key, rows)| {
                let stats = output_distribution(rows);
                (stats.var_per_craft > 1e-9 && stats.mean_per_craft > 0.)
                    .then(|| (key.to_owned(), stats))
            })
            .collect();
        if !random.is_empty() {
            self.variable_results.insert(name.into(), random);
        }
    }
}

impl InserterSpec {
    fn read(r: PrototypeRecord<'_>, arm: &InserterComponent) -> Option<Self> {
        let entity = r.component::<EntityComponent>()?;
        if !visible(r)
            || flags(r).not_rotatable
            || !matches!(arm.energy_source, EnergySource::Electric(_))
            || entity
                .collision_box
                .is_some_and(|b| b.0.0 < -0.5 || b.0.1 < -0.5 || b.1.0 > 0.5 || b.1.1 > 0.5)
            || [entity.tile_width, entity.tile_height]
                .into_iter()
                .flatten()
                .any(|n| n != 1)
        {
            return None;
        }
        let (px, py) = crate::catalog::parse_vec2(&arm.pickup_position)?;
        let (dx, dy) = crate::catalog::parse_vec2(&arm.insert_position)?;
        let reach = (-py).round() as i32;
        if !arm.rotation_speed.is_finite()
            || arm.rotation_speed <= 0.
            || !arm.extension_speed.is_finite()
            || arm.extension_speed <= 0.
            || reach < 1
            || px.round() != 0.
            || dx.round() != 0.
            || dy.round() != f64::from(reach)
        {
            return None;
        }
        Some(Self {
            reach,
            rotation: arm.rotation_speed,
            extension: arm.extension_speed,
            bulk: arm.bulk,
            use_tech: arm.uses_inserter_stack_size_bonus,
            bonus: u32::from(arm.stack_size_bonus.unwrap_or_default()),
            filters: usize::from(arm.filter_count.unwrap_or_default()),
            max_stack: u32::from(arm.max_belt_stack_size.unwrap_or(1)),
            waits: arm.wait_for_full_hand,
        })
    }
}
