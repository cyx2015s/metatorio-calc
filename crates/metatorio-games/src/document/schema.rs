//! Expose a named string enum to clients that display flat scalar fields.
//! Keep the original reference and definition intact. The local constraints
//! are redundant under draft 2020-12, including when the same definition is
//! used inside a more complex input.
use serde_json::{Value, json};
use std::collections::HashSet;

fn only(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|obj| obj.keys().all(|k| keys.contains(&k.as_str())))
}

pub(super) fn expose_string_choices(schema: &mut Value) {
    if schema["type"] != "object"
        || !only(
            schema,
            &[
                "$schema",
                "$id",
                "$defs",
                "title",
                "description",
                "default",
                "examples",
                "type",
                "properties",
                "required",
                "additionalProperties",
            ],
        )
    {
        return;
    }
    let (Some(defs), Some(fields)) = (
        schema["$defs"].as_object(),
        schema["properties"].as_object(),
    ) else {
        return;
    };
    let mut updates = Vec::new();
    for (name, field) in fields {
        if field["type"] == "object"
            && field["additionalProperties"] == false
            && field.get("$id").is_none()
            && field.get("$defs").is_none()
        {
            if let Some(properties) = field.get("properties").and_then(Value::as_object) {
                for (key, options) in string_choices(defs, properties) {
                    updates.push((Some(name.clone()), key, options));
                }
            }
        }
    }
    updates.extend(string_choices(defs, fields).map(|(key, options)| (None, key, options)));
    for (parent, name, options) in updates {
        let props = &mut schema["properties"];
        let target = match parent {
            Some(key) => &mut props[key]["properties"],
            None => props,
        };
        target[&name]["type"] = json!("string");
        target[&name]["oneOf"] = Value::Array(options);
    }
}
fn string_choices<'a>(
    defs: &'a serde_json::Map<String, Value>,
    fields: &'a serde_json::Map<String, Value>,
) -> impl Iterator<Item = (String, Vec<Value>)> + 'a {
    fields.iter().filter_map(move |(name, field)| {
        if !only(
            field,
            &["$ref", "description", "title", "default", "examples"],
        ) {
            return None;
        }
        let id = field["$ref"].as_str()?.strip_prefix("#/$defs/")?;
        // Do not reinterpret escaped JSON pointers, URLs or nested references.
        if id.contains(['/', '~', '%', '#']) {
            return None;
        }
        let options = choices(defs.get(id)?)?;
        Some((name.clone(), options))
    })
}

// Schemars may group plain variants in one enum and emit annotated
// siblings as const. A repeated value does not mean the same thing in
// oneOf as it does in a menu: two matching branches would reject it.
fn choices(rule: &Value) -> Option<Vec<Value>> {
    let groups = if let Some(variants) = rule.get("oneOf") {
        if !only(rule, &["oneOf", "title", "description", "type"])
            || rule.get("type").is_some_and(|t| t != "string")
        {
            return None;
        }
        variants.as_array()?.as_slice()
    } else {
        std::slice::from_ref(rule)
    };
    let mut used = HashSet::new();
    let mut options = Vec::new();
    for group in groups {
        if !only(group, &["type", "enum", "const", "title", "description"])
            || group.get("type").is_some_and(|t| t != "string")
        {
            return None;
        }
        let values = match (group.get("enum"), group.get("const")) {
            (Some(Value::Array(values)), None) if !values.is_empty() => values.as_slice(),
            (None, Some(value)) => std::slice::from_ref(value),
            _ => return None,
        };
        for value in values {
            if !used.insert(value.as_str()?) {
                return None;
            }
            let mut option = json!({"const": value});
            if values.len() == 1
                && let Some(title) = group.get("title")
            {
                option["title"] = title.clone();
            }
            options.push(option);
        }
    }
    (!options.is_empty()).then_some(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_definitions_keep_their_original_constraints_and_metadata() {
        let mut source = json!({
            "type":"object",
            "$defs":{
                "Mode":{"oneOf":[{"enum":["slow","fast"],"type":"string"},{"const":"auto","title":"自动"}]},
                "Unit":{"type":"string","enum":["kg","s"]}
            },
            "properties":{
                "mode":{"$ref":"#/$defs/Mode","default":"auto"},
                "unit":{"$ref":"#/$defs/Unit"},
                "history":{"type":"array","items":{"$ref":"#/$defs/Mode"}}
            }
        });
        let before = source.clone();
        expose_string_choices(&mut source);
        assert_eq!(source["$defs"], before["$defs"]);
        let fields = &source["properties"];
        assert_eq!(fields["history"], before["properties"]["history"]);
        assert_eq!(fields["mode"]["default"], "auto");
        assert_eq!(fields["mode"]["$ref"], "#/$defs/Mode");
        assert_eq!(fields["mode"]["type"], "string");
        assert_eq!(
            fields["mode"]["oneOf"],
            json!([{"const":"slow"},{"const":"fast"},{"const":"auto","title":"自动"}])
        );
        assert_eq!(
            fields["unit"]["oneOf"],
            json!([{"const":"kg"},{"const":"s"}])
        );
    }

    #[test]
    fn ambiguous_or_restricted_schemas_are_left_alone() {
        let mut source = json!({
            "type":"object",
            "$defs":{
                "Shared":{"oneOf":[{"enum":["x","y"]},{"const":"x"}]},
                "Mixed":{"enum":["1",1]},
                "Recursive":{"$ref":"#/$defs/Recursive"},
                "Restricted":{"enum":["a","b"],"pattern":"a"},
                "Valid":{"enum":["a","b"]}
            },
            "properties":{
                "a":{"$ref":"#/$defs/Shared"},
                "b":{"$ref":"#/$defs/Mixed"},
                "c":{"$ref":"#/$defs/Recursive"},
                "d":{"$ref":"#/$defs/Restricted"},
                "e":{"$ref":"#/$defs/Valid","not":{"const":"a"}},
                "f":{"$ref":"#/other/Valid"}
            }
        });
        let original = source.clone();
        expose_string_choices(&mut source);
        assert_eq!(source, original);
    }
}
