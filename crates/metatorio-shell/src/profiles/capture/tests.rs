//! Plugin boundaries, including protocol and replay failures, with tiny
//! modules independent of the large game-data regression.
use super::*;
use crate::extensions::Extensions;
use std::{fs, path::PathBuf};

const BASE: &str = "aabbccddeeff0011";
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
    json!({"version":1,"base_context":BASE,"save":"s","revision":"tick 1","force":"player",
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
        .preview(BASE, &input, vec![change("iron", "no")])
        .unwrap();
    assert_eq!(view.fields[0].field.id, "copper/permission");
    assert_eq!(view.fields[1].captured, "yes");
    let text = view.into_rules().unwrap();
    assert_eq!(
        text,
        Extensions::profiles([&b, &a])
            .unwrap()
            .preview(BASE, &reversed, vec![change("iron", "no")])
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
            .preview(BASE, &text, vec![])
            .unwrap()
            .into_rules()
            .unwrap()
    );
    let replay = plugins
        .preview(BASE, &text, vec![change("copper", "no")])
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
            .preview(BASE, &input, vec![])
            .is_err()
    );
    let collision = doc(vec![provider("iron", "gear"), provider("copper", "gear")]);
    assert!(plugins.preview(BASE, &collision, vec![]).is_err());
}

#[test]
fn replay_checks_both_the_installed_program_and_the_entire_old_projection_before_editing() {
    let plugin = one(PERMIT);
    let input = doc(vec![provider("iron", "gear")]);
    let text = plugin
        .preview(BASE, &input, vec![])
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
            .preview(BASE, &corrupt.to_string(), edits.clone())
            .unwrap_err();
        assert!(error.contains("重新编译"), "{error}");
        let error = plugin.preview(BASE, &restamped, edits.clone()).unwrap_err();
        assert!(error.contains("重新编译与已保存"), "{error}");
        let revised = one(&format!("-- newer compiler\n{PERMIT}"));
        assert!(
            revised
                .preview(BASE, &text, edits)
                .unwrap_err()
                .contains("版本")
        );
    }
    let after = plugin
        .preview(BASE, &text, vec![change("iron", "no")])
        .unwrap()
        .into_rules()
        .unwrap();
    let back = plugin
        .preview(BASE, &after, vec![change("iron", "yes")])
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
        assert!(c.preview(BASE, s, vec![]).is_err());
    }
    assert!(c.preview("ffffffffffffffff", &input, vec![]).is_err());
    for edits in [
        vec![change("iron", "unknown")],
        vec![change("other", "no")],
        vec![change("iron", "no"), change("iron", "yes")],
    ] {
        assert!(c.preview(BASE, &input, edits).is_err());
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
    let blocked = c.preview(BASE, &input, vec![]).unwrap();
    assert_eq!(blocked.fields.len(), 1);
    assert!(
        blocked
            .into_rules()
            .unwrap_err()
            .contains("iron · needs consent")
    );
    assert!(
        c.preview(BASE, &input, vec![change("iron", "no")])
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
    use metatorio_data::profile::{context_id, materialize};

    let root = tempfile::tempdir().unwrap();
    let a = manifest(root.path(), "iron", PERMIT);
    let b = manifest(root.path(), "copper", OPTIONAL);
    let plugins = Extensions::profiles([&a, &b]).unwrap();
    let raw = br#"{"recipe":{"gear":{"enabled":false},"wire":{"enabled":false}}}"#;
    let base = context_id(raw);
    let input =
        doc(vec![provider("iron", "gear"), provider("copper", "wire")]).replace(BASE, &base);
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
    let blocked = plugins.preview(BASE, &input, vec![]).unwrap();
    assert_eq!(blocked.fields[0].field.value, "no");
    assert!(blocked.into_rules().unwrap_err().contains("未启用"));
    assert!(
        plugins
            .preview(BASE, &input, vec![change("iron", "yes")])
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
            one(&script).preview(BASE, &input, vec![]).is_err(),
            "{invalid}"
        );
    }
    let invalid = OPTIONAL.replace("return {selections=", "return {inactive=true, selections=");
    assert!(
        one(&invalid)
            .preview(BASE, &input, vec![change("iron", "yes")])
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
            one(source).preview(BASE, &input, vec![]).is_err(),
            "{source}"
        );
    }
}
