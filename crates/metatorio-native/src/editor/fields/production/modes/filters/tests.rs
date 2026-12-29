use super::super::Modes;
use super::*;
use crate::project::{Content, Row, RowText};
use metatorio_core::{
    DualVar, Process,
    mechanic::MechanicComponents,
    process::{Declaration, Facet, Family},
};
use metatorio_runtime::{MechanicId, MechanicKind};
use serde_json::json;

#[test]
fn the_same_parameter_name_can_describe_different_sources_and_revisions() {
    let dump = json!({
        "quality":{"normal":{"level":0}},
        "item":{"plate":{"stack_size":10}},
        "container":{"box":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}
    });
    let store = PrototypeStore::load_with(&dump, |builder| {
        let mut modes = Processes::default();
        for (provider, revision, text) in [
            ("first", 1, "冷却"),
            ("first", 2, "加热"),
            ("second", 1, "发酵"),
        ] {
            let family = Family::compiled(provider, revision, "script", "mixer", move |_| {
                Ok(["alpha", "beta", "absent"]
                    .map(|value| Declaration {
                        id: format!("job-{value}"),
                        title: "batch".into(),
                        facets: if value == "absent" {
                            vec![]
                        } else {
                            vec![Facet {
                                key: "machine".into(),
                                label: "状态".into(),
                                value: value.into(),
                                text: text.into(),
                            }]
                        },
                        process: Process {
                            machine: "box".into(),
                            required_tile: None,
                            watts: 10.,
                            ports: vec![(DualVar::Item("plate".into()), 1.)],
                        },
                    })
                    .into())
            });
            modes = family.bind(builder.catalog(), modes, || Ok(()))?;
        }
        modes.publish(builder)
    })
    .unwrap();
    assert_ne!(caption("alpha", "冷却"), caption("beta", "冷却"));
    let mut checked = 0;
    for (i, (key, mode)) in Processes::modes(&store).enumerate() {
        if key.id != "job-beta" {
            continue;
        }
        let mut picker = Modes::new(&store, Some(key));
        let params = &mut picker.filters.fields;
        assert!(params.iter().any(|f| matches!(f.axis, Axis::Machine)));
        let authored = params
            .iter_mut()
            .find(|f| matches!(&f.axis, Axis::Parameter(k) if k == "machine"))
            .unwrap();
        let (value, text) = authored.axis.value(mode).unwrap();
        authored.selection = Some((value.to_string(), caption(value, text)));
        assert!(picker.refresh(&store, false, None));
        // alpha has the same displayed text, the third has no field,
        // and the other providers and revisions declare the same key.
        assert_eq!(picker.matches.as_deref(), Some([i].as_slice()));
        picker.staged = Some(key.clone());
        assert!(!picker.refresh(&store, false, None));
        assert_eq!(picker.staged.as_ref(), Some(key));
        picker.search = format!("{} @{} 状态 {} BETA box", key.provider, key.revision, text);
        assert!(picker.refresh(&store, true, None));
        assert_eq!(picker.matches.as_deref(), Some([i].as_slice()));
        assert!(picker.staged.is_none());

        let scope_row = Row {
            id: MechanicId(7),
            enabled: true,
            location: None,
            content: Content::Local(MechanicComponents {
                kind: MechanicKind::Process,
                machine: Some(mode.machine()),
                process: Some(key),
                ..Default::default()
            }),
        };
        assert!(scope_row.detail(Some(&store)).contains(&mode.caption()));
        assert!(scope_row.matches(Some(&store), None, &picker.search.to_lowercase()));
        assert!(!scope_row.matches(Some(&store), None, "alpha"));
        checked += 1;
    }
    assert_eq!(checked, 3);
}

#[test]
fn search_uses_real_ports_and_translations_even_when_a_catalyst_nets_to_zero() {
    use metatorio_core::Temperature;
    use metatorio_shell::app::{CatalogLabels, CatalogStamp};
    use std::{collections::HashMap, sync::Arc};

    // The shoreline is a placement condition. This device consumes brine,
    // never the water that an offshore pump could draw from the same tile.
    let dump = json!({
        "quality":{"normal":{"level":0}},
        "tile":{"shore":{"fluid":"water"}},
        "fluid":{"brine":{"default_temperature":15,"max_temperature":100},
                 "water":{"default_temperature":15,"max_temperature":100}},
        "item":{"seed":{"stack_size":10},"plate":{"stack_size":10}},
        "container":{"box":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}
    });
    let store = PrototypeStore::load_with(&dump, |builder| {
        let family = Family::compiled("tidal", 1, "script", "test", |_| {
            Ok(vec![Declaration {
                id: "job".into(),
                title: "batch".into(),
                facets: vec![],
                process: Process {
                    machine: "box".into(),
                    required_tile: Some("shore".into()),
                    watts: 20.,
                    ports: vec![
                        (DualVar::Item("seed".into()), -1.),
                        (DualVar::Item("seed".into()), 1.),
                        (
                            DualVar::Fluid {
                                name: "brine".into(),
                                temperature: Temperature::from(15).point(),
                            },
                            -2.,
                        ),
                        (DualVar::Item("plate".into()), 1.),
                    ],
                },
            }])
        });
        family
            .bind(builder.catalog(), Processes::default(), || Ok(()))?
            .publish(builder)
    })
    .unwrap();
    let (key, mode) = Processes::modes(&store).next().unwrap();
    let mut picker = Modes::new(&store, Some(key));
    let tile = picker
        .filters
        .fields
        .iter_mut()
        .find(|f| matches!(f.axis, Axis::Tile))
        .unwrap();
    assert_eq!(tile.axis.value(mode), Some(("shore", "shore")));
    tile.selection = Some(("shore".into(), "shore".into()));
    let row = Row {
        id: MechanicId(1),
        enabled: true,
        location: None,
        content: Content::Local(MechanicComponents {
            kind: MechanicKind::Process,
            machine: Some(mode.machine()),
            process: Some(key),
            ..Default::default()
        }),
    };
    assert!(row.detail(Some(&store)).contains("地格 shore"));
    let labels = CatalogLabels {
        stamp: CatalogStamp {
            installation: 1,
            locale: Some(1),
        },
        names: Arc::new(HashMap::from([
            ("item/seed".into(), "催[color=red]化[/color]剂".into()),
            ("fluid/brine".into(), "浓盐水".into()),
            ("fluid/water".into(), "湖水".into()),
            ("fluid/plate".into(), "错误别名".into()),
            ("tile/shore".into(), "岸滩".into()),
            ("entity/box".into(), "洗选机".into()),
        ])),
    };
    picker.search = "seed SHORE brine PLATE".into();
    assert!(picker.refresh(&store, true, None));
    assert_eq!(picker.matches.as_deref(), Some([0].as_slice()));
    assert!(row.matches(Some(&store), None, &picker.search.to_lowercase()));
    picker.staged = Some(key.clone());
    assert!(picker.refresh(&store, false, Some(&labels)));
    assert_eq!(picker.staged.as_ref(), Some(key));

    for term in ["water", "湖水", "错误别名"] {
        picker.search = term.into();
        assert!(picker.refresh(&store, true, Some(&labels)));
        assert!(picker.matches.as_ref().unwrap().is_empty());
        assert!(!row.matches(Some(&store), Some(&labels), term));
    }

    picker.search = "岸滩 洗选机 催化剂 浓盐水 plate".into();
    assert!(picker.refresh(&store, true, None));
    assert!(picker.matches.as_ref().unwrap().is_empty());
    assert!(picker.refresh(&store, false, Some(&labels)));
    assert_eq!(picker.matches.as_deref(), Some([0].as_slice()));
    assert!(row.matches(Some(&store), Some(&labels), &picker.search));
    assert!(!picker.refresh(&store, false, Some(&labels)));
    picker.staged = Some(key.clone());
    let next = CatalogLabels {
        stamp: CatalogStamp {
            locale: Some(2),
            ..labels.stamp
        },
        names: Default::default(),
    };
    assert!(picker.refresh(&store, false, Some(&next)));
    assert!(picker.staged.is_none());
    assert!(picker.matches.as_ref().unwrap().is_empty());
}
