use super::*;
use crate::{
    BeltTier, FluidPortRegistry, LayoutOptions, ProductionDemand, boundary,
    decode_blueprint_string,
    dense::demand::{
        project,
        tests::{DATA, scenario},
    },
    encode_blueprint_string, verify_generated,
};

use metatorio_data::store::PrototypeStore;

fn options() -> LayoutOptions {
    LayoutOptions {
        belt_tier: BeltTier::Blue,
        pole: Some(crate::PoleSpec {
            name: "substation".into(),
            footprint: (2, 2),
            supply_radius: 9.,
            wire_reach: 18.,
        }),
        inserter_name: "bulk-inserter".into(),
        tech_bonuses: crate::TechBonuses {
            bulk_inserter_capacity_bonus: 11,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn routed(
    count: usize,
    store: &PrototypeStore,
    ports: &FluidPortRegistry,
    options: &LayoutOptions,
) -> Option<Candidate> {
    let (mut factory, status) = scenario("recycler", &[("scrap-recycling", count as f64)]);
    factory.environment.planet = Some("fulgora".into());
    let game = Default::default();
    let source = ProductionDemand::extract(&factory, &status, store, ports, &game).unwrap();
    let plan = source.material_plan(&LayoutOptions::default()).unwrap();
    let demand = project(&plan, store, ports).unwrap();
    let parts = Parts {
        options,
        ports,
        speed: options.effective_belt_spec().items_per_sec,
    };
    let bound = Cell::new(10000);
    let mut best = None;
    search(&source, &demand, &parts, &bound, &mut |trial| {
        let c = trial.unwrap();
        if c.layout.area() >= bound.get() {
            return;
        }
        let audit = verify_generated(&c.blueprint, options, &c.plan, &c.layout, store, ports);
        assert!(audit.passed, "{audit:?}");
        bound.set(c.layout.area());
        best = Some(c);
    });
    best
}

#[test]
fn real_chutes_share_a_disjoint_cargo_hold_with_independent_filters() {
    let (store, ports) = &*DATA;
    let opt = options();
    for count in [4, 9] {
        let c = routed(count, store, ports, &opt)
            .unwrap_or_else(|| panic!("missing layout for {count} sources"));
        let budget = boundary::measure(&c.plan, &c.layout, &opt);
        assert!(budget.is_minimal());
        assert_eq!((budget.input_ports, budget.output_ports), (1, 12));
        assert_eq!(c.layout.total_machines, count);
        let (&id, inventory) = c.plan.transfer_inventories.first_key_value().unwrap();
        assert_eq!(inventory.footprint, (9, 9));
        assert_eq!(inventory.items.len(), 12);
        let bp = decode_blueprint_string(&encode_blueprint_string(&c.blueprint).unwrap()).unwrap();
        let silo = bp
            .entities
            .iter()
            .position(|e| e.entity_number == id)
            .unwrap();
        assert_eq!(bp.entities[silo].recipe.as_deref(), Some("rocket-part"));
        assert_eq!(
            bp.entities[silo].recipe_quality.as_deref(),
            Some("uncommon")
        );
        assert!(bp.entities[silo].quality.is_none());
        let valid = |bp: &crate::Blueprint, plan: &crate::FactoryPlan| {
            verify_generated(bp, &opt, plan, &c.layout, store, ports).passed
        };
        assert!(valid(&bp, &c.plan));
        let mut edited = bp.clone();
        edited.entities[silo].recipe_quality = None;
        assert!(!valid(&edited, &c.plan));
        let mut edited = bp.clone();
        edited
            .entities
            .iter_mut()
            .find(|e| e.use_filters == Some(true))
            .unwrap()
            .filters[0]
            .quality = None;
        assert!(!valid(&edited, &c.plan));
        let mut edited = bp.clone();
        edited
            .entities
            .iter_mut()
            .find(|e| e.name == "recycler")
            .unwrap()
            .direction = Some(North.as_u8());
        assert!(!valid(&edited, &c.plan));
        let mut plan = c.plan.clone();
        plan.transfer_inventories
            .get_mut(&id)
            .unwrap()
            .items
            .remove("processing-unit");
        assert!(!valid(&bp, &plan));
        let mut plan = c.plan.clone();
        plan.transfer_inventories.get_mut(&id).unwrap().footprint = (1, 1);
        assert!(!valid(&bp, &plan));
    }
}

#[test]
fn an_automatic_inventory_obeys_the_project_even_with_manual_belts() {
    use metatorio_core::accessibility::{AccessibilityOptions, Accessible, compute_accessibility};
    let (store, ports) = &*DATA;
    let options = options();
    let (mut factory, status) = scenario("recycler", &[("scrap-recycling", 4.)]);
    factory.environment.planet = Some("fulgora".into());
    let render = |registry: &FluidPortRegistry| {
        crate::dense::build(
            &factory,
            &status,
            store,
            registry,
            &Default::default(),
            &options,
        )
        .unwrap()
    };
    let all = compute_accessibility(
        store,
        &AccessibilityOptions {
            all_accessible: true,
            ..Default::default()
        },
    );
    let mut open = ports.clone();
    open.retain_available_inserters(store, &all);
    let compact = render(&open);
    assert_eq!(compact.plan.transfer_inventories.len(), 1);
    assert!(
        compact
            .blueprint
            .description
            .as_deref()
            .unwrap()
            .contains("rocket-part@uncommon")
    );
    assert!(
        compact
            .production_entities(&options)
            .any(|(e, (_, _, w, h))| e.name == "rocket-silo" && (w, h) == (9, 9))
    );
    let mut locked = AccessibilityOptions::default();
    locked.forced_accessible.extend([
        Accessible::Item("rocket-silo".into()),
        Accessible::Entity("rocket-silo".into()),
        Accessible::Recipe("rocket-part".into()),
    ]);
    for q in ["uncommon", "rare", "epic", "legendary"] {
        locked
            .forced_inaccessible
            .insert(Accessible::Quality(q.into()));
    }
    let access = compute_accessibility(store, &locked);
    let mut manual = ports.clone();
    manual.restrict_logistics(store, &access, true);
    assert!(manual.transfer.inventories.contains_key("rocket-silo"));
    let ordinary = render(&manual);
    assert!(ordinary.plan.transfer_inventories.is_empty());
    assert!(ordinary.verification.passed);
    assert!(compact.layout_report.area() < ordinary.layout_report.area());
    assert_eq!(compact.plan.target_outputs, ordinary.plan.target_outputs);
    assert_eq!(compact.plan.overflow_items, ordinary.plan.overflow_items);
    assert_eq!(compact.plan.external_items, ordinary.plan.external_items);
}

#[test]
fn a_four_sided_handoff_uses_rotated_sources_and_a_full_hand_per_key() {
    let (store, ports) = &*DATA;
    let mut opt = options();
    opt.belt_stack_size = 4;
    opt.output_inserter_name = Some("stack-inserter".into());
    opt.tech_bonuses.belt_stack_size_bonus = 3;
    let c = routed(14, store, ports, &opt).unwrap();
    let orientations: BTreeSet<_> = c
        .blueprint
        .entities
        .iter()
        .filter(|e| e.name == "recycler")
        .map(|e| e.direction.unwrap_or(0))
        .collect();
    assert_eq!(orientations, BTreeSet::from([0, 4, 8, 12]));
    assert!(c.layout.area() < 560);
    let mut changed = c.blueprint.clone();
    let hand = changed
        .entities
        .iter_mut()
        .find(|e| e.use_filters == Some(true))
        .unwrap();
    assert_eq!(hand.override_stack_size, Some(4));
    hand.override_stack_size = Some(3);
    assert!(!verify_generated(&changed, &opt, &c.plan, &c.layout, store, ports).passed);
    assert!(routed(24, store, ports, &opt).is_none());
    let mut bad = ports.clone();
    bad.transfer.inventories.clear();
    assert!(routed(4, store, &bad, &opt).is_none());
}

#[test]
fn an_unknown_rectangular_container_competes_on_geometry_and_real_slots() {
    let mut dump: serde_json::Value = serde_json::from_slice(
        &std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/data-raw-dump.json"),
        )
        .unwrap(),
    )
    .unwrap();
    for (name, slots) in [("a-too-small", 11), ("b-rectangular", 32)] {
        let mut proto = dump["container"]["iron-chest"].clone();
        proto["name"] = name.into();
        proto["inventory_size"] = slots.into();
        proto["collision_box"] = serde_json::json!([[-1.4, -3.4], [1.4, 3.4]]);
        dump["container"][name] = proto;
        let mut item = dump["item"]["iron-chest"].clone();
        item["name"] = name.into();
        item["place_result"] = name.into();
        dump["item"][name] = item;
    }
    let store = PrototypeStore::load(&dump).unwrap();
    let ports = FluidPortRegistry::from_raw_dump(&dump);
    let c = routed(4, &store, &ports, &options()).unwrap();
    let (&id, inventory) = c.plan.transfer_inventories.first_key_value().unwrap();
    let e = c
        .blueprint
        .entities
        .iter()
        .find(|e| e.entity_number == id)
        .unwrap();
    assert_eq!(e.name, "b-rectangular");
    assert_eq!(inventory.footprint, (3, 7));
    assert!(e.recipe.is_none() && e.recipe_quality.is_none());
    assert!(c.layout.area() < 187);
}
