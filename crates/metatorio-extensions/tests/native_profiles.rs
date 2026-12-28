//! Outside the compiler module. Only the public extension API is used.
use ecs_app::App;
use metatorio_activity_io::{editor::Change, loaders};
use metatorio_extensions::{
    Extensions,
    profiles::{Compilers, ProfileSource},
};
use serde_json::{Value, json};

const CAPTURE: &str = include_str!("../../../example/extensions/permit-power/capture.json");

fn base() -> ProfileSource {
    ProfileSource::new(
        br#"{"recipe":{"iron-gear-wheel":{"enabled":false}},
        "assembling-machine":{"assembling-machine-2":{"crafting_speed":1,"energy_usage":"4W"}}}"#
            .to_vec(),
    )
}

fn input(base: &ProfileSource, power: bool) -> String {
    let mut data: Value = serde_json::from_str(CAPTURE).unwrap();
    data["base_context"] = json!(base.id());
    if !power {
        data["providers"].as_array_mut().unwrap().remove(0);
    }
    data.to_string()
}

fn app() -> App {
    App::new().add(loaders::install)
}

fn permit(app: &mut App, version: &str) {
    Compilers::register(
        app,
        "metatorio-permit",
        "配方许可示例",
        version,
        vec![],
        |input, _, resolve| {
            let recipe = input["payload"]["recipe"]
                .as_str()
                .ok_or("missing recipe")?;
            let enabled = input["payload"]["enabled"]
                .as_bool()
                .ok_or("missing flag")?;
            let values = resolve(json!([{
                "id":"permission","label":recipe,"value":if enabled {"yes"} else {"no"},
                "help":"只影响此计算副本。",
                "options":[{"value":"yes","label":"允许生产"},{"value":"no","label":"禁止生产"}]
            }]))?;
            let op = if values["permission"] == "yes" {
                "enabled_recipes"
            } else {
                "disabled_recipes"
            };
            Ok(json!({"selections":[{
                "source":"permission","choice":values["permission"],(op):[recipe]
            }]}))
        },
    )
    .unwrap();
}

fn off() -> Vec<Change> {
    vec![Change {
        id: "metatorio-permit/permission".into(),
        value: "no".into(),
    }]
}

#[test]
fn native_capture_replays_and_detects_changed_code() {
    let registry = |version: &str| {
        let mut app = app();
        permit(&mut app, version);
        Extensions::assemble(app).unwrap().compilers
    };
    let base = base();
    let registry_v1 = registry("v1");
    let view = registry_v1
        .preview(&base, &input(&base, false), off())
        .unwrap();
    assert_eq!(view.fields[0].captured, "yes");
    let text = view.into_rules().unwrap();
    let rule: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        rule["selections"][0]["disabled_recipes"],
        json!(["iron-gear-wheel"])
    );
    assert_eq!(
        text,
        registry_v1
            .preview(&base, &text, vec![])
            .unwrap()
            .into_rules()
            .unwrap()
    );
    assert!(registry("v2").preview(&base, &text, vec![]).is_err());
}

#[test]
fn skipped_or_rejected_fields_are_not_a_valid_contribution() {
    for attempt in [false, true] {
        let mut app = app();
        Compilers::register(&mut app,"metatorio-permit","Bad","1",vec![],
        move |_,_,resolve| {
            if attempt {
                let _ = resolve(json!([{"id":"n","label":"test","value":9007199254740993_i64,"unit":"W"}]));
            }
            Ok(json!({"selections":[{"source":"bad","choice":"yes","enabled_recipes":["iron-gear-wheel"]}]}))
        }).unwrap();
        let base = base();
        let error = Extensions::assemble(app)
            .unwrap()
            .compilers
            .preview(&base, &input(&base, false), vec![])
            .unwrap_err();
        assert!(error.contains("没有成功校验表单"), "{error}");
    }
}

#[cfg(not(feature = "lua"))]
#[test]
fn a_script_path_is_never_silently_ignored() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ignored.json");
    assert!(
        Extensions::profiles([path])
            .err()
            .unwrap()
            .contains("未启用 Lua")
    );
}

#[cfg(feature = "lua")]
#[test]
fn lua_can_depend_on_native_fields_and_only_the_recorded_compiler_identity_changes() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions");
    let power = dir.join("permit-power/profile.json");
    let script = dir.join("recipe-permit/profile.json");
    let all_lua = Extensions::profiles([&power, &script]).unwrap();
    let mut mixed = app();
    Compilers::install(&mut mixed, &power).unwrap();
    permit(&mut mixed, "v1");
    let mixed = Extensions::assemble(mixed).unwrap().compilers;
    let base = base();
    let data = input(&base, true);
    for changes in [vec![], off()] {
        let compare = |compilers: &Compilers| {
            let view = compilers.preview(&base, &data, changes.clone()).unwrap();
            let mut rule: Value = serde_json::from_str(view.rules.as_deref().unwrap()).unwrap();
            let a = rule.get_mut("authoring").unwrap();
            assert!(
                a.as_object_mut()
                    .unwrap()
                    .remove("compiled_revision")
                    .is_some()
            );
            let key = a["compilers"]
                .as_object_mut()
                .unwrap()
                .remove("metatorio-permit")
                .unwrap();
            (key, json!([view.fields, view.notes, view.blocked, rule]))
        };
        let (script_id, expected) = compare(&all_lua);
        let (native_id, result) = compare(&mixed);
        assert_ne!(script_id, native_id);
        assert_eq!(expected, result);
        let original = all_lua
            .preview(&base, &data, changes)
            .unwrap()
            .into_rules()
            .unwrap();
        assert!(mixed.preview(&base, &original, vec![]).is_err());
    }
}
