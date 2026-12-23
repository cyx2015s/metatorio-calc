use super::*;
use crate::{
    layout::{BranchLayoutSummary, GridBuilder, ProductionPort},
    schema::Direction::{East, North, South, West},
};

const FEED: &str = "pollen@fine";

struct Example {
    bp: Blueprint,
    plan: FactoryPlan,
    layout: LayoutReport,
    ports: FluidPortRegistry,
    options: LayoutOptions,
}

// Two independent consumers of a quality-specific import. The upper row
// uses reach-two arms and a buried approach, the lower one has tighter
// spacing. Neither row runs along the generator's usual vertical axis.
fn fork() -> Example {
    fork_with_life(36000)
}
fn fork_with_life(life: u64) -> Example {
    let ports = FluidPortRegistry::from_raw_dump(&serde_json::json!({
        "item":{"pollen":{"stack_size":25,"spoil_ticks":life}},
        "inserter":{
            "picker":{"pickup_position":[0,-1],"insert_position":[0,1],"rotation_speed":0.05,"extension_speed":0.12,"energy_source":{"type":"electric"}},
            "scoop":{"pickup_position":[0,-2],"insert_position":[0,2],"rotation_speed":0.05,"extension_speed":0.12,"energy_source":{"type":"electric"}}
        },
        "assembling-machine":{"kiln":{}}
    }));
    let spec = crate::BeltSpec {
        belt_name: "tray".into(),
        splitter_name: "fork".into(),
        underground_name: "tube".into(),
        items_per_sec: 30.,
        max_underground_gap: 6,
    };
    let options = LayoutOptions {
        belt_spec: Some(spec.clone()),
        belt_stack_size: 1,
        ..Default::default()
    };
    let mut g = GridBuilder::new();
    let mut plan = crate::tests::many_plan(1, 2);
    plan.external_items = vec![(FEED.into(), 1.4)];
    let mut layout = LayoutReport::default();
    layout.item_ports.push(ProductionPort {
        resource: FEED.into(),
        x: 0,
        y: 0,
        side: West,
        output: false,
        rate: 1.4,
    });
    for x in 0..2 {
        g.place_belt_spec(&spec, x, 0, East).unwrap();
    }
    g.place_rect("fork", 2, 0, 1, 2, Some(East), |_| {})
        .unwrap();
    let mut branch = plan.branches.pop().unwrap();
    branch.machine = "kiln".into();
    for (i, (rate, xs, arm_y, machine_y, arm, face)) in [
        (0.6, [13, 17], -2, -5, "scoop", South),
        (0.8, [8, 11], 2, 3, "picker", North),
    ]
    .into_iter()
    .enumerate()
    {
        let y = i as i32;
        for x in 3..=xs[1] {
            match (y, x) {
                (0, 4 | 8) => {
                    g.place_underground_spec(
                        &spec,
                        x,
                        y,
                        East,
                        if x == 4 { "input" } else { "output" },
                    )
                    .unwrap();
                }
                (0, 5..=7) => {}
                _ => {
                    g.place_belt_spec(&spec, x, y, East).unwrap();
                }
            }
        }
        branch.index = i;
        branch.recipe = format!("firing-{i}");
        branch.item_inputs = vec![(FEED.into(), rate)];
        for x in xs {
            g.place_rect(arm, x, arm_y, 1, 1, Some(face), |_| {})
                .unwrap();
            g.place_rect(&branch.machine, x - 1, machine_y, 3, 3, None, |e| {
                e.recipe = Some(branch.recipe.clone())
            })
            .unwrap();
        }
        layout.branch_layouts.push(BranchLayoutSummary {
            machine: branch.machine.clone(),
            recipe: branch.recipe.clone(),
            machine_count: 2,
            exact_machines: 2.,
            beacon_count: 0,
            x_start: xs[0] - 1,
            x_end: xs[1] + 1,
            machine_rows: Some((machine_y, machine_y + 2)),
            rotated: false,
            is_double_row: false,
            used_free_routing: true,
        });
        plan.branches.push(branch.clone());
    }
    let mut bp = Blueprint::new("test", None, vec![]);
    bp.entities = g.entities;
    Example {
        bp,
        plan,
        layout,
        ports,
        options,
    }
}

impl Example {
    fn attach(&mut self) -> Result<(), String> {
        apply(
            &mut self.bp,
            &mut self.layout,
            &self.plan,
            &self.ports,
            &self.options,
            &[FEED.to_owned()],
        )
    }
    fn errors(&self) -> Vec<String> {
        let (supply, assigned) = stock::analyze(
            &self.bp,
            &self.plan,
            &self.layout,
            &self.ports,
            &self.options,
        )
        .unwrap();
        let mut errors = vec![];
        verify(
            &supply,
            &assigned,
            &self.layout,
            &self.ports,
            &self.options,
            &mut errors,
        );
        let index = self
            .bp
            .entities
            .iter()
            .enumerate()
            .map(|(i, e)| (e.entity_number, i))
            .collect();
        super::super::verify(
            &self.bp,
            &self.layout,
            &index,
            "tray",
            Some(&self.ports),
            &mut errors,
        );
        errors
    }
    fn id(&self, x: i32, y: i32) -> u32 {
        self.bp
            .entities
            .iter()
            .find(|e| e.position.x == x as f64 + 0.5 && e.position.y == y as f64 + 0.5)
            .unwrap()
            .entity_number
    }
}

#[test]
fn branch_gates_cross_tunnels_and_pickups_own_exact_windows() {
    let mut v = fork();
    super::super::limit_inputs(&mut v.bp, &mut v.layout, &v.plan, &v.ports, &v.options);
    assert_eq!(v.layout.metered_inputs.len(), 3);
    v.attach().unwrap();
    assert!(v.errors().is_empty());
    assert_eq!(v.layout.total_wires, v.bp.wires.len());
    let gates = &v.layout.metered_inputs;
    assert_eq!(gates.len(), 7);
    let meter = |x, y| gates.iter().find(|m| m.gate == v.id(x, y)).unwrap();
    assert_eq!(meter(3, 0).readers, [v.id(9, 0)]);
    assert_eq!(meter(3, 1).readers, [v.id(4, 1)]);
    assert_eq!(
        meter(12, 0).readers,
        [v.id(13, 0), v.id(14, 0), v.id(15, 0)]
    );
    assert_eq!(meter(7, 1).readers, [v.id(8, 1), v.id(9, 1)]);
    assert_eq!(meter(16, 0).readers, [v.id(17, 0)]);
    assert_eq!(
        meter(12, 0).condition()["circuit_condition"]["first_signal"]["quality"],
        "fine"
    );
    assert_eq!(meter(12, 0).sensor()["circuit_contents_read_mode"], 1);
    assert_eq!(meter(3, 1).sensor()["circuit_contents_read_mode"], 2);
    v.bp.entities.reverse();
    assert!(v.errors().is_empty());
}

#[test]
fn reject_a_missing_reader_even_with_matching_local_wiring() {
    let mut v = fork();
    v.attach().unwrap();
    let id = v.id(15, 0);
    v.layout
        .metered_inputs
        .iter_mut()
        .find(|m| m.readers.contains(&id))
        .unwrap()
        .readers
        .pop();
    v.bp.wires.retain(|[a, _, b, _]| *a != id && *b != id);
    v.bp.entities
        .iter_mut()
        .find(|e| e.entity_number == id)
        .unwrap()
        .control_behavior = None;
    assert!(v.errors().iter().any(|s| s.contains("分段计量")));
}

#[test]
fn reject_crossed_readers_and_unrelated_circuit_ownership() {
    let mut v = fork();
    let a = v.id(14, 0);
    let b = v.id(8, 1);
    v.bp.wires.push([a, RED, b, RED]);
    assert!(v.attach().is_err());
    assert!(v.layout.metered_inputs.is_empty());
    assert!(v.bp.entities.iter().all(|e| e.control_behavior.is_none()));
    v.bp.wires.clear();
    v.attach().unwrap();
    v.bp.wires.push([a, RED, b, RED]);
    assert!(!v.errors().is_empty());
}

#[test]
fn reject_ambiguous_or_unserved_imports() {
    let mut v = fork();
    v.bp.entities
        .iter_mut()
        .find(|e| e.name == "scoop")
        .unwrap()
        .direction = Some(North.as_u8());
    assert!(v.attach().is_err());
    let mut v = fork();
    v.bp.entities
        .iter_mut()
        .find(|e| e.name == "fork")
        .unwrap()
        .output_priority = Some("right".into());
    assert!(v.attach().is_err());
    let mut v = fork();
    v.plan.branches[0].item_outputs.push((FEED.into(), 0.02));
    assert!(v.attach().is_err());
    let mut v = fork();
    v.layout.item_ports[0].rate += 0.1;
    assert!(v.attach().is_err());
    let mut v = fork();
    v.bp.entities
        .push(crate::schema::BlueprintEntity::new(900, "tray", 6.5, 2.5));
    assert!(v.attach().is_err());
}

#[test]
fn reject_unsafe_pulse_capacity_but_keep_a_short_life_advisory() {
    let mut v = fork();
    v.options.belt_spec.as_mut().unwrap().items_per_sec = 6.;
    assert!(v.attach().is_err());
    let mut v = fork();
    v.options.belt_stack_size = 2;
    assert!(v.attach().is_err());
    let mut v = fork_with_life(600);
    v.attach().unwrap();
    assert_eq!(v.layout.spoilage_risks, [FEED]);
    assert!(v.errors().is_empty());
}
