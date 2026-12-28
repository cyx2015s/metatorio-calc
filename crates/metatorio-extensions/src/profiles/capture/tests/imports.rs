use super::*;

fn linked(root: &Path, id: &str, code: &str, reads: &[&str]) -> PathBuf {
    let path = manifest(root, id, code);
    let mut spec: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    spec["reads"] = json!(reads);
    fs::write(&path, spec.to_string()).unwrap();
    path
}

#[test]
fn gear_power_follows_the_validated_permission_in_edits_and_frozen_replay() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions");
    let permit = examples.join("recipe-permit/profile.json");
    let power = examples.join("permit-power/profile.json");
    let plugins = Extensions::profiles([&power, &permit]).unwrap();
    let raw = br#"{
        "recipe":{"iron-gear-wheel":{"enabled":false},"copper-cable":{"enabled":false}},
        "assembling-machine":{"assembling-machine-2":{
            "crafting_speed":1,"energy_usage":"4W",
            "effect_receiver":{"base_effect":{"speed":0.1,"consumption":0.125}}}}
    }"#;
    let base = ProfileSource::new(raw.to_vec());
    let input = fs::read_to_string(examples.join("permit-power/capture.json"))
        .unwrap()
        .replace("003847031bc6add9", base.id());
    let preview = plugins
        .preview_with(base.id(), &input, vec![], || {
            panic!("choice must not load prototypes")
        })
        .unwrap();
    // Even though both the install and capture start with the dependent
    // provider (also lexically first), the permission is resolved first.
    assert_eq!(preview.fields[0].field.id, "metatorio-permit/permission");
    assert_eq!(
        preview.fields[1].field.id,
        "metatorio-gear-power/consumption"
    );
    let on = preview.into_rules().unwrap();
    let mut reversed: Value = serde_json::from_str(&input).unwrap();
    reversed["providers"].as_array_mut().unwrap().reverse();
    assert_eq!(
        on,
        Extensions::profiles([&permit, &power])
            .unwrap()
            .preview(&base, &reversed.to_string(), vec![])
            .unwrap()
            .into_rules()
            .unwrap()
    );

    let edit = |rules: &str, changes| {
        plugins
            .preview(&base, rules, changes)
            .unwrap()
            .into_rules()
            .unwrap()
    };
    // The permission is the contract. The reader does not depend on the
    // original provider's payload or assume it names a specific recipe.
    let alternate = edit(&input.replace("iron-gear-wheel", "copper-cable"), vec![]);
    let alternate: Value =
        serde_json::from_slice(&metatorio_data::profile::materialize(raw, &alternate).unwrap())
            .unwrap();
    assert_eq!(alternate["recipe"]["copper-cable"]["enabled"], true);
    assert_eq!(alternate["recipe"]["iron-gear-wheel"]["enabled"], false);
    assert_eq!(
        alternate["assembling-machine"]["assembling-machine-2"]["effect_receiver"]["base_effect"]["consumption"],
        0.25
    );
    let off = edit(
        &on,
        vec![
            change("metatorio-permit", "no"),
            Change {
                id: "metatorio-gear-power/consumption".into(),
                value: "40".into(),
            },
        ],
    );
    assert_eq!(edit(&off, vec![]), off);
    let again = edit(&off, vec![change("metatorio-permit", "yes")]);
    assert_eq!(edit(&again, vec![change("metatorio-permit", "no")]), off);
    drop(plugins);
    // Frozen rules must be usable without any Lua installation.
    for (rules, consumption, enabled) in [(on, 0.25, true), (off, 0.125, false), (again, 0.4, true)]
    {
        let bytes = metatorio_data::profile::materialize(raw, &rules).unwrap();
        let dump: Value = serde_json::from_slice(&bytes).unwrap();
        let effect =
            &dump["assembling-machine"]["assembling-machine-2"]["effect_receiver"]["base_effect"];
        assert_eq!(effect["speed"], 0.1);
        assert_eq!(effect["consumption"], consumption);
        let recipe = &dump["recipe"]["iron-gear-wheel"];
        if enabled {
            assert_eq!(recipe["enabled"], true);
        } else {
            assert!(recipe.is_null());
        }
    }
}

#[test]
fn install_rejects_missing_duplicate_malformed_and_cyclic_reads() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let b = manifest(dir, "b", PERMIT);
    for keys in [
        vec!["missing/x"],
        vec!["a/x"],
        vec!["b"],
        vec!["b/"],
        vec!["b/ x"],
        vec!["b/x=y"],
        vec!["b/x", "b/x"],
    ] {
        let a = linked(dir, "a", PERMIT, &keys);
        assert!(Extensions::profiles([&b, &a]).is_err(), "{keys:?}");
    }
    let a = linked(dir, "a", PERMIT, &["b/permission"]);
    let b = linked(dir, "b", PERMIT, &["a/permission"]);
    let err = Extensions::profiles([&a, &b]).err().unwrap();
    assert!(err.contains("成环"), "{err}");
    assert!(metatorio_lua::form::Program::load(&a, "factorio-profile").is_err());
}

#[test]
fn only_declared_validated_scalars_cross_the_boundary_during_compilation() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let source = manifest(
        dir,
        "z",
        r#"
        local _, api = ...
        return api.array{
            {id="rate/1",label="rate",unit="%",value=4,min=0,max=6},
            {id="mode",label="mode",value="a",options=api.array{{value="a",label="A"}}}
        }, function(values)
            values["rate/1"] = -1
            return {inactive=true,selections=api.array{}}
        end
    "#,
    );
    let middle = linked(
        dir,
        "middle",
        r#"
        local _, api = ...
        return api.array{{id="flag",label="flag",value=1,unit="x"}}, function()
            assert(api.lookup("choice","z/rate/1")==5.5)
            assert(api.lookup("choice","z/mode")=="a")
            return {inactive=true,selections=api.array{}}
        end
    "#,
        &["z/rate/1", "z/mode"],
    );
    let code = r#"
        local _, api = ...
        return api.array{}, function()
            assert(api.lookup("choice","middle/flag")==1)
            return {selections=api.array{{
                source="allow",choice="on",enabled_recipes=api.array{"gear"}
            }}}
        end
    "#;
    let reader = linked(dir, "a", code, &["middle/flag"]);
    let registry = || Extensions::profiles([&reader, &middle, &source]).unwrap();
    let data = doc(vec![
        provider("z", "gear"),
        provider("a", "gear"),
        provider("middle", "gear"),
    ]);
    let edit = |rate: &str| {
        vec![Change {
            id: "z/rate/1".into(),
            value: rate.into(),
        }]
    };
    let rules = registry()
        .preview(&BASE, &data, edit("5.5"))
        .unwrap()
        .into_rules()
        .unwrap();
    let err = registry().preview(&BASE, &rules, edit("7")).unwrap_err();
    assert!(err.contains("z/rate/1"), "{err}");
    assert_eq!(
        registry()
            .preview(&BASE, &rules, vec![])
            .unwrap()
            .into_rules()
            .unwrap(),
        rules
    );

    // The field is already in memory for "middle", not transitively authorized for "a".
    linked(
        dir,
        "a",
        &code.replace("middle/flag", "z/rate/1"),
        &["middle/flag"],
    );
    let err = registry().preview(&BASE, &data, edit("5.5")).unwrap_err();
    assert!(err.contains("未在 reads"), "{err}");
    linked(
        dir,
        "a",
        r#"
        local _, api = ...
        api.lookup("choice","middle/flag")
        return api.array{}, function() return {inactive=true,selections=api.array{}} end
    "#,
        &["middle/flag"],
    );
    let err = registry().preview(&BASE, &data, edit("5.5")).unwrap_err();
    assert!(err.contains("编译阶段"), "{err}");

    // Granting a new read changes the manifest revision even with identical Lua.
    linked(dir, "a", code, &["middle/flag", "z/rate/1"]);
    assert!(registry().preview(&BASE, &data, edit("5.5")).is_ok());
    let err = registry().preview(&BASE, &rules, vec![]).unwrap_err();
    assert!(err.contains("版本已改变"), "{err}");
}

#[test]
fn dependencies_are_required_even_on_unread_branches_and_never_override_conflicts() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let upstream = manifest(dir, "z", PERMIT);
    let dependent = linked(dir, "a", PERMIT, &["z/permission"]);
    let plugins = Extensions::profiles([&dependent, &upstream]).unwrap();
    // Installing a compatibility extension does not change existing captures
    // or force an old file to opt into it when reopened.
    let old = Extensions::profiles([&upstream])
        .unwrap()
        .preview(&BASE, &doc(vec![provider("z", "gear")]), vec![])
        .unwrap()
        .into_rules()
        .unwrap();
    assert_eq!(
        plugins
            .preview(&BASE, &old, vec![])
            .unwrap()
            .into_rules()
            .unwrap(),
        old
    );
    let data = doc(vec![provider("a", "gear")]);
    let err = plugins.preview(&BASE, &data, vec![]).unwrap_err();
    assert!(err.contains("z/permission"), "{err}");
    let both = doc(vec![provider("a", "gear"), provider("z", "gear")]);
    let err = plugins
        .preview(&BASE, &both, vec![change("a", "no")])
        .unwrap_err();
    assert!(err.contains("gear") && err.contains("同时"), "{err}");
    let missing = linked(dir, "a", PERMIT, &["z/wrong"]);
    let err = Extensions::profiles([missing, upstream])
        .unwrap()
        .preview(&BASE, &both, vec![])
        .unwrap_err();
    assert!(err.contains("z/wrong"), "{err}");
}

#[test]
fn scoped_keys_do_not_alias_and_a_blocked_source_still_prevents_export() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let source = r#"
        local _, api = ...
        return api.array{
            {id="@first/old",label="upstream",value="",options=api.array{{value="",label="None"}}},
            {id="limit",label="limit",value=0,unit="W"}
        }, function(v)
            if v.limit==0 then return {blocked=api.array{"zero"},selections=api.array{}} end
            return {inactive=true,selections=api.array{}}
        end
    "#;
    let z = manifest(dir, "z", source);
    let a = linked(
        dir,
        "a",
        r#"
        local input, api = ...
        return api.array{{id="@first/old",label="own",value=3,unit="s"}}, function(v)
            assert(input.payload.recipe=="wire" and v["@first/old"]==3)
            assert(api.lookup("choice","z/@first/old")=="")
            local limit=api.lookup("choice","z/limit")
            assert(limit==0 or limit==1)
            return {selections=api.array{{
                source="linked",choice="on",enabled_recipes=api.array{"wire"}
            }}}
        end
    "#,
        &["z/@first/old", "z/limit"],
    );
    let data = doc(vec![provider("z", "gear"), provider("a", "wire")]);
    let all = || Extensions::profiles([&a, &z]).unwrap();
    let blocked = all().preview(&BASE, &data, vec![]).unwrap();
    assert_eq!(blocked.blocked, ["z · zero"]);
    assert!(blocked.rules.is_none());
    let edits = || {
        vec![Change {
            id: "z/limit".into(),
            value: "1".into(),
        }]
    };
    let rules = all()
        .preview(&BASE, &data, edits())
        .unwrap()
        .into_rules()
        .unwrap();
    let saved: Profile = serde_json::from_str(&rules).unwrap();
    let values = saved.authoring.unwrap().values;
    assert_eq!(values["z/@first/old"], "");
    assert_eq!(values["a/@first/old"], "3");
    // A submitted edit must not disguise a missing captured value.
    manifest(dir, "z", &source.replace("value=0,", ""));
    let err = all().preview(&BASE, &data, edits()).unwrap_err();
    assert!(err.contains("z/limit") && err.contains("value"), "{err}");
}
