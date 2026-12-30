//! A discovery query on the pinned catalog. The (kind, name) pair can
//! be passed verbatim to a detail provider. Entity IDs stay in this World.
use ecs_app::App;
use metatorio_browser::Lookup;
use metatorio_data::{
    EntityComponent, ItemComponent, RecipeComponent, ResourceEntityComponent,
    store::{PrototypeGroup as Group, PrototypeRecord},
};
use metatorio_games::ReportView;
use metatorio_runtime::factorio::{Answer, Project};
use serde::Serialize;

#[derive(Serialize)]
pub struct Entry<'a> {
    pub kind: &'static str,
    pub name: &'a str,
    pub prototype_type: &'a str,
    pub direct: bool,
}

pub struct Records;
pub type CatalogBrowser = metatorio_browser::Browser<Records>;

impl metatorio_browser::Catalog for Records {
    type Document = Project;
    type Matches<'a> = Answer<'a, Vec<Entry<'a>>>;
    fn kinds() -> Vec<&'static str> {
        Group::ALL.iter().map(|g| g.key()).collect()
    }
    fn view(_: &Project, records: &Self::Matches<'_>) -> ReportView {
        let mut view = ReportView::default();
        let rows = records.result();
        let direct = rows.iter().filter(|r| r.direct).count();
        view.fact("直接匹配", direct);
        view.fact("关联原型", rows.len() - direct);
        view.table(
            "原型目录",
            ["类别", "内部名", "原型类型", "关联"],
            rows,
            |r| {
                [
                    r.kind.into(),
                    r.name.to_owned(),
                    r.prototype_type.to_owned(),
                    if r.direct { "直接匹配" } else { "关联" }.into(),
                ]
            },
        );
        view
    }
}

fn search(doc: &Project, input: Lookup) -> Result<Answer<'_, Vec<Entry<'_>>>, String> {
    let store = doc.store();
    let mut focus = input.search();
    let records = || store.groups().flat_map(|(group, _)| store.group(group));
    for r in records() {
        focus.record(r.id(), r.group.key(), &r.name, &r.name);
    }

    if focus.has_context() {
        let port = |(group, name): (Group, &str)| store.get(group, name).map(PrototypeRecord::id);
        for (r, recipe) in store.query::<RecipeComponent>() {
            let ports = recipe
                .ingredients
                .iter()
                .map(|i| i.identity())
                .chain(recipe.results.iter().map(|p| p.identity()))
                .filter_map(port);
            focus.activity(r.id(), ports, r.recipe_unlocks().map(PrototypeRecord::id));
        }
        // Mining, spoilage and planting are real relations with no recipe
        // object. Never invent a method name or combine input quantities.
        for (r, _) in store.query::<ResourceEntityComponent>() {
            let Some(minable) = r.component::<EntityComponent>().and_then(|e| e.minable()) else {
                continue;
            };
            let ports = minable
                .results
                .iter()
                .map(|p| p.identity())
                .chain(minable.result.as_deref().map(|n| (Group::Item, n)))
                .chain(minable.required_fluid.as_deref().map(|n| (Group::Fluid, n)))
                .filter_map(port);
            focus.activity(r.id(), ports, std::iter::empty());
        }
        for (r, item) in store.query::<ItemComponent>() {
            let outputs = item
                .spoil_result
                .as_deref()
                .map(|n| (Group::Item, n))
                .into_iter()
                .chain(item.plant_result.as_deref().map(|n| (Group::Entity, n)))
                .chain(
                    item.rocket_launch_products
                        .iter()
                        .map(|p| (Group::Item, p.name.as_str())),
                )
                .filter_map(port);
            focus.activity(r.id(), outputs, std::iter::empty());
        }
    }
    let matches = focus.selected(records().map(|r| {
        let identity = r.identity();
        (
            r.id(),
            Entry {
                kind: identity.group.key(),
                name: &identity.name,
                prototype_type: &identity.type_,
                direct: focus.direct(r.id()),
            },
        )
    }));
    Ok(doc.answer(matches))
}

pub fn install(app: &mut App) {
    CatalogBrowser::install(
        app,
        "按内部名查找原型及关联的工艺、物料和解锁来源",
        "prototypes",
        "原型与关联",
        search,
    );
}
