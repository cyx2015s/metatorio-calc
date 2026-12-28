//! A kiln controller stores native lines, no activity catalog or LP.
use metatorio_forms::{Change, Choice, Error, Fields, Number, TextEditor};
use serde_json::json;
use std::cell::Cell;

fn change(id: &str, value: &str) -> Change {
    Change {
        id: id.into(),
        value: value.into(),
    }
}

fn controls(fields: &mut Fields, mode: &mut String, load: &mut f64) -> Result<(), Error> {
    fields.choice(
        "mode",
        "Firing",
        ["continuous", "batch"]
            .map(|s| Choice {
                label: s.into(),
                value: s.into(),
            })
            .into(),
        mode,
    )?;
    let unit = if mode == "batch" { "trays" } else { "trays/h" };
    fields.number("load", "Load", unit, load)
}

#[test]
fn schema_and_batch_validation_see_the_same_units() {
    let mut mode = "batch".to_owned();
    let mut load = 8.;
    let schema = Fields::schema(|fields| controls(fields, &mut mode, &mut load)).unwrap();
    assert_eq!(schema["properties"]["load"]["title"], "Load（trays）");
    assert_eq!(schema["properties"]["load"]["default"], "8");
    assert_eq!(
        schema["properties"]["mode"]["oneOf"][0]["const"],
        "continuous"
    );
    assert_eq!(schema["additionalProperties"], false);
    for changes in [
        vec![change("mode", "continuous"), change("load", "4")],
        vec![change("load", "4"), change("mode", "continuous")],
    ] {
        let mut draft = mode.clone();
        let mut amount = load;
        let err = Fields::edit_draft(changes, |fields| controls(fields, &mut draft, &mut amount))
            .unwrap_err();
        assert_eq!(err.code, "invalid-change");
    }
}

fn read(text: &str, fields: &mut Fields) -> Result<(String, f64), Error> {
    let (mode, load) = text
        .split_once(' ')
        .ok_or_else(|| Error::invalid("missing load"))?;
    let mut mode = mode.to_owned();
    let mut load = load.parse().map_err(|_| Error::invalid("bad load"))?;
    controls(fields, &mut mode, &mut load)?;
    Ok((mode, load))
}

#[test]
fn a_writer_cannot_silently_round_the_result() {
    let editor = TextEditor::with_writer(read, |(mode, load)| Ok(format!("{mode} {load:.0}")));
    let calls = Cell::new(0);
    let check = |value: &str| {
        calls.set(calls.get() + 1);
        Ok(value.to_string())
    };
    let configure = |changes| editor.configure("batch 8".into(), changes, check);
    assert!(configure(vec![]).unwrap().revision.is_none());
    assert_eq!(
        configure(vec![change("hidden", "1")]).unwrap_err().code,
        "invalid-change"
    );
    assert_eq!(calls.get(), 0);
    let result = configure(vec![change("load", "5")]).unwrap();
    assert_eq!(result.revision, Some(("batch 5".into(), "batch 5".into())));
    assert_eq!(
        configure(vec![change("load", "5.25")]).unwrap_err().code,
        "invalid-change"
    );
}

#[test]
fn exact_integer_capture_cannot_turn_into_another_setting() {
    let number = |i: i64| Number::read("cycles", json!(i).as_number().unwrap());
    assert!(number(9007199254740993).is_err());
    assert!(number(i64::MAX).is_err());
    for n in [i64::MIN, 9007199254740992] {
        let (fields, v) = Fields::resolve(vec![], |fields| {
            let mut exact = number(n)?;
            exact.edit(fields, "cycles", "Cycles", "runs")?;
            Ok(exact.into_json())
        })
        .unwrap();
        assert_eq!(v, json!(n));
        assert_eq!(fields[0].value, n.to_string());
    }
}
