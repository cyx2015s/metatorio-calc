//! Simulate independent installations receiving the same old job and an
//! action or saved file serialized in another process. No session identity
//! or private provider token is shared across the two sides.
use super::*;

fn slow() -> Alternative {
    Alternative(|ctx, choice| {
        let mut process = Manufacture.expand(ctx, choice)?;
        process.machine_seconds *= 2.;
        Ok(process)
    })
}

fn proposal(s: &Session) -> Value {
    let [action]: [_; 1] = s
        .query(None, None, r#"{"automatic":true}"#)
        .unwrap()
        .view
        .unwrap()
        .edits
        .try_into()
        .unwrap();
    assert_eq!(action.capability, "adopt");
    serde_json::from_str(&action.input).unwrap()
}

fn apply(s: &Session, input: &Value) -> Result<Session, String> {
    s.edited("adopt", Some("append"), &input.to_string())?
        .ok_or_else(|| "empty adoption".into())
}

#[test]
fn sprayed_work_checks_its_actual_basis_even_when_no_make_line_survives() {
    let from = activate(&slow().session());
    let action = proposal(&from);
    let lines = action["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|line| line["kind"] == ID));
    let manufacture = lines
        .iter()
        .find(|l| l["choice"]["operation"] == "manufacture")
        .unwrap();
    assert_eq!(manufacture["replay"]["machine_seconds"], 2.);
    // Same type, registration and choice, but different underlying operation.
    let other = activate(&Alternative(|ctx, c| Manufacture.expand(ctx, c)).session());
    let original = other.save().unwrap().document;
    let error = apply(&other, &action).err().expect("adopted wrong basis");
    assert!(
        error.contains(ID) && error.contains("不兼容") && error.contains("设备秒"),
        "{error}"
    );
    assert_eq!(other.save().unwrap().document, original);

    let accepted = apply(&from, &action).unwrap();
    let saved = accepted.save().unwrap().document;
    let again = read(slow().app(), &saved).unwrap();
    assert_eq!(again.save().unwrap().document, saved);
    let translated = Alternative(|ctx, choice| {
        let mut work = slow().expand(ctx, choice)?;
        work.title = "Translated process".into();
        work.unit = "batch".into();
        Ok(work)
    });
    assert!(read(translated.app(), &saved).is_ok());
    assert_eq!(
        again.run(None, None, "{}").unwrap().result,
        accepted.run(None, None, "{}").unwrap().result
    );
    let error = read(App::new().add(metatorio_dsp::install), &saved)
        .err()
        .expect("reopened under faster manufacturing");
    assert!(error.contains(ID) && error.contains("不兼容"), "{error}");

    // A coating operation in isolation uses its own transport and machine.
    // The absence of manufacturing or any generation preference is immaterial.
    let mut just_coat = action.clone();
    just_coat["lines"]
        .as_array_mut()
        .unwrap()
        .retain(|line| line["choice"]["operation"] == "coat");
    let single = apply(&order_with(bare()), &just_coat).unwrap();
    let standalone = read(bare(), &single.save().unwrap().document).unwrap();
    assert_eq!(
        standalone
            .read::<Document>()
            .unwrap()
            .candidates(false)
            .unwrap()
            .candidates
            .len(),
        1
    );
}

#[test]
fn detached_adoption_requires_evidence_and_only_expands_selected_work() {
    let (origin, calls) = workshop(true, 4.);
    let input = proposal(&origin);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let mut stale = input.clone();
    let coated = stale["lines"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|line| line["choice"]["operation"] == "manufacture")
        .unwrap();
    // The same local key, unit and loads would be insufficient evidence
    // if an older, detached proposal lost the underlying workshop.
    coated["replay"]["draws"] = json!([["fixture", "批/s", 1., 4.]]);
    assert!(apply(&origin, &stale).is_err());
    let (independent, reads) = workshop(false, 4.);
    // Generation may be disabled; configured work still has the same physics.
    let accepted = apply(&independent, &input).unwrap();
    accepted.save().unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    let (other_limit, _) = workshop(true, 40.);
    let stale = apply(&other_limit, &input).err().unwrap();
    assert!(stale.contains("不兼容"), "{stale}");
    let other = activate(&order());
    assert!(apply(&other, &input).err().unwrap().contains("不兼容"));
    for invalid in [None, Some(Value::Null), Some(json!({}))] {
        let mut changed = input.clone();
        let line = &mut changed["lines"][0];
        line.as_object_mut().unwrap().remove("replay");
        if let Some(value) = invalid {
            line["replay"] = value;
        }
        assert!(apply(&origin, &changed).is_err());
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn a_copied_raw_result_cannot_silently_lose_a_fixture_draw() {
    let (source, _) = workshop(true, 5.);
    // No proliferation, so the actual make line is present in the result.
    let unsprayed = edit(&source, json!({"mode":"off"})).unwrap();
    let answer = unsprayed
        .run(None, None, r#"{"automatic":true,"method":"full"}"#)
        .unwrap()
        .result;
    let line = &answer["lines"][0]["candidate"]["line"];
    assert_eq!(line["kind"], Make::KIND);
    assert_eq!(
        line["replay"]["draws"][0],
        json!({"capacity":{"owner":{"mechanism":"make"},"key":"fixture","unit":"批/s"},
            "amount":1.,"maximum":5.})
    );
    let original = json!({"targets":[{"item":2,"per_second":5}],"lines":[line]});
    let without_draw = Alternative(|ctx, c| {
        let mut p = Manufacture.expand(ctx, c)?;
        p.machine_seconds = 2.;
        p.work_multiplier = 1.5;
        Ok(p)
    });
    let err = read(without_draw.app(), &original.to_string())
        .err()
        .unwrap();
    assert!(err.contains("不兼容") && err.contains("容量"), "{err}");
}
