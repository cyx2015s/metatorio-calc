//! 供目录检索使用的 Factorio 富文本纯文本投影。
//! 绝不改写原型 ID 或本地化原文，并通过共享测试样例与前端保持解析一致。

use std::collections::HashMap;

/// 按 kind 查询本地化名。
///
/// 目录索引里的 `kind` 是**界面归类**（`machine` / `module` / `resource` / `planet` …），
/// 而 locale 的 section 用的是**游戏的类型名**，两者不总一致，所以要映射：
/// - `planet` → `space-location`（星球原型的汉化就存在 `space-location-name.*` 里，
///   实测 locale.json 里只有 `space-location/nauvis`，**没有** `planet/…`）；
/// - 其余没有映射的 kind（`machine`/`module`/`resource`/`beacon`/…）按归类回退到
///   `entity` / `item` / `recipe` / `fluid` / `technology`。
///
/// 都查不到时返回空串（调用方自己决定显示原 id）。
pub fn localized_name(map: &HashMap<String, String>, kind: &str, name: &str) -> String {
    let section = match kind {
        "planet" => "space-location",
        other => other,
    };
    let direct = format!("{section}/{name}");
    if let Some(label) = map.get(&direct) {
        return label.clone();
    }
    for fallback in [
        "entity",
        "item",
        "recipe",
        "fluid",
        "technology",
        "space-location",
    ] {
        let key = format!("{fallback}/{name}");
        if let Some(label) = map.get(&key) {
            return label.clone();
        }
    }
    String::new()
}

pub fn plain_text(source: &str) -> String {
    plain_text_with(source, |_, _| None)
}

pub fn plain_text_with(
    source: &str,
    mut resolve: impl FnMut(&str, &str) -> Option<String>,
) -> String {
    let mut result = String::with_capacity(source.len());
    let mut cursor = 0;
    while let Some(offset) = source[cursor..].find('[') {
        let start = cursor + offset;
        let Some(offset) = source[start + 1..].find(']') else {
            break;
        };
        let end = start + 1 + offset;
        let body = &source[start + 1..end];
        if let Some(nested) = body.rfind('[') {
            result.push_str(&source[cursor..start + 1 + nested]);
            cursor = start + 1 + nested;
            continue;
        }
        result.push_str(&source[cursor..start]);
        let (tag, value) = body.split_once('=').unwrap_or((body, ""));
        let valid_name = |name: &str| {
            !name.is_empty()
                && name.len() <= 1024
                && name != "."
                && name != ".."
                && !name
                    .chars()
                    .any(|ch| ch.is_whitespace() || matches!(ch, ',' | '[' | ']' | '/' | '\\'))
        };
        let reference = matches!(
            tag,
            "item"
                | "entity"
                | "technology"
                | "recipe"
                | "item-group"
                | "fluid"
                | "tile"
                | "virtual-signal"
                | "achievement"
                | "quality"
                | "planet"
                | "space-location"
                | "shortcut"
        );
        if body.contains(['\n', '\r']) {
            result.push_str(&source[start..=end]);
        } else if matches!(body, "/color" | ".color" | "/font" | ".font")
            || (matches!(tag, "color" | "font") && body.contains('='))
        {
            // 样式标签元数据不得拆断搜索词，也不应自身参与检索。
        } else if reference && body.contains('=') {
            let mut parts = value.split(',');
            let name = parts.next().unwrap_or_default();
            let quality = if matches!(
                tag,
                "item" | "entity" | "recipe" | "fluid" | "virtual-signal"
            ) {
                parts.find_map(|part| part.strip_prefix("quality="))
            } else {
                None
            };
            if valid_name(name) && quality.is_none_or(|q| q.is_empty() || valid_name(q)) {
                result.push(' ');
                result.push_str(&resolve(tag, name).unwrap_or_else(|| name.into()));
                if let Some(quality) = quality.filter(|q| !q.is_empty() && *q != "normal") {
                    result.push_str(" (");
                    result.push_str(&resolve("quality", quality).unwrap_or_else(|| quality.into()));
                    result.push(')');
                }
                result.push(' ');
            } else {
                result.push_str(&source[start..=end]);
            }
        } else if tag == "img" && body.contains('=') {
            if let Some((kind, name)) = value.split_once(['/', '.'])
                && matches!(
                    kind,
                    "item"
                        | "entity"
                        | "technology"
                        | "recipe"
                        | "item-group"
                        | "fluid"
                        | "tile"
                        | "virtual-signal"
                        | "achievement"
                        | "quality"
                        | "planet"
                        | "space-location"
                        | "shortcut"
                        | "equipment"
                        | "ammo-category"
                        | "decorative"
                        | "space-connection"
                        | "surface"
                        | "airborne-pollutant"
                        | "asteroid-chunk"
                        | "utility"
                )
                && valid_name(name)
            {
                result.push(' ');
                result.push_str(&resolve(kind, name).unwrap_or_else(|| name.into()));
                result.push(' ');
            } else {
                result.push_str(value);
            }
        } else if tag == "tooltip" && value.contains(',') {
            result.push_str(value.rsplit_once(',').unwrap().0);
        } else if tag == "gps" && body.contains('=') {
            result.push_str("GPS ");
            result.push_str(value);
        } else if matches!(
            tag,
            "train" | "train-stop" | "space-platform" | "armor" | "tip"
        ) && body.contains('=')
        {
            result.push_str(tag);
            result.push_str(": ");
            result.push_str(value);
        } else if tag == "special-item" && body.contains('=') {
            result.push_str("Blueprint");
        } else if body == "space-age" {
            result.push_str("Space Age");
        } else {
            result.push_str(&source[start..=end]);
        }
        cursor = end + 1;
    }
    result.push_str(&source[cursor..]);
    result
}

/// 匹配用的归一化：小写 + 去掉分隔符（连字符/下划线/空白，含全角与 Unicode 破折号）。
///
/// 名字里的分隔符几乎不可预测——同一个原型会被写成 `processing-unit`、
/// `processing_unit`、`processing unit`，中文 mod 名里也常夹空格。因此**只对
/// 比较用的字符串**去掉这些字符；返回给调用方的 `name` / `localized_name`
/// 仍是原型原名（要拿它去 dispatch）。
pub fn normalize_for_match(value: &str) -> String {
    if value.contains('[') {
        normalized_chars(&plain_text(value)).collect()
    } else {
        normalized_chars(value).collect()
    }
}

fn normalized_chars(value: &str) -> impl Iterator<Item = char> + '_ {
    value
        .chars()
        .map(|ch| {
            if ('\u{ff01}'..='\u{ff5e}').contains(&ch) {
                char::from_u32(ch as u32 - 0xfee0).unwrap()
            } else {
                ch
            }
        })
        .flat_map(char::to_lowercase)
        .filter(|ch| !is_separator(*ch))
}

/// Search plain labels and opaque identifiers. Normalize the query once.
/// Keep the common case (including already-normalized misses) allocation-free.
/// Rich text needs its icon references resolved by the caller first.
pub fn plain_contains(value: &str, normalized: &str) -> bool {
    if value.contains(normalized) {
        return true;
    }
    if value.is_ascii() {
        if !normalized.is_ascii()
            || !value
                .bytes()
                .any(|b| b.is_ascii_uppercase() || is_separator(char::from(b)))
        {
            return false;
        }
    } else if normalized_chars(value).eq(value.chars()) {
        return false;
    }
    normalized_chars(value)
        .collect::<String>()
        .contains(normalized)
}

fn is_separator(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '-' | '_' | '\u{2010}'
                ..='\u{2015}' // 各种 Unicode 连字符/破折号
                | '\u{2212}'               // 减号
                | '\u{ff0d}'               // 全角连字符
                | '\u{ff3f}' // 全角下划线
                | '\u{00ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}'
        )
}

#[cfg(test)]
mod tests {
    #[test]
    fn shared_frontend_backend_cases() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/rich-text.json")).unwrap();
        for case in cases.as_array().unwrap() {
            let source = case["source"].as_str().unwrap();
            assert_eq!(
                super::plain_text(source),
                case["plain"].as_str().unwrap(),
                "{source}"
            );
            if let Some(normalized) = case["normalized"].as_str() {
                assert_eq!(super::normalize_for_match(source), normalized, "{source}");
            }
        }
    }
}
