//! A convenience form for the named inputs declared by a game. Complex
//! fields keep their JSON syntax. The game still validates the exact text.
use egui::{Button, ComboBox, Label, ScrollArea, TextEdit, Ui};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashSet;

#[cfg(test)]
mod tests;

pub(super) struct Arguments {
    fields: Vec<Field>,
    raw: String,
    raw_mode: bool,
    generation: u64,
}

impl Default for Arguments {
    fn default() -> Self {
        Self {
            fields: Vec::new(),
            raw: "{}".into(),
            raw_mode: true,
            generation: 0,
        }
    }
}

impl Arguments {
    pub(super) fn new(schema: &Value) -> Self {
        let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
            return Self::default();
        };
        if schema["type"] != "object"
            || properties.is_empty()
            || ["oneOf", "anyOf", "allOf", "$ref", "patternProperties"]
                .iter()
                .any(|k| schema.get(*k).is_some())
        {
            return Self::default();
        }
        let mut required = HashSet::new();
        if let Some(names) = schema.get("required") {
            let Some(names) = names.as_array() else {
                return Self::default();
            };
            for name in names {
                let Some(key) = name.as_str().filter(|k| properties.contains_key(*k)) else {
                    return Self::default();
                };
                required.insert(key);
            }
        }
        let fields = properties
            .iter()
            .map(|(key, rule)| Field::new(key, rule, required.contains(key.as_str())))
            .collect();
        Self {
            fields,
            raw_mode: false,
            ..Self::default()
        }
    }

    pub(super) fn is_form(&self) -> bool {
        !self.raw_mode
    }

    pub(super) fn dirty(&self) -> bool {
        if self.raw_mode {
            self.raw != "{}"
        } else {
            self.fields.iter().any(Field::changed)
        }
    }

    pub(super) fn reset(&mut self) {
        self.generation += 1;
        self.raw = "{}".into();
        for field in &mut self.fields {
            field.reset();
        }
    }

    pub(super) fn text(&self) -> Result<String, String> {
        if self.raw_mode {
            return Ok(self.raw.clone());
        }
        let mut input = String::from("{");
        for field in &self.fields {
            if !field.required && !field.changed() {
                continue;
            }
            if input.len() > 1 {
                input.push(',');
            }
            input.push_str(&serde_json::to_string(&field.key).unwrap());
            input.push(':');
            match &field.value {
                Entry::Unset => return Err(format!("请填写 {}", field.label)),
                Entry::Null => input.push_str("null"),
                Entry::Text(s) if field.string => {
                    input.push_str(&serde_json::to_string(s).unwrap())
                }
                Entry::Text(s) => {
                    // Check one complete token, but don't round-trip it through
                    // a float or object map. In particular preserve duplicate
                    // keys for the SDK's rejection and all integer digits.
                    serde_json::from_str::<Value>(s)
                        .map_err(|e| format!("{} 需要完整的 JSON 值，{e}", field.label))?;
                    input.push_str(s);
                }
            }
        }
        input.push('}');
        Ok(input)
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        id: impl std::hash::Hash,
        title: &str,
        reset: &str,
    ) -> bool {
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.strong(title);
            if !self.fields.is_empty() {
                let button = if self.raw_mode {
                    "使用表单"
                } else {
                    "使用完整 JSON"
                };
                if ui
                    .add_enabled(!self.dirty(), Button::new(button))
                    .on_disabled_hover_text("请先还原或放弃当前输入")
                    .clicked()
                {
                    self.raw_mode = !self.raw_mode;
                    self.generation += 1;
                    changed = true;
                }
            } else {
                ui.weak("请填写完整 JSON");
            }
            if self.dirty() && ui.small_button(reset).clicked() {
                self.reset();
                changed = true;
            }
        });
        ui.push_id((id, self.generation), |ui| {
            if self.raw_mode {
                changed |= super::input(ui, "json", &mut self.raw, 4).changed();
            } else if self.fields.len() > 6 {
                ScrollArea::vertical()
                    .id_salt("fields")
                    .max_height(260.)
                    .show_rows(ui, 48., self.fields.len(), |ui, range| {
                        for field in &mut self.fields[range] {
                            changed |= field.show(ui);
                        }
                    });
            } else {
                for field in &mut self.fields {
                    changed |= field.show(ui);
                }
            }
        });
        changed
    }
}

#[derive(Clone, Eq, PartialEq)]
enum Entry {
    Unset,
    Null,
    Text(String),
}

struct Field {
    key: String,
    label: String,
    help: String,
    required: bool,
    nullable: bool,
    string: bool,
    placeholder: &'static str,
    choices: Vec<(String, String)>,
    initial: Entry,
    value: Entry,
    generation: u64,
}

fn choices(rule: &Value) -> Option<Vec<(String, String)>> {
    if let Some(items) = rule.get("oneOf") {
        return items
            .as_array()?
            .iter()
            .map(|item| {
                let key = item.get("const")?.as_str()?;
                Some((
                    key.to_owned(),
                    item["title"].as_str().unwrap_or(key).to_owned(),
                ))
            })
            .collect();
    }
    rule.get("enum")?
        .as_array()?
        .iter()
        .map(|item| {
            let key = item.as_str()?.to_owned();
            Some((key.clone(), key))
        })
        .collect()
}

impl Field {
    fn new(key: &str, rule: &Value, required: bool) -> Self {
        let (kind, nullable) = match &rule["type"] {
            Value::String(kind) => (kind.as_str(), false),
            Value::Array(types) if types.len() == 2 && types.iter().any(|t| t == "null") => (
                types
                    .iter()
                    .find(|t| *t != "null")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                true,
            ),
            _ => ("", false),
        };
        let string = kind == "string";
        let choices = match kind {
            "boolean" => vec![("true".into(), "是".into()), ("false".into(), "否".into())],
            "string" => choices(rule).unwrap_or_default(),
            _ => Vec::new(),
        };
        let initial = match rule.get("default") {
            Some(Value::String(s)) if string => Entry::Text(s.clone()),
            Some(Value::Null) if nullable && required => Entry::Null,
            Some(value) if !string && !value.is_null() => Entry::Text(value.to_string()),
            _ => Entry::Unset,
        };
        let name = rule["title"].as_str().unwrap_or(key);
        let label = if required {
            format!("{name} *")
        } else {
            name.to_owned()
        };
        let mut help = key.to_owned();
        if let Some(description) = rule["description"].as_str() {
            help.push('\n');
            help.push_str(description);
        }
        let placeholder = match kind {
            "integer" => "整数",
            "number" => "数值",
            "string" => "文本",
            _ => "JSON 值",
        };
        Self {
            key: key.into(),
            label,
            help,
            required,
            nullable,
            string,
            placeholder,
            choices,
            value: initial.clone(),
            initial,
            generation: 0,
        }
    }

    fn changed(&self) -> bool {
        self.value != self.initial
    }

    fn reset(&mut self) {
        self.value = self.initial.clone();
        self.generation += 1;
    }

    fn show(&mut self, ui: &mut Ui) -> bool {
        let mut changed = false;
        let id = ui.make_persistent_id(&self.key);
        ui.push_id(id, |ui| {
            ui.horizontal(|ui| {
                let size = [ui.available_width().max(160.) - 136., 20.];
                ui.add_sized(size, Label::new(&self.label).truncate())
                    .on_hover_text(&self.help);
                if self.string && self.choices.is_empty() && ui.small_button("空串").clicked() {
                    self.value = Entry::Text(String::new());
                    self.generation += 1;
                    changed = true;
                }
                if self.nullable && ui.small_button("null").clicked() {
                    self.value = Entry::Null;
                    self.generation += 1;
                    changed = true;
                }
                if ui
                    .add_enabled(self.changed(), Button::new("还原").small())
                    .clicked()
                {
                    self.reset();
                    changed = true;
                }
            });
            if self.choices.is_empty() {
                let mut empty = String::new();
                let (text, hint) = match &mut self.value {
                    Entry::Text(text) if self.string && text.is_empty() => (text, "空字符串"),
                    Entry::Text(text) => (text, self.placeholder),
                    Entry::Null => (&mut empty, "null"),
                    Entry::Unset => (&mut empty, self.placeholder),
                };
                if ui
                    .add(
                        TextEdit::singleline(text)
                            .id_salt(self.generation)
                            .hint_text(hint)
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    if !matches!(self.value, Entry::Text(_)) {
                        self.value = Entry::Text(empty);
                    }
                    changed = true;
                }
            } else if let Some(key) = self.choose(ui) {
                self.value = Entry::Text(key);
                changed = true;
            }
        });
        changed
    }

    fn selected_choice(&self) -> (Option<&String>, Cow<'_, str>) {
        match &self.value {
            Entry::Text(key) => match self.choices.iter().find(|(k, _)| k == key) {
                Some((_, name)) => (Some(key), Cow::Borrowed(name)),
                // A retired key is still part of the document. Show it without
                // making it selectable or silently choosing a replacement.
                None => (None, Cow::Owned(format!("已不可用，请重选 · 旧值 {key:?}"))),
            },
            Entry::Null => (None, Cow::Borrowed("null")),
            Entry::Unset => (None, Cow::Borrowed("未指定")),
        }
    }

    fn choose(&self, ui: &mut Ui) -> Option<String> {
        let (value, name) = self.selected_choice();
        let name = name.as_ref();
        let mut chosen = None;
        let width = ui.available_width();
        ComboBox::from_id_salt("choices")
            .width(width)
            .truncate()
            .selected_text(if name.is_empty() {
                "空字符串"
            } else {
                name
            })
            .show_ui(ui, |ui| {
                ui.set_max_width(width);
                ScrollArea::vertical()
                    .id_salt("options")
                    .max_height(210.)
                    .show_rows(ui, 22., self.choices.len(), |ui, range| {
                        for (key, label) in &self.choices[range] {
                            let title = if label.is_empty() {
                                "空字符串"
                            } else {
                                label
                            };
                            let button = Button::new(title).truncate().selected(value == Some(key));
                            if ui
                                .add_sized([width - 10., 22.], button)
                                .on_hover_text(format!("{title}\n{key}"))
                                .clicked()
                            {
                                chosen = Some(key.clone());
                            }
                        }
                    });
            })
            .response
            .on_hover_text(name);
        chosen
    }
}
