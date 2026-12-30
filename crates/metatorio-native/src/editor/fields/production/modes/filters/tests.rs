use super::super::Modes;
use super::*;
use crate::project::{Content, Row, RowText};
use metatorio_core::{
    DualVar, Process, Processes,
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
        "container":{
            "box":{"inventory_size":1,"collision_box":[[0,0],[1,1]]},
            "other":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}
        }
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
                            machine: if value == "absent" { "other" } else { "box" }.into(),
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
    let menu = store.projection::<ProcessCatalog>();
    assert_eq!(menu.sources.len(), 3);
    // Before selecting a source no author can take over the built-in role.
    let create = Filters::new(&store, None);
    assert_eq!(create.fields.len(), 1);
    assert_eq!(menu.axes[create.fields[0].axis].catalog, Some("entity"));
    let mut checked = 0;
    for (i, (key, mode)) in Processes::modes(&store).enumerate() {
        if key.id != "job-beta" {
            continue;
        }
        let mut picker = Modes::new(&store, Some(key));
        assert!(picker.refresh(&store, false, None));
        assert_eq!(
            picker.matches.as_deref(),
            Some([i - 1, i, i + 1].as_slice())
        );
        let params = &mut picker.filters.fields;
        assert!(
            params
                .iter()
                .any(|f| menu.axes[f.axis].catalog == Some("entity"))
        );
        let authored = params
            .iter_mut()
            .find(|f| {
                let axis = &menu.axes[f.axis];
                axis.source.is_some() && axis.key == "machine"
            })
            .unwrap();
        let axis = &menu.axes[authored.axis];
        authored.selection = Some(
            axis.choices
                .iter()
                .position(|c| c.value.as_deref() == Some("beta"))
                .unwrap(),
        );
        let choice = &axis.choices[authored.selection.unwrap()];
        assert_eq!(choice.value.as_deref(), Some("beta"));
        let text = choice.text.as_deref().unwrap();
        assert_eq!(text, mode.facets().next().unwrap().text);
        assert!(picker.refresh(&store, true, None));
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
fn single_source_creation_exposes_only_real_tuples_and_keeps_aliases() {
    let dump = json!({
        "item":{"plate":{"stack_size":10}},
        "container":{"box":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}
    });
    let store = PrototypeStore::load_with(&dump, |builder| {
        let family = Family::compiled("sorter", 1, "sorter", "screens", |_| {
            let pairs = [
                ("fast", "coarse"),
                ("quiet", "fine"),
                ("quiet", "coarse"),
                ("quiet", "fine"),
            ];
            Ok(pairs
                .into_iter()
                .enumerate()
                .map(|(i, (drive, screen))| Declaration {
                    id: format!("work-{i}"),
                    title: "batch".into(),
                    facets: [("drive", drive), ("screen", screen), ("protocol", "fixed")]
                        .map(|(k, v)| Facet {
                            key: k.into(),
                            label: k.into(),
                            value: v.into(),
                            text: v.into(),
                        })
                        .into(),
                    process: Process {
                        machine: "box".into(),
                        required_tile: None,
                        watts: 5.,
                        ports: vec![(DualVar::Item("plate".into()), 1.)],
                    },
                })
                .collect())
        });
        family
            .bind(builder.catalog(), Processes::default(), || Ok(()))?
            .publish(builder)
    })
    .unwrap();
    let menu = store.projection::<ProcessCatalog>();
    let mut picker = Modes::new(&store, None);
    assert!(picker.filters.source.is_none());
    assert!(menu.axes.iter().any(|a| a.key == "protocol"));
    assert_eq!(picker.filters.fields.len(), 2);
    assert!(picker.refresh(&store, false, None));
    assert_eq!(picker.matches.as_deref(), Some([0, 1, 2, 3].as_slice()));
    let select = |picker: &mut Modes, key: &str, value: &str| {
        let field = picker
            .filters
            .fields
            .iter_mut()
            .find(|f| menu.axes[f.axis].key == key)
            .unwrap();
        let choices = &menu.axes[field.axis].choices;
        field.selection = Some(
            choices
                .iter()
                .position(|c| c.value.as_deref() == Some(value))
                .unwrap(),
        );
        assert!(picker.refresh(&store, true, None));
        assert!(picker.staged.is_none());
    };
    select(&mut picker, "drive", "fast");
    assert_eq!(picker.matches.as_deref(), Some([0].as_slice()));
    select(&mut picker, "screen", "fine");
    assert!(picker.matches.as_ref().unwrap().is_empty());
    select(&mut picker, "drive", "quiet");
    assert_eq!(picker.matches.as_deref(), Some([1, 3].as_slice()));
    picker.search = "work-3".into();
    assert!(picker.refresh(&store, true, None));
    assert_eq!(picker.matches.as_deref(), Some([3].as_slice()));
}

#[test]
fn search_uses_real_ports_and_translations_even_when_a_catalyst_nets_to_zero() {
    use metatorio_core::{IdWithQuality, Temperature};
    use metatorio_shell::app::{CatalogLabels, CatalogStamp};
    use std::{collections::HashMap, sync::Arc};

    // The shoreline is a placement condition. This device consumes brine,
    // never the water that an offshore pump could draw from the same tile.
    let dump = json!({
        "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
        "airborne-pollutant":{"mist":{}},
        "tile":{"shore":{"fluid":"water"}},
        "fluid":{"brine":{"default_temperature":15,"max_temperature":100},
                 "water":{"default_temperature":15,"max_temperature":100}},
        "item":{"seed":{"stack_size":10},"plate":{"stack_size":10}},
        "container":{"box":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}
    });
    let store = PrototypeStore::load_with(&dump, |builder| {
        let family = Family::compiled("tidal", 1, "script", "test", |_| {
            let seed = DualVar::Item(IdWithQuality::new("seed", "rare"));
            Ok(vec![
                Declaration {
                    id: "job".into(),
                    title: "batch".into(),
                    facets: vec![],
                    process: Process {
                        machine: "box".into(),
                        required_tile: Some("shore".into()),
                        watts: 20.,
                        ports: vec![
                            (seed.clone(), -1.),
                            (seed, 1.),
                            (
                                DualVar::Pollution {
                                    name: "mist".into(),
                                },
                                -1.,
                            ),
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
                },
                Declaration {
                    id: "inland".into(),
                    title: "batch".into(),
                    facets: vec![],
                    process: Process {
                        machine: "box".into(),
                        required_tile: None,
                        watts: 5.,
                        ports: vec![(DualVar::Item("plate".into()), 1.)],
                    },
                },
            ])
        });
        family
            .bind(builder.catalog(), Processes::default(), || Ok(()))?
            .publish(builder)
    })
    .unwrap();
    let (key, mode) = Processes::modes(&store).next().unwrap();
    let mut picker = Modes::new(&store, Some(key));
    let menu = store.projection::<ProcessCatalog>();
    let tile = picker
        .filters
        .fields
        .iter_mut()
        .find(|f| menu.axes[f.axis].catalog == Some("tile"))
        .unwrap();
    let axis = &menu.axes[tile.axis];
    tile.selection = Some(
        axis.choices
            .iter()
            .position(|c| c.value.as_deref() == Some("shore"))
            .unwrap(),
    );
    let shore = &axis.choices[tile.selection.unwrap()];
    assert_eq!(option_label(axis, shore, None), "shore");
    let inland = axis.choices.iter().find(|c| c.value.is_none()).unwrap();
    assert_eq!(option_label(axis, inland, None), "无地格");
    assert_eq!(inland.rows, [1]);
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
            ("quality/rare".into(), "稀有".into()),
            ("airborne-pollutant/mist".into(), "酸雾".into()),
            ("item/mist".into(), "错误物品".into()),
            ("fluid/brine".into(), "浓盐水".into()),
            ("fluid/water".into(), "湖水".into()),
            ("fluid/plate".into(), "错误别名".into()),
            ("tile/shore".into(), "岸滩".into()),
            ("entity/box".into(), "洗选机".into()),
        ])),
    };
    assert_eq!(option_label(axis, shore, Some(&labels)), "岸滩 (shore)");
    picker.search = "seed SHORE brine PLATE rare mist".into();
    assert!(picker.refresh(&store, true, None));
    assert_eq!(picker.matches.as_deref(), Some([0].as_slice()));
    assert!(row.matches(Some(&store), None, &picker.search.to_lowercase()));
    picker.staged = Some(key.clone());
    assert!(picker.refresh(&store, false, Some(&labels)));
    assert_eq!(picker.staged.as_ref(), Some(key));

    for term in ["water", "湖水", "错误别名", "错误物品"] {
        picker.search = term.into();
        assert!(picker.refresh(&store, true, Some(&labels)));
        assert!(picker.matches.as_ref().unwrap().is_empty());
        assert!(!row.matches(Some(&store), Some(&labels), term));
    }

    picker.search = "岸滩 洗选机 催化剂 浓盐水 plate 稀有 酸雾".into();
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
