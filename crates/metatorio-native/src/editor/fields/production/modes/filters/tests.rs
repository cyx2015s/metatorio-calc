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
        assert!(picker.refresh(&store, false));
        // alpha has the same displayed text, the third has no field,
        // and the other providers and revisions declare the same key.
        assert_eq!(picker.matches.as_deref(), Some([i].as_slice()));
        picker.staged = Some(key.clone());
        assert!(!picker.refresh(&store, false));
        assert_eq!(picker.staged.as_ref(), Some(key));
        picker.search = format!("{} @{} 状态 {} BETA box", key.provider, key.revision, text);
        assert!(picker.refresh(&store, true));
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
        assert!(scope_row.matches(Some(&store), &picker.search.to_lowercase()));
        assert!(!scope_row.matches(Some(&store), "alpha"));
        checked += 1;
    }
    assert_eq!(checked, 3);
}
