use ecs_app::App;
use metatorio_activity_io::{
    Fidelity, Mode, NativeExport, Outcome, Report,
    editor::Change,
    loaders::{self, Adapter, Loaders},
};
use serde_json::{Value, json};
use std::{fs, path::Path};

const ID: &str = "twin-mill";
const SOURCE: &str = include_str!("../../../example/extensions/twin-mill/order.json");

fn registry(adapter: Adapter) -> Loaders {
    let mut app = App::new().add(loaders::install);
    app.provide::<Adapter>(adapter);
    app.try_finish(Loaders::assemble).unwrap()
}

fn package() -> Loaders {
    registry(
        metatorio_lua::load(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../example/extensions/twin-mill/adapter.json"),
        )
        .unwrap(),
    )
}

fn change(id: &str, value: &str) -> Change {
    Change {
        id: id.into(),
        value: value.into(),
    }
}

fn export(report: &Report) -> Value {
    match report.export().unwrap() {
        NativeExport::Ready { json, .. } => serde_json::from_str(json).unwrap(),
        other => panic!("{other:?}"),
    }
}

fn modes() -> Vec<Mode<'static>> {
    #[cfg(feature = "highs")]
    return vec![Mode::Full(None), Mode::ColumnGeneration];
    #[cfg(not(feature = "highs"))]
    vec![Mode::Full(None)]
}

// An activities-only host can compile, edit and preview with no solver.
// Exercise the same operation and require an explicit failure in that build.
fn preview_only() -> bool {
    !cfg!(any(feature = "microlp", feature = "highs"))
        && !metatorio_solver::LpSolver::default().is_available()
}

fn solve(result: Result<Report, metatorio_activity_io::Failure>) -> Option<Report> {
    if preview_only() {
        assert_eq!(result.unwrap_err().code, "backend-unavailable");
        None
    } else {
        Some(result.unwrap())
    }
}

#[test]
fn edit_switches_an_isolated_network_without_reencoding_the_game_as_factorio() {
    let loaders = package();
    let desc = loaders.descriptors().pop().unwrap();
    assert!(desc.editable);
    assert_eq!(desc.example.unwrap().document, SOURCE);
    let result = loaders
        .configure(ID, SOURCE.into(), vec![change("/mills/wet/grid", "blue")])
        .unwrap();
    assert_eq!(result.fields.len(), 5);
    let doc = result.document.unwrap();
    let fresh = loaders
        .evaluate(ID, doc.clone(), Mode::Preview, false)
        .unwrap();
    assert_eq!(json!(fresh), json!(result.preview.unwrap()));
    // x+2y=12, water 10y<=50, red x+4y<=18 before rewiring.
    // Mining costs 12 and installed capacity 2x+2y. Minimize by maximizing y.
    for (order, expected_cost, wet, water) in [(SOURCE, 30., 3., 30.), (&doc[..], 26., 5., 50.)] {
        for mode in modes() {
            let Some(result) = solve(loaders.evaluate_with_export(ID, order.into(), mode, false))
            else {
                continue;
            };
            let out = export(&result);
            assert_eq!(out["item"], "dust@iron");
            assert_eq!(
                out["notes"],
                json!({"region":"north","batches":[],"owner":null})
            );
            let Outcome::Solved {
                cost, activities, ..
            } = result.outcome()
            else {
                panic!()
            };
            assert!((*cost - expected_cost).abs() < 1e-8);
            assert_eq!(out["points"], *cost);
            assert!((out["water_mB_s"].as_f64().unwrap() - water).abs() < 1e-8);
            let amount = activities.iter().find(|a| a.id == "wet").unwrap().amount;
            assert!((amount - wet).abs() < 1e-8);
            assert_eq!(out["machines"][1]["equivalent"], amount);
        }
    }
    let zero = loaders
        .configure(ID, SOURCE.into(), vec![change("/grids/red", "0")])
        .unwrap();
    for mode in modes() {
        let error = loaders
            .evaluate(ID, zero.document.clone().unwrap(), mode, false)
            .unwrap_err();
        assert_eq!(
            error.code,
            if preview_only() {
                "backend-unavailable"
            } else {
                "infeasible"
            }
        );
    }
}

#[test]
fn approximation_is_not_accepted_by_edit_or_export_and_unsupported_is_never_solved() {
    let loaders = package();
    let edit = loaders
        .configure(
            ID,
            SOURCE.into(),
            vec![
                change("/treatment", "recover"),
                change("/mills/wet/grid", "blue"),
            ],
        )
        .unwrap();
    let doc = edit.document.unwrap();
    let preview = edit.preview.unwrap();
    assert_eq!(preview.model().fidelity, Fidelity::Approximate);
    let Outcome::Preview { activities, .. } = preview.outcome() else {
        panic!()
    };
    let wet = activities.iter().find(|a| a.id == "wet").unwrap();
    let water: Vec<_> = wet
        .terms
        .iter()
        .filter(|t| t.row == "water")
        .map(|t| t.rate)
        .collect();
    assert_eq!(water, [5.]);
    for mode in modes() {
        let err = loaders
            .evaluate_with_export(ID, doc.clone(), mode, false)
            .unwrap_err();
        assert_eq!(err.code, "approximation-not-authorized");
    }
    for mode in modes() {
        let Some(result) = solve(loaders.evaluate_with_export(ID, doc.clone(), mode, true)) else {
            continue;
        };
        assert!((export(&result)["points"].as_f64().unwrap() - 24.).abs() < 1e-8);
        assert_eq!(export(&result)["machines"].as_array().unwrap().len(), 1);
    }
    let err = loaders
        .configure(ID, SOURCE.into(), vec![change("/treatment", "batch")])
        .unwrap_err();
    assert_eq!(err.code, "unsupported-model");
    assert!(err.to_string().contains("初始库存"));
    let batch = SOURCE.replace("once", "batch");
    let err = loaders
        .evaluate(ID, batch, Mode::Full(None), true)
        .unwrap_err();
    assert_eq!(err.code, "unsupported-model");
}

const SIMPLE: &str = r#"
local p, api = ...
api.model("coins", "exact")
api.row("fish", "kg/s", "=", 2)
api.activity("catch", "kg/s", 1, "fish", 1)
"#;

fn manifest() -> Value {
    json!({"api":1,"id":ID,"label":"测试","description":"一个例子","script":"test.lua"})
}

fn temporary(source: &str, manifest: &Value) -> Result<Adapter, String> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("adapter.json");
    fs::write(dir.path().join("test.lua"), source).unwrap();
    fs::write(&path, manifest.to_string()).unwrap();
    // The files vanish before any evaluation. No request may reopen them.
    metatorio_lua::load(&path)
}

fn script(source: &str) -> Loaders {
    registry(temporary(source, &manifest()).unwrap())
}

#[test]
fn a_process_owns_a_fixed_registration_and_each_request_has_its_own_vm() {
    let loaders = script(&format!(
        r#"{SIMPLE}
        assert(private == nil)
        private = 7
        assert(io == nil and os == nil and debug == nil and load == nil and require == nil)
        assert(api.kind(p.list) == "array" and api.kind(p.obj) == "object")
        assert(api.kind(p.list[1]) == "null" and api.kind(api.keys(p)) == "array")
        return function(plan)
            return {{project=p, names=api.keys(p), empty=api.keys({{}}), used=api.keys(plan.amounts)}}
        end"#
    ));
    let doc = json!({"obj":{},"list":[null,[],9223372036854775807i64],"code":"error('not code')"});
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let Some(result) = solve(loaders.evaluate_with_export(
                    ID,
                    doc.to_string(),
                    Mode::Full(None),
                    false,
                )) else {
                    return;
                };
                assert_eq!(
                    export(&result),
                    json!({"project":doc,"names":["code","list","obj"],"empty":[],"used":["catch"]})
                );
            });
        }
    });
}

#[test]
fn export_failure_keeps_the_actual_solution_and_never_adds_columns() {
    for invalid in [
        "api.activity('too late', 'unit', 0, 'fish', 9)",
        "error('export only')",
        "local t = api.array(); t[3] = 7; return t",
        "local t = api.array(); t.extra = 2; return t",
        "local cycle = {}; cycle.self = cycle; return cycle",
        "return 0/0",
        "return { 1, 2, 3 }",
        "return api.keys(api.array())",
    ] {
        let loaders = script(&format!("{SIMPLE}\nreturn function(plan) {invalid} end"));
        let Some(normal) = solve(loaders.evaluate(ID, "{}".into(), Mode::Full(None), false)) else {
            continue;
        };
        assert!(normal.export().is_none());
        let answer = loaders
            .evaluate_with_export(ID, "{}".into(), Mode::Full(None), false)
            .unwrap();
        assert!(
            matches!(answer.export(), Some(NativeExport::Unavailable { .. })),
            "{invalid}"
        );
        let Outcome::Solved {
            activities, cost, ..
        } = answer.outcome()
        else {
            panic!()
        };
        assert_eq!(activities.len(), 1);
        assert!((*cost - 2.).abs() < 1e-9);
    }
}

#[test]
fn a_broken_install_fails_before_registration_but_registration_never_runs_the_script() {
    let original = manifest();
    for invalid in [
        json!({"api":2}),
        json!({"script":"../test.lua"}),
        json!({"typo":1}),
    ] {
        let mut m = original.clone();
        m.as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        assert!(temporary(SIMPLE, &m).is_err());
    }
    assert!(temporary("if ???", &original).is_err());
    assert!(temporary("\x1bLua", &original).is_err());
    let installed = script("error('only on selection')");
    assert_eq!(installed.descriptors().len(), 2);
    let err = installed
        .evaluate(ID, "{}".into(), Mode::Preview, false)
        .unwrap_err();
    assert!(err.message.contains("only on selection"));
}

#[test]
fn rules_cannot_be_silently_ignored_due_to_a_lua_type_or_arity_error() {
    for append in [
        "api.row('x', 'kg', '=', 1, 'extra')",
        "api.row('x', 'kg', '>', 1)",
        "api.row(42, 'kg', '=', 1)",
        "api.model('cost', 'exact')",
        "api.activity('foo', 'unit', 1, 'fish')",
        "api.activity('foo', 'unit', 1, 'fish', '2')",
        "api.activity('foo', 'unit', 1, 'fish', 1/0)",
        "api.activity('foo', 'unit', 1, 'fish', 9007199254740993)",
        "api.activity('foo', 'unit', 1, 'missing', -1)",
        "api.activity('catch', 'unit', 1, 'fish', 1)",
        "return 'ignored', nil",
    ] {
        let loaders = script(&format!("{SIMPLE}\n{append}"));
        for mode in [Mode::Preview, Mode::Full(None)] {
            assert!(
                loaders.evaluate(ID, "{}".into(), mode, false).is_err(),
                "{append}"
            );
        }
    }
}

#[test]
fn finite_budgets_and_cancellation_end_requests_without_publishing_partial_results() {
    let loaders = script(&format!("{SIMPLE}\nwhile true do end"));
    let error = loaders
        .evaluate(ID, "{}".into(), Mode::Preview, false)
        .unwrap_err();
    assert_eq!(error.code, "adapter-error");
    assert!(error.message.contains("指令预算"), "{error}");
    let token = metatorio_solver::control::CancellationToken::default();
    token.cancel();
    let error = token
        .scope(|| loaders.evaluate(ID, "{}".into(), Mode::Preview, false))
        .unwrap_err();
    assert_eq!(error.code, "cancelled");
    let loaders = script(&format!("{SIMPLE}\nlocal x = string.rep('a', 72000000)"));
    let error = loaders
        .evaluate(ID, "{}".into(), Mode::Preview, false)
        .unwrap_err();
    assert_eq!(error.code, "adapter-error");
}

#[test]
fn manifest_constraints_apply_even_if_a_script_fails_to_validate_its_own_inputs() {
    let mut m = manifest();
    m["parameters"] = json!([
        {"kind":"choice","path":"/grid","label":"电网","options":[{"value":"red","label":"红"}]},
        {"kind":"number","path":"/rate","label":"需求","unit":"kg/s"}
    ]);
    let host = registry(temporary(SIMPLE, &m).unwrap());
    for document in [
        json!({"rate":1}),
        json!({"grid":false,"rate":1}),
        json!({"grid":"red","rate":"4"}),
        json!({"grid":"red","rate":9007199254740993i64}),
    ] {
        let doc = document.to_string();
        assert!(host.configure(ID, doc.clone(), vec![]).is_err());
        for mode in [Mode::Preview, Mode::Full(None)] {
            assert!(
                host.evaluate(ID, doc.clone(), mode, false).is_err(),
                "{doc}"
            );
        }
    }
    let stale = json!({"grid":"blue","rate":1}).to_string();
    let form = host.configure(ID, stale.clone(), vec![]).unwrap();
    assert_eq!(form.fields[0].value, "blue");
    assert!(form.document.is_none() && form.preview.is_none());
    for mode in [Mode::Preview, Mode::Full(None)] {
        let failure = host.evaluate(ID, stale.clone(), mode, false).unwrap_err();
        assert_eq!(failure.code, "invalid-model");
    }
    let fixed = host
        .configure(ID, stale, vec![change("/grid", "red")])
        .unwrap();
    assert!(fixed.document.is_some() && fixed.preview.is_some());
}

#[test]
fn upgrading_a_manifest_requires_explicit_replacement_of_all_retired_choices() {
    let build = |route: &str, grid: &str| {
        let mut m = manifest();
        m["parameters"] = json!([
            {"kind":"choice","path":"/route","label":"路线","options":[{"value":route,"label":"路线"}]},
            {"kind":"choice","path":"/grid","label":"电网","options":[{"value":grid,"label":"电网"}]}
        ]);
        registry(temporary(SIMPLE, &m).unwrap())
    };
    let old = build("legacy", "");
    let new = build("dry", "red");
    assert_ne!(
        old.adapter_revision(ID).unwrap(),
        new.adapter_revision(ID).unwrap()
    );
    let original = json!({"route":"legacy","grid":"","notes":{"large":i64::MAX}});
    let input = original.to_string();
    old.evaluate(ID, input.clone(), Mode::Preview, false)
        .unwrap();
    for mode in [Mode::Preview, Mode::Full(None)] {
        let err = new
            .evaluate_with_export(ID, input.clone(), mode, true)
            .unwrap_err();
        assert_eq!(err.code, "invalid-model");
    }
    let form = new.configure(ID, input.clone(), vec![]).unwrap();
    assert_eq!(form.fields[0].value, "legacy");
    assert_eq!(form.fields[1].value, "");
    for changes in [
        vec![change("/grid", "red")],
        vec![change("/route", "dry")],
        vec![change("/route", "dry"), change("/grid", "")],
    ] {
        assert!(new.configure(ID, input.clone(), changes).is_err());
    }
    let fixed = new
        .configure(
            ID,
            input.clone(),
            vec![change("/grid", "red"), change("/route", "dry")],
        )
        .unwrap();
    let saved = fixed.document.unwrap();
    let reopened = new
        .evaluate(ID, saved.clone(), Mode::Preview, false)
        .unwrap();
    assert_eq!(json!(fixed.preview.unwrap()), json!(reopened));
    let mut expected = original;
    expected["grid"] = json!("red");
    expected["route"] = json!("dry");
    assert_eq!(serde_json::from_str::<Value>(&saved).unwrap(), expected);
    // The original registration and bytes still work together.
    old.evaluate(ID, input, Mode::Preview, false).unwrap();
}
