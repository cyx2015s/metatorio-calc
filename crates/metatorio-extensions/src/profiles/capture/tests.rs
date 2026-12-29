//! Plugin boundaries, including protocol and replay failures, with tiny
//! modules independent of the large game-data regression.
use super::*;
use crate::Extensions;
use metatorio_forms::FieldKind;
use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::profiles::ProfileSource;

mod imports;

static BASE: std::sync::LazyLock<ProfileSource> = std::sync::LazyLock::new(|| {
    ProfileSource::new(br#"{"recipe":{"gear":{},"wire":{}}}"#.to_vec())
});
const PERMIT: &str = include_str!("../../../../../example/extensions/recipe-permit/profile.lua");

fn manifest(root: &Path, id: &str, source: &str) -> PathBuf {
    let dir = root.join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("rule.lua"), source).unwrap();
    let path = dir.join("profile.json");
    fs::write(
        &path,
        json!({"api":1,"kind":"factorio-profile","id":id,"title":"Test",
        "script":"rule.lua"})
        .to_string(),
    )
    .unwrap();
    path
}

fn provider(id: &str, name: &str) -> Value {
    json!({"id":id,"version":"0.1.0","payload":{"recipe":name,"enabled":true}})
}
fn doc(providers: Vec<Value>) -> String {
    json!({"version":1,"base_context":BASE.id(),"save":"s","revision":"tick 1","force":"player",
        "providers":providers})
    .to_string()
}
fn change(id: &str, value: &str) -> Change {
    Change {
        id: format!("{id}/permission"),
        value: value.into(),
    }
}
fn one(source: &str) -> Compilers {
    let tmp = tempfile::tempdir().unwrap();
    Extensions::profiles([manifest(tmp.path(), "iron", source)]).unwrap()
}

#[test]
fn providers_compose_in_canonical_order_and_cannot_claim_each_others_fields() {
    let root = tempfile::tempdir().unwrap();
    let a = manifest(root.path(), "iron", PERMIT);
    let b = manifest(root.path(), "copper", PERMIT);
    let plugins = Extensions::profiles([&a, &b]).unwrap();
    assert_eq!(
        plugins.catalog(),
        [
            ("copper".into(), "Test".into()),
            ("iron".into(), "Test".into())
        ]
    );
    let input = doc(vec![provider("iron", "gear"), provider("copper", "wire")]);
    let reversed = doc(vec![provider("copper", "wire"), provider("iron", "gear")]);
    let view = plugins
        .preview(&BASE, &input, vec![change("iron", "no")])
        .unwrap();
    assert_eq!(view.fields[0].field.id, "copper/permission");
    assert_eq!(view.fields[1].captured, "yes");
    let text = view.into_rules().unwrap();
    assert_eq!(
        text,
        Extensions::profiles([&b, &a])
            .unwrap()
            .preview(&BASE, &reversed, vec![change("iron", "no")])
            .unwrap()
            .into_rules()
            .unwrap()
    );
    let rules: Profile = serde_json::from_str(&text).unwrap();
    assert_eq!(rules.selections[0].enabled_recipes, ["wire"]);
    assert_eq!(rules.selections[1].disabled_recipes, ["gear"]);
    assert_eq!(
        text,
        plugins
            .preview(&BASE, &text, vec![])
            .unwrap()
            .into_rules()
            .unwrap()
    );
    let replay = plugins
        .preview(&BASE, &text, vec![change("copper", "no")])
        .unwrap();
    assert!(
        replay
            .fields
            .iter()
            .all(|f| f.field.value == "no" && f.captured == "yes")
    );
    assert!(Extensions::profiles([&a, &a]).is_err());
    assert!(
        Extensions::profiles([&b])
            .unwrap()
            .preview(&BASE, &input, vec![])
            .is_err()
    );
    let collision = doc(vec![provider("iron", "gear"), provider("copper", "gear")]);
    assert!(plugins.preview(&BASE, &collision, vec![]).is_err());
}

#[test]
fn replay_checks_both_the_installed_program_and_the_entire_old_projection_before_editing() {
    let plugin = one(PERMIT);
    let input = doc(vec![provider("iron", "gear")]);
    let text = plugin
        .preview(&BASE, &input, vec![])
        .unwrap()
        .into_rules()
        .unwrap();
    let mut corrupt: Value = serde_json::from_str(&text).unwrap();
    corrupt["selections"][0]["enabled_recipes"] = json!(["another-recipe"]);
    // Even a newly computed offline revision cannot replace replaying the
    // actual compiler. This plausible rule still disagrees with the program.
    let mut restamped: Profile = serde_json::from_value(corrupt.clone()).unwrap();
    let recipe = restamped.authoring.take().unwrap();
    restamped
        .record_authoring(
            recipe.capture,
            recipe.compilers,
            recipe.values,
            recipe.notes,
        )
        .unwrap();
    let restamped = serde_json::to_string(&restamped).unwrap();
    for edits in [
        vec![],
        vec![change("iron", "yes")],
        vec![change("iron", "no")],
    ] {
        let error = plugin
            .preview(&BASE, &corrupt.to_string(), edits.clone())
            .unwrap_err();
        assert!(error.contains("重新编译"), "{error}");
        let error = plugin
            .preview(&BASE, &restamped, edits.clone())
            .unwrap_err();
        assert!(error.contains("重新编译与已保存"), "{error}");
        let revised = one(&format!("-- newer compiler\n{PERMIT}"));
        assert!(
            revised
                .preview(&BASE, &text, edits)
                .unwrap_err()
                .contains("版本")
        );
    }
    let after = plugin
        .preview(&BASE, &text, vec![change("iron", "no")])
        .unwrap()
        .into_rules()
        .unwrap();
    let back = plugin
        .preview(&BASE, &after, vec![change("iron", "yes")])
        .unwrap()
        .into_rules()
        .unwrap();
    assert_eq!(text, back);
}

#[test]
fn unknown_ambiguous_and_malformed_records_are_not_partially_applied() {
    let c = one(PERMIT);
    let input = doc(vec![provider("iron", "gear")]);
    let twice = doc(vec![provider("iron", "gear"), provider("iron", "wire")]);
    let bad = input.replacen("{", r#"{"version":1,"#, 1);
    for s in [
        &bad,
        &twice,
        &doc(vec![]),
        &doc(vec![provider("unknown", "wire")]),
    ] {
        assert!(c.preview(&BASE, s, vec![]).is_err());
    }
    assert!(
        c.preview(&ProfileSource::new(b"{}".to_vec()), &input, vec![])
            .is_err()
    );
    for edits in [
        vec![change("iron", "unknown")],
        vec![change("other", "no")],
        vec![change("iron", "no"), change("iron", "yes")],
    ] {
        assert!(c.preview(&BASE, &input, edits).is_err());
    }
    assert!(Extensions::profiles(["relative/profile.json"]).is_err());
}

#[test]
fn a_repairable_refusal_has_a_form_but_no_publishable_rules() {
    let script = PERMIT.replace(
        "local change =",
        r#"if values.permission == "yes" then
        return {blocked=api.array{"needs consent"},selections=api.array()} end
        local change ="#,
    );
    let c = one(&script);
    let input = doc(vec![provider("iron", "gear")]);
    let blocked = c.preview(&BASE, &input, vec![]).unwrap();
    assert_eq!(blocked.fields.len(), 1);
    assert!(
        blocked
            .into_rules()
            .unwrap_err()
            .contains("iron · needs consent")
    );
    assert!(
        c.preview(&BASE, &input, vec![change("iron", "no")])
            .unwrap()
            .rules
            .is_some()
    );
}

const OPTIONAL: &str = r#"
local input, api = ...
local fields = api.array{{id="permission", label="额外解锁", value=input.payload.enabled and "yes" or "no",
    options=api.array{{value="no",label="不干预"},{value="yes",label="启用"}}}}
return fields, function(values)
    if values.permission == "no" then
        return {inactive=true, selections=api.array()}
    end
    return {selections=api.array{{source="grant",choice="yes",
        enabled_recipes=api.array{input.payload.recipe}}}}
end
"#;

#[test]
fn inactive_contributor_keeps_editable_values_without_changing_the_other_rules() {
    use metatorio_data::profile::materialize;

    let root = tempfile::tempdir().unwrap();
    let a = manifest(root.path(), "iron", PERMIT);
    let b = manifest(root.path(), "copper", OPTIONAL);
    let plugins = Extensions::profiles([&a, &b]).unwrap();
    let raw = br#"{"recipe":{"gear":{"enabled":false},"wire":{"enabled":false}}}"#;
    let base = ProfileSource::new(raw.to_vec());
    let input = doc(vec![provider("iron", "gear"), provider("copper", "wire")])
        .replace(BASE.id(), base.id());
    let preview = plugins
        .preview(&base, &input, vec![change("copper", "no")])
        .unwrap();
    assert_eq!(preview.fields[0].captured, "yes");
    assert_eq!(preview.fields[0].field.value, "no");
    assert_eq!(preview.fields.len(), 2);
    let off = preview.into_rules().unwrap();
    let rules: Profile = serde_json::from_str(&off).unwrap();
    assert_eq!(rules.selections.len(), 1);
    assert_eq!(rules.selections[0].source, "iron/permission");
    let authoring = rules.authoring.unwrap();
    assert_eq!(authoring.values["copper/permission"], "no");
    assert!(authoring.compilers.contains_key("copper"));
    assert!(
        Extensions::profiles([&a])
            .unwrap()
            .preview(&base, &off, vec![])
            .is_err()
    );

    let toggle = |text: &str, value: &str| {
        plugins
            .preview(&base, text, vec![change("copper", value)])
            .unwrap()
            .into_rules()
            .unwrap()
    };
    let on = toggle(&off, "yes");
    assert_eq!(toggle(&on, "no"), off);
    for (rules, enabled) in [(&off, false), (&on, true)] {
        let bytes = materialize(raw, rules).unwrap();
        let dump: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(dump["recipe"]["gear"]["enabled"], true);
        // Inactive keeps the recipe present with its original technology gate.
        assert_eq!(dump["recipe"]["wire"]["enabled"], enabled);
        let saved = serde_json::to_string(&crate::profiles::read_rules(&bytes).unwrap()).unwrap();
        assert_eq!(
            plugins
                .preview(&base, &saved, vec![])
                .unwrap()
                .into_rules()
                .unwrap(),
            *rules
        );
    }
}

#[test]
fn all_inactive_is_editable_but_never_publishable_and_must_be_explicit() {
    let mut provider = provider("iron", "gear");
    provider["payload"]["enabled"] = false.into();
    let input = doc(vec![provider]);
    let plugins = one(OPTIONAL);
    let blocked = plugins.preview(&BASE, &input, vec![]).unwrap();
    assert_eq!(blocked.fields[0].field.value, "no");
    assert!(blocked.into_rules().unwrap_err().contains("未启用"));
    assert!(
        plugins
            .preview(&BASE, &input, vec![change("iron", "yes")])
            .unwrap()
            .into_rules()
            .is_ok()
    );
    for invalid in [
        "notes=api.array{'empty'}",
        "inactive=false",
        "inactive='true'",
        "inactive=true, blocked=api.array{'cannot compile'}",
    ] {
        let script = OPTIONAL.replace("inactive=true", invalid);
        assert!(
            one(&script).preview(&BASE, &input, vec![]).is_err(),
            "{invalid}"
        );
    }
    let invalid = OPTIONAL.replace("return {selections=", "return {inactive=true, selections=");
    assert!(
        one(&invalid)
            .preview(&BASE, &input, vec![change("iron", "yes")])
            .is_err()
    );
}

#[test]
fn invalid_lua_forms_and_ambient_authority_fail_before_compilation() {
    let input = doc(vec![provider("iron", "gear")]);
    for source in [
        "return io.open('no')",
        "return require('file')",
        "return os.execute",
        "return {}, function() return {} end",
        "local _,a=... return a.array{key=3}, function() return {} end",
        "local _,a=... return a.array{[3]=2}, function() return {} end",
        "local _,a=... return a.array(), function() return {},{} end",
        "local _,a=... return a.array(), function() return {selections=a.array()} end",
    ] {
        assert!(
            one(source).preview(&BASE, &input, vec![]).is_err(),
            "{source}"
        );
    }
}

const REFINERY: &str = include_str!("../../../../../example/extensions/refinery-lab/profile.lua");
const CAPTURE: &str = include_str!("../../../../../example/extensions/refinery-lab/capture.json");

#[test]
fn numbers_and_choices_are_typed_bounded_and_replayable_together() {
    let root = tempfile::tempdir().unwrap();
    let plugins = Extensions::profiles([manifest(root.path(), "refinery-lab", REFINERY)]).unwrap();
    let input = CAPTURE.replace("003847031bc6add9", BASE.id());
    let edit = |field: &str, value: &str| Change {
        id: format!("refinery-lab/{field}"),
        value: value.into(),
    };
    let capture = plugins.preview(&BASE, &input, vec![]).unwrap();
    assert_eq!(capture.fields[1].captured, "25");
    assert!(capture.fields[1].search_text().contains('%'));
    let edited = plugins
        .preview(
            &BASE,
            &input,
            vec![
                edit("recipe", "advanced"),
                edit("speed", "-8e1"),
                edit("consumption", "3.75"),
            ],
        )
        .unwrap();
    assert_eq!(edited.fields.len(), 3);
    assert!(matches!(&edited.fields[1].field.kind,FieldKind::Number{unit,..} if unit=="%"));
    assert_eq!(edited.fields[1].field.value, "-80");
    let rules = edited.into_rules().unwrap();
    let value: Value = serde_json::from_str(&rules).unwrap();
    assert_eq!(value["authoring"]["values"]["refinery-lab/speed"], "-80");
    let row = &value["selections"][0];
    assert_eq!(
        row["recipe_substitutions"][0]["to"],
        "advanced-oil-processing"
    );
    assert_eq!(row["enabled_recipes"], json!(["advanced-oil-processing"]));
    assert_eq!(row["machine_base_effects"][0]["speed"], -0.8);
    assert_eq!(row["machine_base_effects"][0]["consumption"], 0.0375);
    assert_eq!(
        plugins
            .preview(&BASE, &rules, Vec::new())
            .unwrap()
            .into_rules()
            .unwrap(),
        rules
    );
    let replay = plugins
        .preview(&BASE, &rules, vec![edit("speed", "100")])
        .unwrap();
    assert_eq!(replay.fields[1].captured, "25");
    assert_eq!(replay.fields[1].field.value, "100");
    assert_eq!(replay.fields[2].field.value, "3.75");
    assert_eq!(replay.fields[0].field.value, "advanced");
    let reset = replay
        .fields
        .iter()
        .map(|row| Change {
            id: row.field.id.clone(),
            value: row.captured.clone(),
        })
        .collect();
    assert_eq!(
        plugins.preview(&BASE, &rules, reset).unwrap().rules,
        capture.rules
    );
    for value in [
        "-80.0001", "101", "1e-400", "NaN", "", "infinity", "-", "25%",
    ] {
        let result = plugins.preview(
            &BASE,
            &rules,
            vec![edit("recipe", "basic"), edit("speed", value)],
        );
        let err = result.unwrap_err();
        assert!(err.contains("speed"), "{value:?}: {err}");
    }
    assert!(
        plugins
            .preview(
                &BASE,
                &rules,
                vec![edit("speed", "10"), edit("speed", "11")]
            )
            .is_err()
    );
    let mut altered = value;
    altered["authoring"]["values"]["refinery-lab/speed"] = json!("-81");
    assert!(
        plugins
            .preview(&BASE, &altered.to_string(), vec![edit("speed", "25")])
            .is_err()
    );
    let invalid = input.replace("\"speed\": 25", "\"speed\": 101");
    assert_ne!(input, invalid);
    assert!(
        plugins
            .preview(&BASE, &invalid, vec![edit("speed", "25")])
            .is_err()
    );
}

fn number_form(spec: &str) -> Compilers {
    one(&format!(
        r#"
        local _,api=...
        return api.array{{{{id="permission",label="Heat", {spec}}}}}, function(values)
          assert(type(values.permission)=="number")
          return {{selections=api.array{{{{source="permit",choice="ok",enabled_recipes=api.array{{"gear"}}}}}}}}
        end
    "#
    ))
}

#[test]
fn numeric_form_rejects_ambiguous_declarations_and_lossy_integer_literals() {
    let input = doc(vec![provider("iron", "gear")]);
    for spec in [
        r#"value=25"#,
        r#"value="25",unit="%" "#,
        r#"value=25,unit="" "#,
        r#"value=25,unit="%",options=api.array{}"#,
        r#"value=25,unit="%",min=30,max=20"#,
        r#"value=25,unit="%",max=1"#,
        r#"value=25,unit="%",min="2" "#,
        r#"value=9007199254740993,unit="x" "#,
        r#"value=25,unit="x",max=9007199254740993"#,
        r#"value="s",min=10,options=api.array{{label="s",value="s"}}"#,
    ] {
        assert!(
            number_form(spec).preview(&BASE, &input, vec![]).is_err(),
            "{spec}"
        );
    }
    let err = number_form(r#"value=25,unit="%",maximum=100"#)
        .preview(&BASE, &input, Vec::new())
        .unwrap_err();
    assert!(
        err.contains("iron/permission") && err.contains("maximum"),
        "{err}"
    );
    let compiler = number_form(r#"value=1,unit="x" "#);
    for token in ["9007199254740993", "-9223372036854775809"] {
        assert!(
            compiler
                .preview(&BASE, &input, vec![change("iron", token)])
                .is_err(),
            "{token}"
        );
    }
    for token in [
        "-0",
        "9007199254740994",
        "-9223372036854775808",
        "1e20",
        "1.25e-12",
    ] {
        let view = compiler
            .preview(&BASE, &input, vec![change("iron", token)])
            .unwrap();
        let text = &view.fields[0].field.value;
        assert_eq!(
            text.parse::<f64>().unwrap().to_bits(),
            token.parse::<f64>().unwrap().to_bits()
        );
        let rules = view.into_rules().unwrap();
        assert_eq!(
            compiler
                .preview(&BASE, &rules, vec![])
                .unwrap()
                .into_rules()
                .unwrap(),
            rules
        );
    }
}

#[test]
fn lookup_reads_the_same_immutable_grants_in_forms_edits_and_replay() {
    let source = ProfileSource::new(
        serde_json::to_vec(&json!({
            "item":{"gear":{}},
            "recipe":{"gear":{"enabled":false},"wire":{}},
            "technology":{
                "z":{"hidden":true, "effects":[{"type":"unlock-recipe","recipe":"gear"}]},
                "a":{"enabled":false, "effects":[{"type":"unlock-recipe","recipe":"gear"},
                         {"type":"unlock-recipe","recipe":"gear"}]}
            },
            "assembling-machine":{"mill":{"fixed_recipe":"gear"}}
        }))
        .unwrap(),
    );
    let input = doc(vec![provider("iron", "gear")]).replace(BASE.id(), source.id());
    let script = r#"
local input, api = ...
assert(api.lookup("recipe", "missing") == api.null)
local old = api.lookup("recipe", input.payload.recipe)
assert(not old.enabled and #old.fixed_machines == 1 and old.fixed_machines[1] == "mill")
local tech = old.technologies
assert(api.kind(tech) == "array" and #tech == 2)
assert(tech[1].name == "a" and not tech[1].enabled and not tech[1].hidden)
assert(tech[2].name == "z" and tech[2].enabled and tech[2].hidden)
tech[1].name = "changed"
old.fixed_machines[1] = "changed"
local wire = api.lookup("recipe", "wire")
assert(wire.enabled and api.kind(wire.technologies) == "array" and #wire.technologies == 0)
local fields = api.array{{id="permission",label="allow",value="no",
    options=api.array{{value="no",label="no"},{value="yes",label="yes"}}}}
return fields, function(values)
    local original = api.lookup("recipe", input.payload.recipe)
    assert(original.technologies[1].name == "a" and original.fixed_machines[1] == "mill")
    local effect = values.permission == "yes" and "enabled_recipes" or "disabled_recipes"
    return {selections=api.array{{source="toggle", choice=values.permission, [effect]=api.array{"gear"}}}}
end
"#;
    let c = one(script);
    let initial = c
        .preview(&source, &input, vec![])
        .unwrap()
        .into_rules()
        .unwrap();
    let mut reads = 0;
    let updated = c
        .preview_with(source.id(), &initial, vec![change("iron", "yes")], || {
            reads += 1;
            source.store()
        })
        .unwrap()
        .into_rules()
        .unwrap();
    assert_eq!(reads, 1, "verify and compile must share one catalog");
    assert_ne!(initial, updated);
    assert_eq!(
        initial,
        c.preview(&source, &updated, vec![change("iron", "no")])
            .unwrap()
            .into_rules()
            .unwrap()
    );
    let frozen =
        ProfileSource::new(metatorio_data::profile::materialize(source.bytes(), &updated).unwrap());
    let error = c
        .preview(&frozen, &input.replace(source.id(), frozen.id()), vec![])
        .unwrap_err();
    assert!(error.contains("原始游戏数据"), "{error}");
}

#[test]
fn scripts_load_a_base_only_on_demand_and_reject_unknown_lookup_tables() {
    let input = doc(vec![provider("iron", "gear")]);
    one(PERMIT)
        .preview_with(BASE.id(), &input, vec![], || panic!("unexpected load"))
        .unwrap();
    for bad in [
        "'other','gear'",
        "'recipe'",
        "'recipe',1",
        "'recipe',''",
        "'recipe','gear','extra'",
    ] {
        let source = format!("local _,api=...; api.lookup({bad})\n{PERMIT}");
        let problem = one(&source).preview(&BASE, &input, vec![]).unwrap_err();
        assert!(
            problem.contains("lookup") || problem.contains("查询") || problem.contains("字符串"),
            "{problem}"
        );
    }
}
