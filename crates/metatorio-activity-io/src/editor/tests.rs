use super::*;
use crate::{Mode, Outcome, evaluate};
use serde::Deserialize;
use serde_json::json;

// One mode selector sits between two sets of dependent controls. The
// declaration order must not decide which batch the host can commit.
const SOURCE: &str = r#"{"mode":"dry","demand":10,"coolant":4,"pump":2,"feed":1,"route":"auto"}"#;

#[derive(Serialize, Deserialize)]
struct Mill {
    mode: String,
    demand: f64,
    coolant: f64,
    pump: f64,
    feed: f64,
    route: String,
}

fn options(values: &[&str]) -> Vec<Choice> {
    values
        .iter()
        .map(|&name| Choice {
            label: name.into(),
            value: name.into(),
        })
        .collect()
}

fn edit(input: &str, fields: &mut Fields) -> Result<Mill, Failure> {
    let mut mill: Mill = serde_json::from_str(input).unwrap();
    if !fields.is_editing() {
        preview(input)?;
    }
    let dry = mill.mode == "dry";
    let coolant = if dry { "air" } else { "water" };
    fields.number(coolant, "Cooling", "L/s", &mut mill.coolant)?;
    fields.number("demand", "Demand", "kg/s", &mut mill.demand)?;
    fields.choice("mode", "Mode", options(&["dry", "wet"]), &mut mill.mode)?;
    if dry && mill.mode == "wet" {
        mill.demand = 5.;
    }
    let wet = mill.mode == "wet";
    let unit = if wet { "L/s" } else { "kg/s" };
    fields.number("feed", "Feed", unit, &mut mill.feed)?;
    let route = if wet { "pipe" } else { "belt" };
    fields.choice("route", "Route", options(&["auto", route]), &mut mill.route)?;
    if wet {
        fields.number("pump", "Pump", "L/s", &mut mill.pump)?;
    }
    Ok(mill)
}

fn preview(input: &str) -> Result<Report, Failure> {
    let mill: Mill = serde_json::from_str(input).unwrap();
    let catalog = json!({
        "version": 1,
        "model": {"id": mill.mode, "cost_unit":"credits/s","fidelity":"exact","assumptions":[]},
        "rows": [{"id":"product","unit":"kg/s","bound":{"equal":mill.demand}}],
        "activities": [{"id":"mill","unit":"mills","cost":1,"terms":[{"row":"product","rate":1}]}]
    });
    evaluate(catalog.to_string(), Mode::Preview, false)
}

fn set(id: &str, value: &str) -> Change {
    Change {
        id: id.into(),
        value: value.into(),
    }
}

#[test]
fn native_writer_runs_only_on_edits_and_cannot_skip_the_reopen_check() {
    // This is an adapter type with no serde implementation. Newlines
    // and the absence of an extra JSON string layer matter to the reader.
    struct Length(f64);
    fn read(text: &str, fields: &mut Fields) -> Result<Length, Failure> {
        let mut length = text
            .strip_prefix("length ")
            .and_then(|s| s.strip_suffix("\r\n"))
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Failure::invalid("invalid length record"))?;
        fields.number("length", "Length", "m", &mut length)?;
        Ok(Length(length))
    }
    let source = "\u{feff}length 7\r\n";
    let editor = Editor::with_writer(read, |Length(n)| {
        assert_ne!(n, 7., "a read should not rewrite the source");
        Ok(format!("\u{feff}length {n}\r\n"))
    });
    let fields = editor
        .configure(source.into(), vec![], |_| unreachable!())
        .unwrap();
    assert_eq!(fields.fields[0].value, "7");
    assert!(fields.document.is_none());
    let change = || vec![set("length", "8")];
    let result = editor
        .configure(source.into(), change(), |text| {
            assert_eq!(text, "\u{feff}length 8\r\n");
            preview(SOURCE)
        })
        .unwrap();
    assert_eq!(result.document.as_deref(), Some("\u{feff}length 8\r\n"));
    assert_eq!(result.fields[0].value, "8");
    let lossy = Editor::with_writer(read, |_| Ok("length 9\r\n".into()));
    let error = lossy
        .configure(source.into(), change(), |_| preview(SOURCE))
        .unwrap_err();
    assert_eq!(error.code, "invalid-change");
    let rejected = Editor::with_writer(read, |_| Err(Failure::invalid("cannot encode")));
    let error = rejected
        .configure(source.into(), change(), |_| unreachable!())
        .unwrap_err();
    assert_eq!(error.message, "cannot encode");
}

#[test]
fn refreshed_form_and_preview_agree_with_reopening_the_edited_bytes() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let editor = Editor::new(move |s, fields| {
        if !fields.is_editing() {
            counter.fetch_add(1, Ordering::Relaxed);
        }
        edit(s, fields)
    });
    let changed = editor
        .configure(SOURCE.into(), vec![set("mode", "wet")], preview)
        .unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    assert_eq!(changed.fields[0].id, "water");
    assert_eq!(changed.fields[1].value, "5");
    let report = changed.preview.unwrap();
    let Outcome::Preview { rows, .. } = report.outcome() else {
        panic!("missing preview")
    };
    assert_eq!(rows[0].bound.rhs(), 5.);
    let text = changed.document.unwrap();
    let current = editor
        .configure(text.clone(), vec![], |_| panic!())
        .unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    assert_eq!(
        serde_json::to_value(current.fields).unwrap(),
        serde_json::to_value(changed.fields).unwrap()
    );
    // Once the mode has been published, its new fields are editable.
    let next = editor
        .configure(text, vec![set("pump", "8"), set("route", "pipe")], preview)
        .unwrap();
    assert_eq!(next.fields.last().unwrap().value, "8");
    assert_eq!(reads.load(Ordering::Relaxed), 1);
}

#[test]
fn batch_cannot_write_disappearing_new_reinterpreted_or_overwritten_fields() {
    let editor = Editor::new(edit);
    for other in [
        set("air", "8"),
        set("pump", "8"),
        set("feed", "7"),
        set("route", "pipe"),
        set("demand", "15"),
    ] {
        let mut changes = vec![set("mode", "wet"), other];
        for _ in 0..2 {
            let error = editor
                .configure(SOURCE.into(), changes.clone(), preview)
                .unwrap_err();
            assert_eq!(error.code, "invalid-change", "{changes:?}");
            changes.reverse();
        }
    }
}

#[test]
fn compatible_batch_accepts_scientific_notation_and_can_repair_a_stale_choice() {
    let editor = Editor::new(|s, fields| {
        assert!(fields.is_editing(), "the loader performs validation once");
        edit(s, fields)
    });
    let updated = editor
        .configure(
            SOURCE.replace("auto", "removed-route"),
            vec![set("route", "belt"), set("demand", "8e1")],
            preview,
        )
        .unwrap();
    assert_eq!(updated.fields[1].value, "80");
    assert_eq!(updated.fields.last().unwrap().value, "belt");
}

#[test]
fn displaying_a_stale_choice_requires_opt_in_and_is_limited_to_the_original_form() {
    let source = SOURCE.replace("auto", "retired");
    let strict = Editor::new(edit);
    assert_eq!(
        strict.configure(source, vec![], preview).unwrap_err().code,
        "invalid-model"
    );

    // A pending edit of another field can retire a previously legal choice
    // declared earlier. The fresh form must not publish that invalid result.
    let editor = Editor::new(|s, fields| {
        let mut mill: Mill = serde_json::from_str(s).unwrap();
        let route = if mill.mode == "dry" { "belt" } else { "pipe" };
        fields.repairable_choice("route", "Route", options(&[route]), &mut mill.route)?;
        fields.choice("mode", "Mode", options(&["dry", "wet"]), &mut mill.mode)?;
        Ok(mill)
    });
    let err = editor
        .configure(
            SOURCE.replace("auto", "belt"),
            vec![set("mode", "wet")],
            preview,
        )
        .unwrap_err();
    assert_eq!(err.code, "invalid-model");
}
