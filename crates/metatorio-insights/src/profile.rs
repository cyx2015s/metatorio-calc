//! Attach the provenance of resolved rule targets to the actual final
//! prototypes. A row can mention a choice both through its recipe and its
//! machine. Count it once for that choice, including in a located plan.
use ecs_app::{App, order::Node};
use metatorio_core::{LocatedMechanic, Mechanic};
use metatorio_data::store::{Annotation, CatalogBuilder, PrototypeGroup};
use metatorio_runtime::analysis::PlanColumn;
use metatorio_runtime::analysis::inspection::{Findings, InspectionFact, Inspector, PointViewV1};
use metatorio_runtime::factorio::CatalogPass;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const ID: &str = "factorio:rule-targets";
type Choice = (String, String);
#[derive(Default)]
struct Sources(BTreeSet<Arc<Choice>>);
impl Annotation for Sources {}

/// Optional analysis for any resolved force profile, including offline
/// imports for which the original script is no longer installed.
pub fn profile_trace(app: &mut App) {
    app.provide::<dyn CatalogPass>(Node::new(ID, Box::new(Trace)));
    app.provide::<dyn Inspector>(Node::new(ID, Box::new(Trace)));
}

struct Trace;
impl Annotation for Trace {}

impl CatalogPass for Trace {
    // Raw catalogs have no profile choices to annotate. On a projected
    // catalog this private marker proves that this pass completed, even
    // when the projection had no visible recipe or machine targets.
    fn accepts_preloaded(&self, catalog: &metatorio_data::store::PrototypeCatalog) -> bool {
        catalog.profile_id().is_none() || catalog.resource::<Self>().is_some()
    }

    fn attach(&self, builder: &mut CatalogBuilder<'_>) -> Result<(), String> {
        let Some(rules) = builder.rules() else {
            return Ok(());
        };
        let mut recipes = BTreeMap::<String, Sources>::new();
        let mut machines = BTreeMap::<String, Sources>::new();
        for s in &rules.selections {
            let key = Arc::new((s.source.clone(), s.choice.clone()));
            for target in s
                .recipe_replacements
                .iter()
                .chain(&s.recipe_substitutions)
                .map(|r| &r.to)
                .chain(&s.enabled_recipes)
            {
                recipes
                    .entry(target.clone())
                    .or_default()
                    .0
                    .insert(key.clone());
            }
            for target in s
                .machine_replacements
                .iter()
                .map(|r| &r.to)
                .chain(s.machine_base_effects.iter().map(|e| &e.machine))
                .chain(s.scripted_beacons.iter().map(|b| &b.machine))
                .chain(&s.disable_beacons)
            {
                machines
                    .entry(target.clone())
                    .or_default()
                    .0
                    .insert(key.clone());
            }
        }
        for (group, entries) in [
            (PrototypeGroup::Recipe, recipes),
            (PrototypeGroup::Entity, machines),
        ] {
            for (name, sources) in entries {
                // Only published targets can occur in a plan. A retired
                // source or a script-only transmitter has no active row.
                if let Some(record) = builder.catalog().get(group, &name) {
                    builder.attach(record.id(), sources)?;
                }
            }
        }
        builder.attach_resource(Trace)
    }
}

impl Inspector for Trace {
    fn inspect(&self, point: &PointViewV1<'_>) -> Result<Option<Findings>, String> {
        let Some(catalog) = point.catalog.filter(|c| c.profile_id().is_some()) else {
            return Ok(None);
        };
        let empty = Sources::default();
        let mut counts = BTreeMap::<&Choice, usize>::new();
        let mut hits = 0usize;
        for (i, row) in point.mechanics.iter().enumerate() {
            if i.is_multiple_of(4096) {
                metatorio_tasks::check_cancelled()?;
            }
            if row.amount <= 0. {
                continue;
            }
            let mechanic = match &row.column {
                PlanColumn::Factory(m) => m,
                PlanColumn::Universe(LocatedMechanic::Local(m)) => &m.mechanic,
                _ => continue,
            };
            let recipe = match mechanic {
                Mechanic::Recipe(r) => catalog.get(PrototypeGroup::Recipe, &r.recipe.id),
                _ => None,
            }
            .and_then(|record| record.component::<Sources>())
            .unwrap_or(&empty);
            let machine = mechanic
                .references()
                .machine
                .and_then(|m| catalog.entity(&m.id))
                .and_then(|record| record.component::<Sources>())
                .unwrap_or(&empty);
            if recipe.0.is_empty() && machine.0.is_empty() {
                continue;
            }
            hits += 1;
            for choice in recipe.0.union(&machine.0) {
                *counts.entry(choice.as_ref()).or_default() += 1;
            }
        }
        if hits == 0 {
            return Ok(None);
        }
        let stat = |label, count: usize| InspectionFact {
            label,
            value: count as f64,
            unit: "项".into(),
        };
        let mut facts = vec![stat("命中任一选择的生产配置".into(), hits)];
        facts.extend(
            counts
                .into_iter()
                .map(|((source, choice), count)| stat(format!("{source} · {choice}"), count)),
        );
        Ok(Some(Findings {
            title: "方案使用的规则目标".into(),
            facts,
            notes: vec![concat!(
                "统计负荷为正的配置，匹配配方替换和启用目标、设备替换目标、基础效果、脚本信标与信标接收限制。",
                "同一配置命中多项选择时分别列出，总数去重。未统计频道冲突与间接影响，命中次数不能说明增产幅度。"
            ).into()],
        }))
    }
}
