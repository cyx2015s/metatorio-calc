use super::*;

#[test]
fn legacy_lines_are_bound_once_and_new_files_require_replay() {
    let g = games();
    let saved = open(&g, project()).unwrap().save().unwrap();
    assert!(
        saved
            .warnings
            .iter()
            .any(|s| s.contains("缺少物理回放数据"))
    );
    let order: Value = serde_json::from_str(&saved.document).unwrap();
    assert_eq!(order["schema_version"]["game"], "dsp");
    assert!(
        order["schema_version"]["requires"]
            .as_array()
            .unwrap()
            .contains(&json!("line-replay"))
    );
    let proof = &order["lines"][0]["replay"];
    assert_eq!(
        proof["ports"],
        json!([
            ["feed", 1, 0, 3.],
            ["return", 1, 0, 2.],
            ["product", 2, 0, 1.]
        ])
    );
    let again = open(&g, order.clone()).unwrap().save().unwrap();
    assert_eq!(again.document, saved.document);
    assert!(
        !again
            .warnings
            .iter()
            .any(|s| s.contains("缺少物理回放数据"))
    );
    for header in [
        Value::Null,
        json!({"game":"dsp","requires":[]}),
        json!({"game":"dsp","requires":["line-replay","future"]}),
        json!({"game":"factorio","requires":["line-replay"]}),
    ] {
        let mut bad = order.clone();
        bad["schema_version"] = header;
        assert!(open(&g, bad).is_err());
    }
    let mut missing = order.clone();
    missing["lines"][0]
        .as_object_mut()
        .unwrap()
        .remove("replay");
    assert!(open(&g, missing).is_err());
    let mut empty = order.clone();
    empty["lines"][0]["replay"] = Value::Null;
    assert!(open(&g, empty).is_err());

    // Feed 4, return 3 and feed 3, return 2 have exactly the same LP row.
    // They impose different recirculation and transport requirements.
    let mut different = order;
    let ports = &mut different["lines"][0]["replay"]["ports"];
    ports[0][3] = json!(4.);
    ports[1][3] = json!(3.);
    let error = open(&g, different).err().unwrap();
    assert!(error.contains("jet") && error.contains("不兼容"), "{error}");
}

#[test]
fn only_old_files_can_rebind_an_ownerless_draw_with_identical_physics() {
    let g = games();
    let current = open(&g, project()).unwrap().save().unwrap().document;
    let mut legacy: Value = serde_json::from_str(&current).unwrap();
    legacy["lines"][0]["replay"]["draws"] = json!([["compressed", "L/s", 1., 3.]]);
    assert!(open(&g, legacy.clone()).is_err());
    legacy["schema_version"]["requires"] = json!(["line-replay"]);
    let migrated = open(&g, legacy.clone()).unwrap().save().unwrap();
    assert!(migrated.warnings.iter().any(|s| s.contains("容量归属")));
    assert_eq!(migrated.document, current);
    legacy["lines"][0]["replay"]["draws"][0][3] = json!(3.5);
    assert!(open(&g, legacy).is_err());
}

#[cfg(feature = "editors")]
#[test]
fn local_quota_changes_rebind_only_the_edited_snapshot() {
    let g = application(Jet::default())
        .add(metatorio_dsp::tools::parameters::install)
        .try_finish(Games::assemble)
        .unwrap();
    let initial = open(&g, project()).unwrap();
    let saved = initial.save().unwrap().document;
    let changed = initial
        .edited(
            "parameters",
            None,
            r#"{"rules":{"parameters":{"jet":{"air":4}}}}"#,
        )
        .unwrap()
        .unwrap();
    let order: Value = serde_json::from_str(&changed.save().unwrap().document).unwrap();
    assert_eq!(order["lines"][0]["replay"]["draws"][0]["maximum"], 4.);
    assert!(open(&g, order).is_ok());
    assert_eq!(initial.save().unwrap().document, saved);
    let mut stale: Value = serde_json::from_str(&saved).unwrap();
    stale["rules"]["parameters"]["jet"]["air"] = json!(4);
    assert!(open(&g, stale).err().unwrap().contains("不兼容"));
}

#[cfg(all(feature = "highs", feature = "editors"))]
#[test]
fn detached_offer_checks_the_existing_capped_line_after_legacy_migration() {
    use metatorio_dsp::{
        Document,
        model::{Method, Solve},
    };
    use metatorio_games::{EditRequest, Editable};
    let install = || {
        application(Jet::default())
            .add(metatorio_dsp::tools::adopt::install)
            .try_finish(Games::assemble)
            .unwrap()
    };
    let g = install();
    let session = open(&g, project()).unwrap();
    let doc = session.read::<Document>().unwrap();
    let answer = doc
        .evaluate(Solve {
            automatic: true,
            method: Method::Full,
            ..Default::default()
        })
        .unwrap();
    let mirror = doc.clone();
    let [action]: [_; 1] = mirror.view(&answer).edits.try_into().unwrap();
    // The same installation and bytes can open two independent projects.
    // Only the original snapshot can issue interactive actions.
    let reopened = open(&g, project()).unwrap();
    let reopened = reopened.read::<Document>().unwrap();
    assert!(reopened.view(&answer).edits.is_empty());
    let next = doc
        .propose(|draft| {
            draft.target(2, Some(3.));
            Ok(())
        })
        .unwrap()
        .unwrap();
    assert!(next.view(&answer).edits.is_empty());
    assert_eq!(doc.view(&answer).edits.len(), 1);
    let target = install();
    let legacy = project().to_string();
    let apply = |data: &[u8], input: String| {
        target.edit_copy(
            Source {
                document: &legacy,
                data: Some(data),
            },
            &EditRequest {
                game: action.game.clone(),
                selection: None,
                capability: action.capability.clone(),
                provider: Some(action.provider.clone()),
                input,
            },
        )
    };
    let mut input: Value = serde_json::from_str(&action.input).unwrap();
    assert_eq!(input["configured"][0]["choice"]["device"], 3);
    assert_eq!(input["configured"][0]["max_machines"], 0.5);
    assert_eq!(input["lines"][0]["choice"]["device"], 4);
    assert!(apply(&catalog(), action.input.clone()).unwrap().changed);
    let mut data: Value = serde_json::from_slice(&catalog()).unwrap();
    data["items"][2]["name"] = json!("A new display name");
    assert!(apply(&serde_json::to_vec(&data).unwrap(), action.input.clone()).is_ok());
    // Only the pre-existing capped device changed. The new jet and every
    // serialized byte of the old, unbound order are still identical.
    data["equipment"][0]["power"]["work_j_per_tick"] = json!(1500);
    let changed = serde_json::to_vec(&data).unwrap();
    // Passing a foreign answer to an analysis must not reissue the action
    // using the recipient's already-migrated lines as the supposed origin.
    let other = target
        .open(
            "dsp",
            Source {
                document: &legacy,
                data: Some(&changed),
            },
            "{}",
        )
        .unwrap();
    let report = other.read::<Document>().unwrap().view(&answer);
    assert!(!report.tables.is_empty());
    assert!(report.edits.is_empty());
    assert!(report.notes.iter().any(|note| note.contains("快照")));
    let error = apply(&changed, action.input.clone()).unwrap_err();
    assert!(
        error.contains("已配置") && error.contains("jet") && error.contains("功率"),
        "{error}"
    );
    input["configured"] = json!([]);
    assert!(apply(&changed, input.to_string()).is_err());
    input.as_object_mut().unwrap().remove("configured");
    assert!(apply(&changed, input.to_string()).is_err());
}
