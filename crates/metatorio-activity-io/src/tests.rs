use super::*;
use ecs_app::{App, order::Node};
use editor::{Change, Choice, Editor};
use loaders::{DEFAULT_ID, Loader, Loaders, install};
use metatorio_solver::activities::Builder;
use serde_json::{Value, json};

const WASHING: &str = include_str!("../../../example/extensions/ore-washing/washing.json");

pub(super) fn washing_example(app: &mut App) {
    app.provide::<Loaders>(Node::new(
        DEFAULT_ID,
        Loader::catalog().with_example("Washing", WASHING),
    ));
}

fn sample() -> Value {
    serde_json::from_str(WASHING).unwrap()
}

fn preview_error(input: impl AsRef<str>) -> Failure {
    evaluate(input, Mode::Preview, false).unwrap_err()
}

#[test]
fn change_is_a_strict_object_with_text_values() {
    for bad in [
        r#"["target", "1"]"#,
        r#"{"id":"target", "value":1}"#,
        r#"{"id":"target", "value":"1", "value":"2"}"#,
        r#"{"id":"target", "value":"1", "extra":false}"#,
    ] {
        assert!(serde_json::from_str::<Change>(bad).is_err(), "{bad}");
    }
    let ok = json!({"id":"target", "value":"1e-400"});
    let change: Change = serde_json::from_value(ok.clone()).unwrap();
    assert_eq!(serde_json::to_value(change).unwrap(), ok);
}

#[test]
fn independent_editors_require_an_unambiguous_loader() {
    let editor = || Editor::new(|_, _| Ok(()));
    for ids in [vec!["orphan"], vec![DEFAULT_ID, DEFAULT_ID]] {
        let mut app = App::new().add(install);
        for id in ids {
            app.provide::<Editor>(Node::new(id, editor()));
        }
        assert!(app.try_finish(Loaders::assemble).is_err());
    }
    let loaders = App::new()
        .add(install)
        .try_finish(Loaders::assemble)
        .unwrap();
    assert!(!loaders.descriptors()[0].editable);
    for (id, expected) in [(DEFAULT_ID, "read-only-loader"), ("x", "unknown-loader")] {
        assert_eq!(
            loaders
                .configure(id, WASHING.into(), vec![])
                .unwrap_err()
                .code,
            expected
        );
    }

    // An editor can be provided independently, even before the loader. It
    // cannot bypass the loader by returning a different document format.
    let mut app = App::new();
    app.provide::<Editor>(Node::new(
        DEFAULT_ID,
        Editor::new(|_, fields| {
            let mut value = 3.0;
            fields.number("cost", "Cost", "USD", &mut value)?;
            Ok(value)
        }),
    ));
    let loaders = app.add(install).try_finish(Loaders::assemble).unwrap();
    assert!(loaders.descriptors()[0].editable);
    let changes = vec![Change {
        id: "cost".into(),
        value: "4".into(),
    }];
    assert_eq!(
        loaders
            .configure(DEFAULT_ID, WASHING.into(), changes)
            .unwrap_err()
            .code,
        "invalid-json"
    );
}

#[test]
fn catalog_editor_commits_its_own_revision_without_changing_frozen_replay() {
    use project::{ActivityCompatibility, pack, read};

    let mut app = App::new();
    app.provide::<Loaders>(Node::new(
        DEFAULT_ID,
        Loader::catalog().with_revision(&["catalog/1", "mine-price/1"]),
    ));
    app.provide::<Editor>(Node::new(
        DEFAULT_ID,
        Editor::new(|input, fields| {
            let mut doc: Value = serde_json::from_str(input).unwrap();
            let price = &mut doc["activities"][0]["cost"];
            let mut n = price.as_f64().unwrap();
            fields.number("price", "Mine price", "credits/t", &mut n)?;
            *price = json!(n);
            Ok(doc)
        }),
    ));
    let registry = app.try_finish(Loaders::assemble).unwrap();
    assert!(registry.descriptors()[0].editable);
    let form = registry
        .configure(DEFAULT_ID, WASHING.into(), vec![])
        .unwrap();
    assert_eq!(form.fields[0].value, "2");
    let edit = registry
        .configure(
            DEFAULT_ID,
            WASHING.into(),
            vec![Change {
                id: "price".into(),
                value: "3".into(),
            }],
        )
        .unwrap();
    assert_eq!(edit.fields[0].value, "3");
    let source = edit.document.unwrap();
    let preview = edit.preview.unwrap();
    let revision = preview.revision();
    let stale = evaluate(WASHING, Mode::Preview, false).unwrap();
    assert_eq!(
        pack(&registry, DEFAULT_ID, &source, Some(stale.revision()))
            .unwrap_err()
            .code,
        "stale-preview"
    );
    let file = pack(&registry, DEFAULT_ID, &source, Some(revision)).unwrap();
    let active = read(&file, Some(&registry)).unwrap();
    assert_eq!(active.state, ActivityCompatibility::Matching);
    assert_eq!(active.source, source);
    let replay = read(&file, Some(&Loaders::portable())).unwrap();
    assert_eq!(replay.state, ActivityCompatibility::Changed);
    assert_eq!(
        evaluate(&replay.catalog, Mode::Preview, false)
            .unwrap()
            .revision(),
        revision
    );
}

#[test]
fn invalid_field_declarations_and_cancellation_publish_no_form() {
    use metatorio_solver::control::CancellationToken;
    let token = CancellationToken::default();
    let signal = token.clone();
    let mut app = App::new().add(install);
    app.provide::<Editor>(Node::new(
        DEFAULT_ID,
        Editor::new(move |case, fields| {
            match case {
                "duplicate" => {
                    let mut number = 1.;
                    fields.number("x", "X", "m", &mut number)?;
                    fields.number("x", "Y", "m", &mut number)?;
                }
                "options" => {
                    let option = || Choice {
                        value: "a".into(),
                        label: "A".into(),
                    };
                    fields.choice("x", "X", vec![option(), option()], &mut "a".into())?;
                }
                _ => {
                    assert!(!signal.is_cancelled());
                    signal.cancel();
                }
            }
            Ok(())
        }),
    ));
    let loaders = app.try_finish(Loaders::assemble).unwrap();
    let error = |input: &str| {
        loaders
            .configure(DEFAULT_ID, input.into(), vec![])
            .unwrap_err()
            .code
    };
    assert_eq!(error("duplicate"), "invalid-editor");
    assert_eq!(error("options"), "invalid-editor");
    token.scope(|| {
        assert_eq!(error("cancel"), "cancelled");
        assert_eq!(error("cancel"), "cancelled");
    });
}

#[test]
fn loader_slot_validates_metadata_and_preserves_declared_order() {
    let loader = || Loader::new("Example", "Typed native loader", parse_catalog);
    assert!(App::new().try_finish(Loaders::assemble).is_err());
    let mut missing = App::new();
    missing.provide::<Loaders>(Node::new("other", loader()));
    assert!(missing.try_finish(Loaders::assemble).is_err());
    for node in [
        Node::new(DEFAULT_ID, loader()),
        Node::new("", loader()),
        Node::new("--opt", loader()),
        Node::new("bad name", loader()),
        Node::new("bad", Loader::new(" ", "Description", parse_catalog)),
        Node::new("bad", Loader::new("Title", "a\nb", parse_catalog)),
        Node::new("bad", loader().with_example("示例", " ")),
        Node::new("bad", loader().with_example("a\nb", WASHING)),
        Node::new("bad", loader()).after("typo"),
    ] {
        let mut app = App::new().add(install);
        app.provide::<Loaders>(node);
        assert!(app.try_finish(Loaders::assemble).is_err());
    }
    let mut cyclic = App::new().add(install);
    cyclic.provide::<Loaders>(Node::new("a", loader()).after("b"));
    cyclic.provide::<Loaders>(Node::new("b", loader()).after("a"));
    assert!(cyclic.try_finish(Loaders::assemble).is_err());

    let mut app = App::new();
    app.provide::<Loaders>(Node::new("a", loader()).after("b"));
    app.provide::<Loaders>(Node::new("b", loader()).after(DEFAULT_ID));
    let loaders = app
        .add(washing_example)
        .try_finish(Loaders::assemble)
        .unwrap();
    let items = loaders.descriptors();
    assert_eq!(
        items.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        [DEFAULT_ID, "b", "a"]
    );
    assert_eq!(items[1].label, "Example");
    assert_eq!(items[1].description, "Typed native loader");
    assert_eq!(items[0].example.as_ref().unwrap().document, WASHING);
    assert!(
        !serde_json::to_value(&items[1])
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("example")
    );
    let mut ordered = App::new().add(install);
    ordered.provide::<Loaders>(Node::new("zz", loader()).before(DEFAULT_ID));
    let ordered = ordered.try_finish(Loaders::assemble).unwrap().descriptors();
    assert_eq!(ordered[0].id, "zz");
    assert!(!ordered[0].is_default);
    assert!(ordered[1].is_default);
    let unknown = loaders
        .evaluate("Catalog", WASHING.into(), Mode::Preview, false)
        .unwrap_err();
    assert_eq!(unknown.code, "unknown-loader");
    let via_slot = loaders
        .evaluate(
            DEFAULT_ID,
            format!("\u{feff}{WASHING}"),
            Mode::Preview,
            false,
        )
        .unwrap();
    let direct = evaluate(WASHING, Mode::Preview, false).unwrap();
    assert_eq!(
        serde_json::to_value(via_slot).unwrap(),
        serde_json::to_value(direct).unwrap()
    );
}

#[test]
fn cancellation_surrounds_the_loader_even_if_it_returns_an_error() {
    use metatorio_solver::control::CancellationToken;
    let token = CancellationToken::default();
    let signal = token.clone();
    let mut app = App::new().add(install);
    app.provide::<Loaders>(Node::new(
        "cancel",
        Loader::new("Cancel", "Cancel during loading", move |_| {
            assert!(!signal.is_cancelled(), "loader invoked after cancellation");
            signal.cancel();
            Err(Failure::invalid("incomplete model"))
        }),
    ));
    let loaders = app.try_finish(Loaders::assemble).unwrap();
    token.scope(|| {
        for _ in 0..2 {
            let error = loaders
                .evaluate("cancel", String::new(), Mode::Preview, false)
                .unwrap_err();
            assert_eq!(error.code, "cancelled");
        }
        assert_eq!(preview_error("not JSON").code, "cancelled");
    });
    assert_eq!(preview_error("not JSON").code, "invalid-json");
}

#[test]
fn preview_uses_compiled_net_rates_and_native_ids() {
    let mut model = sample();
    model["activities"][2]["id"] = json!("选矿/湿法");
    let terms = model["activities"][2]["terms"].as_array_mut().unwrap();
    terms.push(json!({"row":"ore", "rate":1}));
    let report = evaluate(format!("\u{feff}{model}"), Mode::Preview, false).unwrap();
    let result = serde_json::to_value(report).unwrap();
    assert_eq!(result["model"], model["model"]);
    let wet = &result["activities"][2];
    assert_eq!(wet["id"], "选矿/湿法");
    assert_eq!(wet["unit"], "t/h");
    let terms = wet["terms"].as_array().unwrap();
    assert!(!terms.iter().any(|t| t["row"] == "ore"));
    assert_eq!(
        terms.iter().filter(|t| t["row"] == "water/clean").count(),
        1
    );
    assert!(terms.contains(&json!({"row":"water/clean","rate":-2.0})));
}

#[test]
fn rejects_unknown_fields_duplicates_and_unresolved_references() {
    for path in [
        "",
        "/model",
        "/rows/0",
        "/rows/0/bound",
        "/activities/0",
        "/activities/0/terms/0",
    ] {
        let mut model = sample();
        model.pointer_mut(path).unwrap()["startup_inventory"] = json!(5);
        assert_eq!(
            preview_error(model.to_string()).code,
            "invalid-json",
            "{path}"
        );
    }
    let duplicate = WASHING.replacen('{', "{\"version\":1,", 1);
    assert_eq!(preview_error(duplicate).code, "invalid-json");
    for (path, value) in [
        ("/rows/2/id", "ore"),
        ("/activities/1/id", "mine"),
        ("/activities/0/unit", " "),
        ("/model/cost_unit", " credits"),
        ("/activities/0/terms/0/row", "other/ore"),
    ] {
        let mut model = sample();
        *model.pointer_mut(path).unwrap() = json!(value);
        assert_eq!(
            preview_error(model.to_string()).code,
            "invalid-model",
            "{path}"
        );
    }
    let mut model = sample();
    model["version"] = json!(2);
    assert_eq!(preview_error(model.to_string()).code, "unsupported-version");
}

#[test]
fn named_records_and_fidelity_require_the_declared_json_shape() {
    for (path, fields) in [
        ("", &["version", "model", "rows", "activities"][..]),
        ("/model", &["id", "cost_unit", "fidelity", "assumptions"]),
        ("/rows/0", &["id", "unit", "bound"]),
        ("/activities/0", &["id", "unit", "cost", "terms"]),
        ("/activities/0/terms/0", &["row", "rate"]),
    ] {
        let mut input = sample();
        let record = input.pointer_mut(path).unwrap();
        *record = Value::Array(fields.iter().map(|&key| record[key].clone()).collect());
        assert_eq!(
            preview_error(input.to_string()).code,
            "invalid-json",
            "{path}"
        );
    }
    for value in [json!({"exact":null}), json!(0), json!(["exact"])] {
        let mut input = sample();
        input["model"]["fidelity"] = value;
        assert_eq!(preview_error(input.to_string()).code, "invalid-json");
    }
    let duplicate = WASHING.replacen(r#""rate":1"#, r#""rate":0,"rate":1"#, 1);
    assert_eq!(preview_error(duplicate).code, "invalid-json");
}

#[test]
fn never_silently_zeroes_a_nonzero_literal() {
    for field in [
        "/activities/0/cost",
        "/rows/0/bound/equal",
        "/rows/3/bound/at-least",
        "/rows/4/bound/at-most",
        "/activities/0/terms/0/rate",
    ] {
        let mut model = sample();
        *model.pointer_mut(field).unwrap() = json!("TOKEN");
        let model = model.to_string();
        for token in ["1e999", "-1e-400", "null", "\"0\"", "NaN"] {
            let error = preview_error(model.replace("\"TOKEN\"", token));
            assert_eq!(error.code, "invalid-json", "{field} = {token}");
        }
        evaluate(
            model.replace("\"TOKEN\"", "-0.00E-400"),
            Mode::Preview,
            false,
        )
        .unwrap();
    }
}

#[test]
fn fidelity_and_backend_selection_require_explicit_consent() {
    let unsupported = WASHING.replace("\"exact\"", "\"unsupported\"");
    for mode in [Mode::Preview, Mode::Full(None), Mode::ColumnGeneration] {
        let error = evaluate(&unsupported, mode, true).unwrap_err();
        assert_eq!(error.code, "unsupported-model");
        assert_eq!(error.model.unwrap().fidelity, Fidelity::Unsupported);
    }
    let approx = WASHING.replace("\"exact\"", "\"approximate\"");
    evaluate(&approx, Mode::Preview, false).unwrap();
    for mode in [Mode::Full(None), Mode::ColumnGeneration] {
        let error = evaluate(&approx, mode, false).unwrap_err();
        assert_eq!(error.code, "approximation-not-authorized");
        assert!(!error.model.unwrap().assumptions.is_empty());
    }
    let mut missing = sample();
    missing["model"]["fidelity"] = json!("approximate");
    missing["model"]["assumptions"] = json!([]);
    assert_eq!(preview_error(missing.to_string()).code, "invalid-model");
    let legacy = Mode::Full(Some("rust-certified"));
    assert_eq!(
        evaluate(WASHING, legacy, false).unwrap_err().code,
        "unknown-solver"
    );
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-6, "{actual} vs {expected}");
}

#[test]
fn native_solve_checks_even_unselected_activity_names() {
    struct Routes {
        program: Program<usize, usize>,
        labels: [&'static str; 3],
    }
    impl NativeProgram for Routes {
        type Resource = usize;
        type Activity = usize;

        fn program(&self) -> &Program<usize, usize> {
            &self.program
        }
        fn model(&self) -> Model {
            Model {
                id: "routes".into(),
                cost_unit: "coins".into(),
                fidelity: Fidelity::Exact,
                assumptions: vec![],
            }
        }
        fn row(&self, _: &usize) -> (String, String) {
            ("cargo".into(), "kg/s".into())
        }
        fn activity(&self, key: &usize) -> (String, String) {
            (self.labels[*key].into(), "ships".into())
        }
    }
    let mut builder = Builder::new();
    builder.row(0, Row::Equal(1.)).unwrap();
    for (i, price) in [1., 2., 3.].into_iter().enumerate() {
        builder.activity(i, price, [(0, 1.)]).unwrap();
    }
    let program = builder.finish().unwrap();
    let mut routes = Routes {
        program,
        labels: ["fast", "slow", "slowest"],
    };
    let run = |routes: &Routes, mode| {
        Evaluation::new(mode)
            .export(true)
            .bind()
            .native(routes)
            .and_then(Evaluated::report)
    };
    let Outcome::Solved { activities, .. } = run(&routes, Mode::Full(None)).unwrap().outcome else {
        panic!()
    };
    assert_eq!(activities[0].id, "fast");
    close(activities[0].amount, 1.);
    for labels in [
        ["fast", "fast", "slowest"],
        ["fast", "slow", "slow"],
        ["fast", "slow", " "],
    ] {
        routes.labels = labels;
        for mode in [Mode::Preview, Mode::Full(None), Mode::ColumnGeneration] {
            let error = run(&routes, mode).unwrap_err();
            assert_eq!(error.code, "invalid-model", "{error}");
            assert!(error.message.contains("活动"));
        }
    }
}

#[test]
fn portable_export_preserves_combined_terms_and_rejects_aliases() {
    let mut builder = Builder::new();
    builder.row(0, Row::Equal(1.)).unwrap();
    builder.row(1, Row::AtMost(2.)).unwrap();
    builder
        .activity(0, 1., [(0, 1.), (1, 3.), (1, -1.)])
        .unwrap();
    builder.activity(1, 2., [(0, 2.), (1, 8.)]).unwrap();
    let program = builder.finish().unwrap();
    let model = || Model {
        id: "test:cost".into(),
        cost_unit: "points".into(),
        fidelity: Fidelity::Exact,
        assumptions: vec![],
    };
    let distinct = |i: &i32| (i.to_string(), "qty".into());
    let alias = |_: &i32| ("same".to_owned(), "qty".into());
    assert!(Catalog::from_program(&program, model(), distinct, alias).is_err());
    assert!(Catalog::from_program(&program, model(), alias, distinct).is_err());
    // Row and activity names have independent namespaces.
    let catalog = Catalog::from_program(&program, model(), distinct, distinct).unwrap();
    let json = serde_json::to_string(&catalog).unwrap();
    let Outcome::Preview {
        available_solvers,
        rows,
        activities,
    } = evaluate(&json, Mode::Preview, false).unwrap().outcome
    else {
        panic!()
    };
    assert_eq!(available_solvers.first(), Some(&LpSolver::default()));
    for solver in LpSolver::ALL {
        assert_eq!(available_solvers.contains(&solver), solver.is_available());
    }
    assert_eq!(rows[1].bound, Row::AtMost(2.));
    assert_eq!(activities[0].terms.len(), 2);
    assert_eq!(activities[0].terms[1].row, "1");
    assert_eq!(activities[0].terms[1].rate, 2.);
    let Outcome::Solved { cost, .. } = evaluate(json, Mode::Full(None), false).unwrap().outcome
    else {
        panic!()
    };
    close(cost, 1.);
}

#[test]
fn generation_uses_the_linked_highs_or_fails_without_fallback() {
    // Cargo unifies solver features across all hosts in the build. A sibling
    // may have linked HiGHS even when this crate only requested microlp.
    let result = evaluate(WASHING, Mode::ColumnGeneration, false);
    if !LpSolver::Highs.is_available() {
        assert_eq!(result.unwrap_err().code, "backend-unavailable");
        return;
    }
    let Outcome::Solved {
        solver,
        method,
        cost,
        pricing_passes,
        ..
    } = result.unwrap().outcome
    else {
        panic!("expected a generated solution")
    };
    assert_eq!(solver, LpSolver::Highs);
    assert_eq!(method, "column-generation");
    assert!(pricing_passes > 0);
    close(cost, 35.);
}

#[test]
fn compiled_backends_match_hand_solution_and_report_slack_in_native_units() {
    for solver in LpSolver::ALL {
        let mode = Mode::Full(Some(solver.as_str()));
        let report = evaluate(WASHING, mode, false);
        if !solver.is_available() {
            assert_eq!(report.unwrap_err().code, "backend-unavailable");
            continue;
        }
        let Outcome::Solved {
            cost,
            activities,
            rows,
            pricing_passes,
            ..
        } = report.unwrap().outcome
        else {
            panic!("expected a solution")
        };
        close(cost, 35.);
        assert_eq!(pricing_passes, 0);
        assert_eq!(activities.len(), 5);
        for (actual, expected) in activities.iter().zip([10., 4.5, 2., 4., 2.]) {
            close(actual.amount, expected);
        }
        close(activities.iter().map(|a| a.cost).sum(), cost);
        for row in rows {
            close(row.violation, 0.);
        }
        let mut loose = sample();
        loose["rows"][4]["bound"]["at-most"] = json!(16);
        let r = evaluate(loose.to_string(), Mode::Full(Some(solver.as_str())), false).unwrap();
        let Outcome::Solved { cost, rows, .. } = r.outcome else {
            panic!("expected a solution")
        };
        close(cost, 27.);
        let drive = &rows[4];
        assert_eq!(drive.constraint.unit, "kW");
        close(drive.total, 15.);
        close(drive.residual, -1.);
        close(drive.violation, 0.);
    }
}
