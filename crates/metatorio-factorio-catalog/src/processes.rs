//! Additive Factorio production families. A provider owns a finite
//! manifest and the physical expansion of every key in that manifest.
//! Its modes are frozen once, after catalog passes. Matching, preview and
//! pricing share that installation. Pricing can defer physical columns,
//! subject to the same coverage and original-cost checks as other families.
//!
//! A complete manifest is the author's contract. A key can identify a
//! fixed point or a template whose item and endpoints bind at solve time.
//! The latter carries its full route and charge rules through the same
//! registration, without enumerating the item catalog at import.

mod index;
mod project;
pub use index::{
    CatalogAxis, CatalogSource, CatalogValue, ProcessCatalog, ProcessFilter, ProcessMatches,
    ResolvedFilter,
};
pub use project::{ProcessPlan, ProjectPlans, editors, project_provider, query_editor};

use ecs_app::{App, Slot};
pub use metatorio_core::process::{
    Connection, Connections, Declaration, Facet, FixedPair, Inventory, ItemRoute, Manifest,
    Mechanism, Place, Process, ProcessPort, Relation, RouteCharges, RouteEnd, RoutePort,
    TileOutput, Worksite, exact_amount,
};
use metatorio_core::process::{Family, standard};
pub use metatorio_core::{
    DualVar, IdWithQuality, Location, Processes, Resource, ResourceId, ResourceName,
    ResourceNamespace, Temperature,
    dimensions::{DimensionValue, Dimensions},
};
use metatorio_data::store::CatalogBuilder;
use metatorio_games::{Capability, Games, Provider, Service};
use std::sync::Arc;

struct Families;

impl Capability for Families {
    const GAME: &'static str = super::ID;
    const ID: &'static str = "processes";
    const COMPOSE: bool = true;
    type Provider = Family;
}

/// Install this contract explicitly in a manual-only host. Included by
/// factorio::install_services. No process is enabled without a provider.
pub fn install_service(app: &mut App) {
    app.provide::<Service>(Service::new::<Families>(
        "生产方式",
        "从原型目录冻结设备、工艺和物品路线，参与手工求解与自动规划",
    ));
}

pub fn install_providers(app: &mut App) {
    for (group, family) in standard() {
        app.provide::<Provider>(registration(family.clone()).menu_group(*group));
    }
}

/// A malformed manifest or a collision with an existing name invalidates
/// the whole group. Keep discovery and unrelated documents available.
pub fn extend(mut games: Games, group: Result<App, String>) -> Result<Games, String> {
    match group.and_then(|app| metatorio_games::finish(app, |slots| games.extend(slots))) {
        Ok(extended) => Ok(extended),
        Err(reason) => {
            games.reject_group::<Families>(reason)?;
            Ok(games)
        }
    }
}

/// Disabled is an intentional empty set. Failed installation is not.
pub(super) fn load_error(games: &Games) -> Option<String> {
    games.contributors::<Families>().err()
}

/// Only declared choices can be used in a document. Change the revision
/// if the same saved choice now describes a different physical operation.
pub fn provider<P: Into<ProcessPort>>(
    id: impl Into<String>,
    revision: u32,
    label: impl Into<String>,
    description: impl Into<String>,
    family: impl Mechanism<P>,
) -> Provider {
    registration(Arc::new(Family::new(
        id,
        revision,
        label,
        description,
        family,
    )))
}

/// Register a batch compiler. It sees the resolved prototype catalog once,
/// and returns a list of operating points, independent inventory coordinates
/// or both. All three use the same validation and publication as a Rust family.
pub fn compiled_provider<P: Into<ProcessPort>, Batch: Into<Manifest<P>>>(
    id: impl Into<String>,
    revision: u32,
    label: impl Into<String>,
    description: impl Into<String>,
    compile: impl Fn(&metatorio_data::store::PrototypeCatalog) -> Result<Batch, String>
    + Send
    + Sync
    + 'static,
) -> Provider {
    registration(Arc::new(Family::compiled(
        id,
        revision,
        label,
        description,
        compile,
    )))
}

fn registration(family: Arc<Family>) -> Provider {
    register(family, None)
}

type Available = fn(&metatorio_data::store::PrototypeCatalog) -> bool;
fn register(family: Arc<Family>, panel: Option<project::Panel>) -> Provider {
    Provider::new::<Families>(
        family.id().to_owned(),
        family.label.clone(),
        family.description.clone(),
        family.clone(),
    )
    .prepare(move |slots| {
        if family.revision() == 0 {
            return Err("生产方式版本必须大于零".into());
        }
        slots.provide::<Registration>(Registration(family.clone(), panel.clone()))
    })
}

pub(super) struct Registration(pub(super) Arc<Family>, Option<project::Panel>);
pub(super) fn is_standard(
    selected: &[Registration],
    catalog: Option<&metatorio_data::store::PrototypeCatalog>,
) -> bool {
    // An optional editor with no matching prototypes does not change the
    // installation. Reuse the stock projection, also for preloaded catalogs.
    selected
        .iter()
        .filter(|r| !matches!((&r.1,catalog), (Some(panel),Some(c)) if !(panel.available)(c)))
        .map(|r| Arc::as_ptr(&r.0))
        .eq(standard().iter().map(|(_, family)| Arc::as_ptr(family)))
}

impl Slot for Registration {
    type Item = Self;
}

pub(super) fn freeze(
    registrations: Option<&[Registration]>,
    builder: &mut CatalogBuilder<'_>,
) -> Result<(), String> {
    if builder.catalog().resource::<Processes>().is_some() {
        return Err("生产方式必须经由已启用的 factorio/processes 扩展注册".into());
    }
    let Some(registrations) = registrations else {
        return Ok(());
    };
    if is_standard(registrations, Some(builder.catalog())) {
        return Ok(());
    }
    let mut processes = Processes::default();
    let mut installed = Vec::new();
    for producer in registrations {
        if let Some(panel) = &producer.1 {
            if (panel.available)(builder.catalog()) {
                installed.push((producer.0.clone(), panel.clone()));
            }
            continue;
        }
        processes = producer.0.bind(
            builder.catalog(),
            processes,
            metatorio_tasks::check_cancelled,
        )?;
    }
    if !installed.is_empty() {
        builder.attach_resource(project::Editors(installed))?;
    }
    processes.publish(builder)
}
