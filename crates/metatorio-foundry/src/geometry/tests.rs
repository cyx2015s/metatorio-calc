use super::*;
use crate::Project;
use std::collections::BTreeSet;

const ORIENTED: &str = include_str!("../../fixtures/brass-oriented.json");

#[test]
fn plugins_can_read_native_ports_even_when_the_legacy_export_omits_layout() {
    let project: Project = serde_json::from_str(ORIENTED).unwrap();
    let shape = &project.machines[2].footprint;
    let (tiles, legacy) = shape.resolve(&project.recipe);
    assert!(legacy.is_none());
    let layout = shape.layout(&project.recipe);
    assert_eq!(layout.orientation, Orientation::North);
    assert_eq!(layout.ports[0].item, Some(&project.recipe.inputs[0].item));
    assert_eq!(layout.ports[0].tile, [0, 0]);
    assert_eq!(layout.ports[0].exterior, [0, -1]);
    assert_eq!(
        tiles,
        layout.ports.iter().map(|p| p.exterior).collect::<Vec<_>>()
    );
}

#[test]
fn all_poses_preserve_stack_order_outward_adjacency_and_distinct_exteriors() {
    let project: Project = serde_json::from_str(ORIENTED).unwrap();
    let recipe = &project.recipe;
    let mut shape = project.machines[0].footprint.clone();
    for (w, h) in [
        (5, 3),
        (3, 2),
        (1, 1),
        (1, 7),
        (9, 1),
        (u16::MAX, 3),
        (4, u16::MAX),
    ] {
        shape.width = w.try_into().unwrap();
        shape.height = h.try_into().unwrap();
        // Deliberately not sorted. A third inlet is a spare, not more copper.
        let slots = if w == 1 { vec![0] } else { vec![w - 1, 0, 1] };
        shape.north_inputs.clone_from(&slots);
        shape.south_outputs.clone_from(&slots);
        shape.validate("test").unwrap();
        for (n, (pose, token, _)) in Orientation::OPTIONS.into_iter().enumerate() {
            shape.orientation = Some(pose);
            assert_eq!(serde_json::to_value(pose).unwrap(), token);
            let (tiles, layout) = shape.resolve(recipe);
            let layout = layout.unwrap();
            assert_eq!(tiles, shape.exterior_tiles());
            assert_eq!(tiles.len(), slots.len() * 2);
            assert_eq!(layout.ports.len(), tiles.len());
            assert_eq!(tiles.iter().collect::<BTreeSet<_>>().len(), tiles.len());
            for (i, port) in layout.ports.iter().enumerate() {
                let input = i < slots.len();
                let (mut width, mut height) = (i32::from(w), i32::from(h));
                let mut x = i32::from(slots[i % slots.len()]);
                let mut y = if input { -1 } else { height };
                // Independent reference: mirror once, then take repeated
                // quarter turns, updating both bounds after each turn.
                if n >= 4 {
                    x = width - 1 - x;
                }
                for _ in 0..n % 4 {
                    (x, y) = (height - 1 - y, x);
                    (width, height) = (height, width);
                }
                assert_eq!(
                    [width, height],
                    [i32::from(layout.width), i32::from(layout.height)]
                );
                assert_eq!(tiles[i], [x, y]);
                assert_eq!(port.exterior, [x, y]);
                assert_eq!(port.tile, [x.clamp(0, width - 1), y.clamp(0, height - 1)]);
                let [dx, dy] = match port.facing {
                    Direction::North => [0, -1],
                    Direction::East => [1, 0],
                    Direction::South => [0, 1],
                    Direction::West => [-1, 0],
                };
                assert_eq!(port.exterior, [port.tile[0] + dx, port.tile[1] + dy]);
                if input {
                    assert_eq!(port.role, PortRole::Input);
                    assert_eq!(port.item, recipe.inputs.get(i).map(|stack| &stack.item));
                } else {
                    assert_eq!(port.role, PortRole::Output);
                    assert_eq!(port.item, Some(&recipe.output.item));
                }
            }
        }
    }
}

#[test]
fn invalid_geometry_is_rejected_even_on_an_unused_machine() {
    for token in [
        "null",
        "42",
        r#""diagonal""#,
        r#"{"north":null}"#,
        r#"["west"]"#,
    ] {
        let text = ORIENTED.replace(r#""north""#, token);
        assert!(serde_json::from_str::<Project>(&text).is_err(), "{token}");
    }
    let mut project: Project = serde_json::from_str(ORIENTED).unwrap();
    project.selected_machine = Some("mixer@2".to_owned());
    for invalid in [vec![0, 2, 0], vec![0, 2, 5]] {
        project.machines[0].footprint.south_outputs = invalid;
        assert!(project.compile().unwrap_err().contains("mixer@1"));
    }
}
