//! An optional row review editor. Only the display payload uses this
//! extension's schema. The game owns the rows, links and preference layers.
use ecs_app::App;
use metatorio_games::{Capability, Editor, Provider, Selected, Service};
use metatorio_runtime::{
    AppMessage, InspectionAction, MechanicId, ProjectId, SettingKey,
    analysis::AnalysisScope,
    factorio::{self, Project, ScopeDraft},
    settings::{Definition, InspectionRegistry, Setting, SettingField, SettingImpact},
    state::{
        DisplayAnnotation, Entity, RowAnnotation,
        read::{ReadContent, ReadProject, ReadRow, ReadScope, ReadSnapshot},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

pub struct Review;

impl Capability for Review {
    const GAME: &'static str = factorio::ID;
    const ID: &'static str = "review";
    /// Returning None excludes a row from both lists and direct edits.
    type Provider = dyn Fn(ReadRow<'_>) -> Option<String> + Send + Sync;
}

pub struct IncludeDisabled;

impl SettingField for IncludeDisabled {
    type Value = bool;
    const DEFINITION: Definition<bool> = Definition::new(
        "review.include-disabled@1",
        "设备复核包含停用行",
        SettingImpact::Display,
        || true,
    );
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Pending,
    Reviewed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReviewNote {
    pub status: Status,
    pub note: String,
}

impl DisplayAnnotation for ReviewNote {
    const KEY: &'static str = "review.status@1";
}

/// Install alongside `factorio::install_game`. No solving or planning service is required.
pub fn install(app: &mut App) {
    app.provide::<Service>(
        Service::editor::<Review>("设备复核", "标记一行设备或运输，附加备注及同项目的关联行")
            .prepare(InspectionRegistry::declare::<IncludeDisabled>),
    );
    app.provide::<Provider>(
        Provider::new::<Review>(
            "standard",
            "逐行复核",
            "根据各工厂的复核设置列出设备和运输行",
            Arc::new(|row| Some(summary(row))),
        )
        .preferred(),
    );
}

fn summary(row: ReadRow<'_>) -> String {
    match row.content {
        ReadContent::Local(m) => {
            let mut text = format!("{:?}", m.kind);
            for part in [m.machine, m.recipe, m.item].into_iter().flatten() {
                text.push_str(&format!(" {} [{}]", part.id, part.quality));
            }
            for id in [m.resource, m.fluid, m.tile].into_iter().flatten() {
                text.push_str(&format!(" {id}"));
            }
            text
        }
        ReadContent::Cargo(direction, item) => {
            let label = metatorio_runtime::editor::form(direction.into())
                .expect("cargo form")
                .label;
            format!("{label} {} [{}]", item.id, item.quality)
        }
    }
}

fn scopes(project: ReadProject<'_>) -> impl Iterator<Item = (AnalysisScope, ReadScope<'_>)> {
    project
        .factories()
        .map(|(id, s)| (AnalysisScope::Factory(id), s))
        .chain(
            project
                .universes()
                .map(|(id, s)| (AnalysisScope::Universe(id), s)),
        )
}

fn prefix(project: ProjectId, scope: AnalysisScope) -> String {
    let (kind, id) = match scope {
        AnalysisScope::Factory(id) => ("factory", id.0),
        AnalysisScope::Universe(id) => ("universe", id.0),
    };
    format!("project/{}/{kind}/{id}", project.0)
}

fn visible<'a>(
    scope: ReadScope<'_>,
    provider: &'a <Review as Capability>::Provider,
) -> Result<impl Fn(ReadRow<'_>) -> Option<String> + use<'a>, String> {
    let include = *scope
        .setting::<IncludeDisabled>()
        .map_err(|e| e.to_string())?;
    Ok(move |row: ReadRow<'_>| {
        if row.enabled || include {
            provider(row)
        } else {
            None
        }
    })
}

// Resolve only the requested rows at commit time. File IDs are never entity
// handles. The parent and scope kind are part of the string identity.
fn resolve(
    project: ReadProject<'_>,
    owner: Option<AnalysisScope>,
    key: &str,
    provider: &<Review as Capability>::Provider,
) -> Result<Entity, String> {
    let invalid = || format!("找不到可复核的行 {key}，请重新读取表单");
    let (path, raw) = key.rsplit_once("/row/").ok_or_else(invalid)?;
    let id = raw.parse::<u64>().map_err(|_| invalid())?;
    let (_, scope) = scopes(project)
        .find(|(s, _)| owner.is_none_or(|wanted| wanted == *s) && path == prefix(project.id(), *s))
        .ok_or_else(invalid)?;
    let index = scope.index(MechanicId(id)).ok_or_else(invalid)?;
    if id.to_string() != raw || visible(scope, provider)?(scope.row(index)).is_none() {
        return Err(invalid());
    }
    scope.row_entity(index).ok_or_else(invalid)
}

fn current(
    view: &ReadSnapshot,
    entity: Entity,
) -> Result<Option<RowAnnotation<ReviewNote>>, String> {
    let mark = view
        .row_annotation::<ReviewNote>(entity)
        .map_err(|e| e.to_string())?;
    if mark.as_ref().is_some_and(|n| n.links.len() > 1) {
        return Err("复核标记含多条关联，无法无损编辑".into());
    }
    Ok(mark)
}

impl Editor for Review {
    type Document = Project;
    type Change = BTreeMap<String, String>;

    fn schema(document: &Project, selected: Selected<'_, Self>) -> Result<Value, String> {
        let view = document.runtime().state().read_snapshot();
        let project = view.project(document.id()).ok_or("找不到所选项目")?;
        let scope = project.scope(document.scope()).ok_or("找不到所选工厂")?;
        let mode = match view.world().get::<Setting<IncludeDisabled>>(scope.entity()) {
            Some(Setting::Own(value)) if **value => "include",
            Some(Setting::Own(_)) => "exclude",
            Some(Setting::Inherit(_)) => "inherit",
            None => return Err("未安装复核范围设置".into()),
        };
        let effective = if *scope
            .setting::<IncludeDisabled>()
            .map_err(|e| e.to_string())?
        {
            "包含停用行"
        } else {
            "仅启用行"
        };
        let mut schema = json!({"type":"object","additionalProperties":false});
        let mut fields = serde_json::Map::new();
        fields.insert("include-disabled".into(), json!({
            "type":"string", "title":format!("当前工厂的复核范围（{effective}）"),
            "description":"更改范围请单独提交，再按新列表复核。", "default":mode,
            "oneOf":[{"const":"inherit","title":"继承项目"},{"const":"include","title":"包含停用行"},{"const":"exclude","title":"仅启用行"}]
        }));

        // Two flat selectors, even if every owner has a link. Lookup is by
        // entity from this snapshot, so a deleted target stays disconnected.
        let mut targets = vec![json!({"const":"","title":"解除关联"})];
        let mut addresses = HashMap::new();
        let mut owners = Vec::new();
        for (target, scope) in scopes(project) {
            let path = prefix(project.id(), target);
            let label = visible(scope, selected.provider)?;
            for (index, row) in scope.rows().enumerate() {
                let Some(summary) = label(row) else { continue };
                let entity = scope.row_entity(index).expect("index from this scope");
                let key = format!("{path}/row/{}", row.id.0);
                let site = row
                    .location
                    .map_or_else(String::new, |site| format!(" · {site}"));
                let state = if row.enabled { "" } else { "（停用）" };
                let title = format!("{key} · {}{site} · {summary}{state}", scope.name());
                targets.push(json!({"const":key, "title":title}));
                addresses.insert(entity, key);
                if target == document.scope() {
                    owners.push((entity, title));
                }
            }
        }
        if !owners.is_empty() {
            let mut choices = Vec::with_capacity(owners.len());
            for (entity, mut title) in owners {
                if let Some(mark) = current(&view, entity)? {
                    title.push_str(match mark.value.status {
                        Status::Pending => " · 待复核",
                        Status::Reviewed => " · 已复核",
                    });
                    if let Some(link) = mark.links.first() {
                        title.push_str(" → ");
                        title.push_str(match link {
                            None => "关联已断开",
                            Some(e) => addresses
                                .get(e)
                                .map(String::as_str)
                                .unwrap_or("关联行已隐藏"),
                        });
                    }
                    if !mark.value.note.is_empty() {
                        title.push_str(" · ");
                        title.push_str(&mark.value.note);
                    }
                } else {
                    title.push_str(" · 未标记");
                }
                choices.push(json!({"const":addresses[&entity], "title":title}));
            }
            let mut owner = json!({"type":"string","title":"复核行"});
            owner["oneOf"] = Value::Array(choices);
            fields.insert("row".into(), owner);
            fields.insert("status".into(), json!({
                "type":"string","title":"复核操作","description":"请同时选择复核行。清除标记时不要填写备注或关联。",
                "oneOf":[{"const":"pending","title":"待复核"},{"const":"reviewed","title":"已复核"},{"const":"clear","title":"清除标记"}]
            }));
            fields.insert("note".into(), json!({
                "type":"string","title":"复核备注","description":"不输入则保留原备注。输入后清空可删除备注。"
            }));
            let mut related = json!({
                "type":"string","title":"关联行","description":"可关联同项目的另一行。未选择时保留旧关联。"
            });
            related["oneOf"] = Value::Array(targets);
            fields.insert("related".into(), related);
        }
        schema["properties"] = Value::Object(fields);
        Ok(schema)
    }

    fn edit(
        document: &Project,
        draft: &mut ScopeDraft<'_>,
        selected: Selected<'_, Self>,
        mut change: Self::Change,
    ) -> Result<(), String> {
        if change.is_empty() {
            return Ok(());
        }
        if let Some(mode) = change.remove("include-disabled") {
            if !change.is_empty() {
                return Err("更改复核范围须单独提交，请刷新后再复核".into());
            }
            let action = match mode.as_str() {
                "include" | "exclude" => InspectionAction::Set {
                    json: (mode == "include").to_string(),
                },
                "inherit" => InspectionAction::Reset,
                _ => return Err("未知复核范围".into()),
            };
            return draft
                .dispatch(AppMessage::Inspection {
                    project: document.id(),
                    target: Some(document.scope()),
                    field: SettingKey::of::<IncludeDisabled>().name().into(),
                    action,
                })
                .map(|_| ())
                .map_err(|e| e.to_string());
        }
        let key = change.remove("row").ok_or("请选择复核行")?;
        let status = change.remove("status").ok_or("请选择复核操作")?;
        let view = draft.snapshot();
        let project = view.project(document.id()).ok_or("找不到所选项目")?;
        let owner = resolve(project, Some(document.scope()), &key, selected.provider)?;
        let old = current(&view, owner)?;
        let next = if status == "clear" {
            None
        } else {
            let status = match status.as_str() {
                "pending" => Status::Pending,
                "reviewed" => Status::Reviewed,
                _ => return Err("未知复核操作".into()),
            };
            let (mut note, mut links) = old
                .map(|item| (item.value.note, item.links))
                .unwrap_or_default();
            if let Some(value) = change.remove("note") {
                note = value;
            }
            if let Some(value) = change.remove("related") {
                links.clear();
                if !value.is_empty() {
                    let target = resolve(project, None, &value, selected.provider)?;
                    if target == owner {
                        return Err("不能关联复核行自身".into());
                    }
                    links.push(Some(target));
                }
            }
            Some(RowAnnotation {
                value: ReviewNote { status, note },
                links,
            })
        };
        if let Some(key) = change.keys().next() {
            return Err(format!("本次复核不接受字段 {key}"));
        }
        draft
            .set_row_annotation(&view, owner, next)
            .map_err(|e| e.to_string())
    }
}
