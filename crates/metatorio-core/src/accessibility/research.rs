//! Prototype-level opportunities to perform a research action. This graph
//! has no history of completed actions, cumulative counts or graded stock.
use super::{AccessFact, Accessible, Requirement, Sources, mining_route};
use metatorio_data::{
    EntityComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::TechnologyTrigger,
};

impl Sources<'_> {
    pub(super) fn trigger_requirement(
        &self,
        store: &PrototypeStore,
        trigger: &TechnologyTrigger,
    ) -> Option<Requirement> {
        match trigger {
            TechnologyTrigger::CraftItem(craft) => {
                // Every quality filter requires a way to make this item.
                // Preserve the graph's prototype-level approximation.
                let name = craft.item_name();
                let item = Accessible::Item(name.to_owned());
                // A declared device is a possible scripted producer. Mining,
                // loot and a supplied item alone cannot replace a craft.
                let mut routes = self.devices.routes(&item);
                self.append_recipe_routes(&item, &mut routes);
                // A listed item with no producers can still be mined or
                // stocked. Only a missing prototype leaves this unresolved.
                if routes.is_empty()
                    && store.item(name).is_none()
                    && store.retired(PrototypeGroup::Item, name).is_none()
                {
                    return Some(Requirement::Fact(AccessFact::NotBanned(item)));
                }
                Some(Requirement::All(vec![
                    Requirement::Node(item),
                    Requirement::Any(routes),
                ]))
            }
            TechnologyTrigger::BuildEntity(build) => {
                let name = build.entity_name();
                if store.retired(PrototypeGroup::Entity, name).is_some() {
                    return Some(Requirement::Any(Vec::new()));
                }
                // A pre-existing entity (including a natural spawn) cannot
                // stand in for building another. Resolve placing items, not
                // the existence of the entity. Unknown scripted placement
                // stays optimistic, subject to an explicit ban.
                let permitted =
                    Requirement::Fact(AccessFact::NotBanned(Accessible::Entity(name.to_owned())));
                let routes = self.placement_routes(store, name);
                Some(if routes.is_empty() {
                    permitted
                } else {
                    Requirement::All(vec![permitted, Requirement::Any(routes)])
                })
            }
            TechnologyTrigger::MineEntity(mine) => {
                let routes = mine.entities().iter().map(|name| {
                    // Hand mining also counts. Check the original extraction
                    // conditions even when none of its drops is requested.
                    if let Some(entity) = store
                        .entity(name)
                        .and_then(|r| r.component::<EntityComponent>())
                    {
                        return match entity.minable() {
                            Some(properties) => mining_route(name, properties),
                            None => Requirement::Any(Vec::new()),
                        };
                    }
                    if store.retired(PrototypeGroup::Entity, name).is_some() {
                        return Requirement::Any(Vec::new());
                    }
                    Requirement::Fact(AccessFact::NotBanned(Accessible::Entity(name.clone())))
                });
                Some(Requirement::Any(routes.collect()))
            }
            // The catalog cannot reconstruct arbitrary game events.
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{AccessibilityOptions, Accessible::*, build_graph, factorio::VANILLA};
    use metatorio_data::store::PrototypeStore;
    use serde_json::json;

    #[test]
    fn vanilla_research_needs_a_way_to_craft_even_with_a_lab_in_stock() {
        let graph = build_graph(&VANILLA);
        let open = graph.compute(&AccessibilityOptions::default());
        for name in [
            "automation",
            "agricultural-science-pack",
            "holmium-processing",
            "cryogenic-science-pack",
        ] {
            assert!(open.is_accessible(&Tech(name.into())), "{name}");
        }
        let lab = Item("lab".into());
        for blocked in [
            lab.clone(),
            Recipe("lab".into()),
            Item("transport-belt".into()),
        ] {
            let access = graph.compute(&AccessibilityOptions {
                forced_accessible: (blocked != lab).then(|| lab.clone()).into_iter().collect(),
                forced_inaccessible: [blocked].into_iter().collect(),
                ..Default::default()
            });
            assert!(access.is_accessible(&Tech("electronics".into())));
            assert!(!access.is_accessible(&Tech("automation-science-pack".into())));
            assert!(!access.is_accessible(&Recipe("automation-science-pack".into())));
            assert!(!access.is_accessible(&Tech("automation".into())));
        }
    }

    #[test]
    fn a_visible_casting_recipe_needs_its_technology_to_unlock_steam_power() {
        let graph = build_graph(&VANILLA);
        let casting = Recipe("casting-iron".into());
        let research = Tech("foundry".into());
        let steam = Tech("steam-power".into());
        let pipe = Recipe("pipe".into());
        let mut options = AccessibilityOptions::default();
        // Keep the foundry and molten iron, but remove smelting and
        // recycling so casting is the only possible source of plates.
        options.forced_accessible.extend([
            casting.clone(),
            Entity("foundry".into()),
            Fluid("molten-iron".into()),
        ]);
        options.forced_inaccessible.extend([
            Recipe("iron-plate".into()),
            Tech("recycling".into()),
            research.clone(),
        ]);
        let access = graph.compute(&options);
        assert!(access.is_accessible(&casting));
        assert!(!access.is_item_accessible("iron-plate"));
        let plates = Item("iron-plate".into());
        options.forced_accessible.insert(plates.clone());
        let stocked = graph.compute(&options);
        assert!(stocked.is_item_accessible("iron-plate"));
        assert!(!stocked.is_accessible(&steam));
        assert!(!stocked.is_accessible(&pipe));

        options.forced_accessible.shift_remove(&plates);
        options.forced_inaccessible.shift_remove(&research);
        options.forced_accessible.insert(research);
        let granted = graph.compute(&options);
        assert!(granted.is_item_accessible("iron-plate"));
        assert!(granted.is_accessible(&steam));
        assert!(granted.is_accessible(&pipe));
    }

    #[test]
    fn vanilla_mining_accepts_either_iceberg_and_needs_acid_to_extract_uranium() {
        let graph = build_graph(&VANILLA);
        let mut options = AccessibilityOptions::default();
        options.forced_accessible.extend([
            Tech("planet-discovery-aquilo".into()),
            Tech("uranium-mining".into()),
            Item("uranium-ore".into()),
        ]);
        let lithium = Tech("lithium-processing".into());
        let uranium = Tech("uranium-processing".into());
        assert!(graph.compute(&options).is_accessible(&uranium));
        options.forced_inaccessible.extend([
            Entity("lithium-iceberg-big".into()),
            Fluid("sulfuric-acid".into()),
        ]);
        let access = graph.compute(&options);
        assert!(access.is_accessible(&lithium));
        assert!(access.is_accessible(&Entity("uranium-ore".into())));
        assert!(!access.is_accessible(&uranium));
        options
            .forced_inaccessible
            .insert(Entity("lithium-iceberg-huge".into()));
        assert!(!graph.compute(&options).is_accessible(&lithium));
    }

    #[test]
    fn space_science_needs_a_new_collector_even_if_one_exists() {
        let graph = build_graph(&VANILLA);
        let entity = Entity("asteroid-collector".into());
        let item = Item("asteroid-collector".into());
        let researched = Tech("space-science-pack".into());
        let recipe = Recipe("space-science-pack".into());
        let mut options = AccessibilityOptions::default();
        options
            .forced_accessible
            .insert(Tech("space-platform".into()));
        assert!(graph.compute(&options).is_accessible(&recipe));

        options.forced_inaccessible.insert(entity.clone());
        let banned = graph.compute(&options);
        assert!(banned.is_accessible(&item));
        assert!(!banned.is_accessible(&researched));

        // One collector is already present. No item is available to build another.
        options.forced_inaccessible.clear();
        options.forced_inaccessible.insert(item);
        options.forced_accessible.insert(entity);
        assert!(!graph.compute(&options).is_accessible(&recipe));
        options.forced_accessible.insert(researched);
        assert!(graph.compute(&options).is_accessible(&recipe));
    }

    #[test]
    fn mining_a_sample_does_not_replace_its_retired_crafting_route() {
        use metatorio_data::profile::{context_id, prepare};

        let raw = serde_json::to_vec(&json!({
            "item":{"sample":{"stack_size":10}},
            "resource":{"vein":{"minable":{"mining_time":1,"result":"sample"}}},
            "recipe":{"synthesize":{"enabled":false,
                "results":[{"type":"item","name":"sample","amount":1}]}},
            "technology":{"inspect":{"research_trigger":{"type":"craft-item","item":"sample"}}}
        }))
        .unwrap();
        for action in ["enabled_recipes", "disabled_recipes"] {
            let rules = json!({"version":2,"base_context":context_id(&raw),"force":"lab",
            "save":"mine","revision":"1","selections":[{
                "source":"research","choice":"test",(action):["synthesize"]
            }]});
            let prepared = prepare(&raw, &rules.to_string()).unwrap();
            let graph = build_graph(&prepared.store);
            let mut options = AccessibilityOptions::default();
            options.forced_accessible.insert(Entity("vein".into()));
            let access = graph.compute(&options);
            assert!(access.is_item_accessible("sample"));
            let inspect = Tech("inspect".into());
            assert_eq!(access.is_accessible(&inspect), action == "enabled_recipes");
            options.forced_accessible.insert(inspect.clone());
            assert!(graph.compute(&options).is_accessible(&inspect));
        }
    }

    #[test]
    fn unknown_triggers_remain_optimistic_but_respect_direct_bans() {
        let store = PrototypeStore::load(&json!({
            "technology":{
                "script":{"research_trigger":{"type":"scripted"}},
                "partial":{"research_trigger":{"type":"mine-entity","entities":["missing"]}},
                "build":{"research_trigger":{"type":"build-entity","entity":{"name":"missing"}}},
                "make":{"research_trigger":{"type":"craft-item","item":"scripted-output"}}
            }
        }))
        .unwrap();
        let graph = build_graph(&store);
        let mut options = AccessibilityOptions::default();
        for blocked in [false, true, false] {
            options.forced_inaccessible.clear();
            if blocked {
                options
                    .forced_inaccessible
                    .extend([Item("scripted-output".into()), Entity("missing".into())]);
            }
            let access = graph.compute(&options);
            assert!(access.is_accessible(&Tech("script".into())));
            assert_eq!(access.is_accessible(&Tech("partial".into())), !blocked);
            assert_eq!(access.is_accessible(&Tech("build".into())), !blocked);
            assert_eq!(access.is_accessible(&Tech("make".into())), !blocked);
        }
    }
}
