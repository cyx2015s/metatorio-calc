//! Additive Factorio production families. A provider owns a finite
//! manifest and the physical expansion of every key in that manifest.
//! Its modes are frozen once, after catalog passes. All are explicit
//! columns of the restricted master, including during feasibility pricing.
//! No provider can override equipment cost or claim an empty price round.
//!
//! A complete manifest is the author's contract. The host verifies every
//! declared key, not the existence of undeclared modes in the game.
//! Implicit/combinatorial families and interactive per-machine parameters
//! require different semantics and are not approximated here.

use ecs_app::{App, Slot};
use metatorio_core::{Process, ProcessKey, Processes};
use metatorio_data::store::CatalogBuilder;
use metatorio_games::{Capability, Provider, Service};
use std::sync::Arc;

pub trait Family: Send + Sync + 'static {
    /// Stable IDs in deterministic order. Empty means this mod has no
    /// applicable modes in the current game data.
    fn modes(&self, catalog: &CatalogBuilder<'_>) -> Result<Vec<String>, String>;

    /// Return one complete per-device declaration. A missing or unsupported
    /// mode rejects the import rather than silently narrowing the search.
    fn expand(&self, catalog: &CatalogBuilder<'_>, id: &str) -> Result<Process, String>;
}

struct Families;

impl Capability for Families {
    const GAME: &'static str = super::ID;
    const ID: &'static str = "processes";
    const COMPOSE: bool = true;
    type Provider = dyn Family;
}

/// Install this contract explicitly in a manual-only host. Included by
/// factorio::install_services. No process is enabled without a provider.
pub fn install_service(app: &mut App) {
    app.provide::<Service>(Service::new::<Families>(
        "脚本设备生产方式",
        "从原型目录冻结独占设备的生产方式，参与手工求解与自动规划",
    ));
}

/// Register via app.provide::<Provider>(provider(...)). The ID and
/// positive revision become part of every saved reference. Bump the
/// revision when changing the meaning of any existing mode.
pub fn provider(
    id: impl Into<String>,
    revision: u32,
    label: impl Into<String>,
    description: impl Into<String>,
    family: impl Family,
) -> Provider {
    let id = id.into();
    let family: Arc<dyn Family> = Arc::new(family);
    Provider::new::<Families>(id.clone(), label, description, family.clone()).prepare(
        move |slots| {
            if revision == 0 {
                return Err("生产方式版本必须大于零".into());
            }
            slots.provide::<Registration>(Registration {
                id: id.clone(),
                revision,
                family: family.clone(),
            })
        },
    )
}

pub(super) struct Registration {
    pub(super) id: String,
    revision: u32,
    family: Arc<dyn Family>,
}

impl Slot for Registration {
    type Item = Self;
}

pub(super) fn freeze(
    registrations: &[Registration],
    builder: &mut CatalogBuilder<'_>,
) -> Result<(), String> {
    if builder.catalog().resource::<Processes>().is_some() {
        return Err("生产方式必须经由已启用的 factorio/processes 扩展注册".into());
    }
    if registrations.is_empty() {
        return Ok(());
    }
    let mut processes = Processes::default();
    for producer in registrations {
        let modes = producer
            .family
            .modes(builder)
            .map_err(|e| format!("{}：{e}", producer.id))?;
        for id in modes {
            metatorio_tasks::check_cancelled()?;
            let key = ProcessKey {
                provider: producer.id.clone(),
                id,
                revision: producer.revision,
            };
            let mode = producer
                .family
                .expand(builder, &key.id)
                .map_err(|e| format!("生产方式 {key}：{e}"))?;
            processes.insert(builder.catalog(), key, mode)?;
        }
    }
    processes.publish(builder)
}
