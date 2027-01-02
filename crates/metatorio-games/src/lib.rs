//! Host-owned, typed game capabilities registered through CECS application slots.
//!
//! A game, a capability contract and the implementations of that contract
//! can come from three different plugins in any installation order. Only
//! descriptors cross a wire. The game lends its own frame to the chosen
//! Rust implementation, with no serialization or global service locator.
//!
//! ```
//! use ecs_app::App;
//! use metatorio_games::{Capability, Game, Games, Provider, Service};
//! use std::sync::Arc;
//!
//! // In the game's public API. No host crate is needed here.
//! struct Recipes;
//! impl Capability for Recipes {
//!     const GAME: &'static str = "loom";
//!     const ID: &'static str = "recipes";
//!     type Provider = dyn for<'a> Fn(&'a [String]) -> Option<&'a str> + Send + Sync;
//! }
//!
//! let mut app = App::new();
//! app.provide::<Game>(Game::new("loom", "Loom", "Weaving workshop"));
//! app.provide::<Service>(Service::new::<Recipes>("Recipes", "First match"));
//! app.provide::<Provider>(Provider::new::<Recipes>(
//!     "stock", "Stock", "Order by file", Arc::new(|names| names.first().map(String::as_str))
//! ).preferred());
//! let games = app.try_finish(Games::assemble)?;
//! let recipes = games.select::<Recipes>(None)?;
//! let names = vec!["tapestry".to_owned()];
//! assert_eq!((recipes.provider)(&names), Some("tapestry"));
//! # Ok::<(), String>(())
//! ```
#![forbid(unsafe_code)]

mod assets;
#[cfg(feature = "cli")]
pub mod cli;
pub use assets::{AssetKey, Assets};
mod document;
mod preferences;
mod report;
pub mod worksheet;
pub use document::{
    DataRoot, DirectoryImport, Document, DocumentDescriptor, EditReply, EditRequest, Editable,
    Editor, Empty, FileContract, FileFeatures, GameSelection, Operation, Proposal, ProposedVersion,
    ReplacementCheck, Reply, Request, SavedDocument, SelectionChoice, Session, Source,
    UnavailableCommand, Writable,
};
pub use preferences::{PROVIDERS, select_providers};
pub use report::{
    GameQuery, PreparedEdit, ProposedEdit, ReportFact, ReportRow, ReportTable, ReportView,
    Response, present,
};

pub use ecs_app::Slots;
use ecs_app::{App, Slot};
use serde::Serialize;
use std::any::{Any, TypeId};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Weak};

// Monotonic in-process IDs avoid comparing vtable pointers of trait objects.
fn next_registration_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Relaxed, Relaxed, |id| id.checked_add(1))
        .expect("registration IDs exhausted")
}

/// A public marker from the game or an extension SDK. Use a trait object
/// or `dyn Fn` for multiple implementations with the same calling convention.
/// The two names are stable wire IDs. The marker itself is checked in-process
/// even when two contracts happen to have identical method signatures.
pub trait Capability: 'static {
    const GAME: &'static str;
    const ID: &'static str;
    /// The consumer combines contributions from *all* installed providers
    /// in declaration order. A host can instead opt into a single provider
    /// or disable the contribution. Ordinary services select one default
    /// and cannot be consumed through [Games::contributors].
    const COMPOSE: bool = false;
    type Provider: ?Sized + Send + Sync + 'static;
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GameDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
    pub document: Option<DocumentDescriptor>,
    pub capabilities: Vec<CapabilityDescriptor>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CapabilityDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
    /// Effective choice in this host. Absent for explicit-only or disabled services.
    pub default_provider: Option<String>,
    /// Active additive providers in execution order, including the empty
    /// set when disabled. Absent for single-choice services.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contributors: Option<Vec<String>>,
    /// A reason is present if even an explicit request would fail.
    pub unavailable: Option<String>,
    /// Only explicitly exposed capabilities accept a document command.
    pub input_schema: Option<serde_json::Value>,
    /// Absent for read-only capabilities.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write: Option<WriteMode>,
    pub providers: Vec<ProviderDescriptor>,
}

/// How a document can be changed. The operation, its inputs and the
/// implementation are all supplied by the game.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WriteMode {
    /// Read a document-specific form, then submit its answers.
    Editor,
    /// Edit named records next to a live native solve.
    Worksheet,
    /// Run once with the operation input and review the exact native draft.
    Proposal,
}

impl CapabilityDescriptor {
    pub fn is_editor(&self) -> bool {
        self.write == Some(WriteMode::Editor)
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProviderDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
    /// Presentation hint only. Hosts may combine it with native actions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu_group: Option<String>,
}

/// Selection policy for one host instance. An explicit request can override
/// a preference, but cannot invoke a disabled service.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Preference {
    /// Use the installed preferred provider, if any.
    #[default]
    Default,
    Provider(String),
    /// Enable this subset of a composable service. Registration order is
    /// authoritative; the order of a configuration list cannot reorder work.
    Contributors(std::collections::BTreeSet<String>),
    Disabled,
}

#[derive(Clone, Copy)]
struct Contract {
    game: &'static str,
    id: &'static str,
    marker: TypeId,
    compose: bool,
}

impl Contract {
    fn of<C: Capability>() -> Self {
        Self {
            game: C::GAME,
            id: C::ID,
            marker: TypeId::of::<C>(),
            compose: C::COMPOSE,
        }
    }

    fn check(self, marker: TypeId) -> Result<(), String> {
        if self.marker != marker {
            return Err(format!(
                "能力 {}/{} 的 Rust 接口类型不匹配",
                self.game, self.id
            ));
        }
        Ok(())
    }
}

/// Complete a host or a game import. A plugin for an unsupported slot is
/// a configuration error, including when the CLI has no UI consumers.
/// Preserve any earlier installation error and report unused slots in a
/// stable order instead of panicking at the end of CECS assembly.
pub fn finish<T>(
    app: App,
    assemble: impl FnOnce(&mut Slots<'_>) -> Result<T, String>,
) -> Result<T, String> {
    app.try_finish(|slots| {
        let result = assemble(slots)?;
        let mut unused: Vec<_> = slots.unclaimed_names().collect();
        if !unused.is_empty() {
            unused.sort_unstable();
            return Err(format!("以下扩展没有对应的宿主入口：{}", unused.join("、")));
        }
        Ok(result)
    })
}

type Bind = dyn Fn(&Games, &mut Slots<'_>, &mut Slots<'_>) -> Result<(), String> + Send + Sync;
type Prepare = dyn Fn(&mut Slots<'_>) -> Result<(), String> + Send + Sync;

#[derive(Clone)]
struct PrepareHook {
    id: u64,
    run: Arc<Prepare>,
}

impl PrepareHook {
    fn new(install: impl Fn(&mut Slots<'_>) -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self {
            id: next_registration_id(),
            run: Arc::new(install),
        }
    }
}

/// A game can be present even when none of its optional services are installed.
#[derive(Clone)]
pub struct Game {
    id: String,
    label: String,
    description: String,
    // Retained when extending a registry, independent of the other games.
    origin: Arc<()>,
    // A game's resolved dependencies and provider choices are one snapshot.
    // Changing another game's policy must not invalidate this game's offers.
    services: Arc<Vec<Service>>,
    prepare_order: Vec<usize>,
    bind: Vec<Arc<Bind>>,
    reader: Option<document::Reader>,
    example: Option<&'static str>,
}

impl Slot for Game {
    type Item = Self;
}

impl Game {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: description.into(),
            origin: Arc::new(()),
            services: Arc::default(),
            prepare_order: Vec::new(),
            bind: Vec::new(),
            reader: None,
            example: None,
        }
    }

    /// Provider choices for document selectors. This surface gives the
    /// schema only metadata from its own game, never a callable binding.
    pub fn choices<C: Capability>(&self) -> impl Iterator<Item = &ProviderDescriptor> {
        self.services
            .iter()
            .filter(|s| s.contract.marker == TypeId::of::<C>() && s.check_enabled().is_ok())
            .flat_map(Service::active)
            .map(|p| &p.info)
    }

    /// Contribute host adapters (e.g. a native document reader and editor)
    /// after provider selection. Consume native imports from the second
    /// argument, register host adapters in the third. The two sets of slots
    /// are isolated even if two games reuse the same Rust slot type.
    /// Appends a binder. Binders run in declaration order and share the
    /// game's prepared slots. Each slot has just one consumer.
    /// Plain document clients skip this step.
    pub fn with_adapters(
        mut self,
        bind: impl Fn(&Games, &mut Slots<'_>, &mut Slots<'_>) -> Result<(), String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.bind.push(Arc::new(bind));
        self
    }
}

impl Game {
    // Freeze availability in dependency order. Keep discovery in registration
    // order. Dispatch only resolves dependencies explicitly borrowed by
    // the command, never re-evaluates the graph.
    fn check_services(&mut self) -> Result<(), String> {
        use ecs_app::order::{Node, order};
        if let Some(reader) = self.reader {
            reader.check(&self.id)?;
        }
        if self
            .example
            .is_some_and(|s| self.reader.is_none() || s.trim().is_empty())
        {
            return Err(format!("游戏 {} 必须提供可读取的非空示例", self.id));
        }
        let mut nodes = Vec::with_capacity(self.services.len());
        for (i, service) in self.services.iter().enumerate() {
            service.validate_document(self)?;
            let mut node = Node::new(service.contract.id, i);
            for requirement in &service.requires {
                let required = requirement.contract;
                if let Some(provider) = requirement.provider.as_deref() {
                    validate_id(provider)?;
                }
                if required.game != self.id {
                    return Err(format!(
                        "能力 {}/{} 不能依赖其他游戏 {}",
                        self.id, service.contract.id, required.game
                    ));
                }
                node = node.after_if_present(required.id);
            }
            nodes.push(node);
        }
        self.prepare_order =
            order(nodes).map_err(|e| format!("游戏 {} 的能力依赖无效：{e}", self.id))?;
        for &i in &self.prepare_order {
            let service = &self.services[i];
            let mut blocked = None;
            for requirement in &service.requires {
                let required = requirement.contract;
                let reason = match self.services.iter().find(|s| s.contract.id == required.id) {
                    Some(dep) => {
                        dep.contract.check(required.marker)?;
                        dep.resolve(requirement.provider.as_deref()).err()
                    }
                    None => Some(format!("未注册能力 {}/{}", self.id, required.id)),
                };
                if blocked.is_none()
                    && let Some(reason) = reason
                {
                    blocked = Some(format!(
                        "能力 {}/{} 缺少依赖：{reason}",
                        self.id, service.contract.id
                    ));
                }
            }
            if service.blocked != blocked {
                Arc::make_mut(&mut self.services)[i].blocked = blocked;
            }
        }
        self.prepare_order.retain(|&i| {
            let service = &self.services[i];
            (!service.prepare.is_empty() || service.active().any(|p| !p.prepare.is_empty()))
                && service.check_enabled().is_ok()
        });
        Ok(())
    }
}

#[derive(Clone)]
struct Requirement {
    contract: Contract,
    provider: Option<String>,
}

/// Declare a capability once, independently of the available implementations.
#[derive(Clone)]
pub struct Service {
    contract: Contract,
    label: String,
    description: String,
    requires: Vec<Requirement>,
    load_error: Option<String>,
    blocked: Option<String>,
    preference: Preference,
    providers: Vec<Provider>,
    operation: Option<document::Handler>,
    prepare: Vec<PrepareHook>,
}

impl Slot for Service {
    type Item = Self;
}

impl Service {
    pub fn new<C: Capability>(label: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            contract: Contract::of::<C>(),
            label: label.into(),
            description: description.into(),
            requires: Vec::new(),
            load_error: None,
            blocked: None,
            preference: Preference::Default,
            providers: Vec::new(),
            operation: None,
            prepare: Vec::new(),
        }
    }

    /// Register the native import work that every provider of this
    /// service needs. The closure can capture the installation's configuration.
    /// It runs after required services, even for an explicit-only provider,
    /// but never for unavailable services. The game defines the slots.
    /// Appends a step. Earlier registrations stay in effect, and a failed
    /// step aborts import before invoking subsequent ones.
    #[must_use]
    pub fn prepare(
        mut self,
        install: impl Fn(&mut Slots<'_>) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.prepare.push(PrepareHook::new(install));
        self
    }

    /// Every implementation of this service calls the default implementation
    /// of C in the same game. Optional acceleration (e.g. pricing) does not
    /// belong here. A host may still install the two services separately.
    /// Borrow it from the pinned installation with [Selected::required].
    #[must_use]
    pub fn requires<C: Capability>(mut self) -> Self {
        self.requires.push(Requirement {
            contract: Contract::of::<C>(),
            provider: None,
        });
        self
    }

    /// All implementations need this exact provider. For example, a tool
    /// emitting a frozen rule can require its interpreter in an additive
    /// service without choosing a default or disabling other interpreters.
    /// A missing, disabled or excluded provider blocks the dependent tool.
    #[must_use]
    pub fn requires_provider<C: Capability>(mut self, id: impl Into<String>) -> Self {
        self.requires.push(Requirement {
            contract: Contract::of::<C>(),
            provider: Some(id.into()),
        });
        self
    }

    fn default_id(&self) -> Option<&str> {
        if self.load_error.is_some() || self.blocked.is_some() {
            return None;
        }
        match &self.preference {
            Preference::Default => self
                .providers
                .iter()
                .find(|p| p.preferred)
                .map(|p| p.info.id.as_str()),
            Preference::Provider(id) => Some(id),
            Preference::Disabled | Preference::Contributors(_) => None,
        }
    }

    fn named(&self, id: &str) -> Result<&Provider, String> {
        self.providers
            .iter()
            .find(|p| p.info.id == id)
            .ok_or_else(|| {
                format!(
                    "未安装能力实现 {}/{}/{id}",
                    self.contract.game, self.contract.id
                )
            })
    }

    // An explicit choice narrows an additive service, including the work
    // done on import. A single-provider command may still be called by ID.
    fn included(&self, provider: &Provider) -> bool {
        if !self.contract.compose {
            return true;
        }
        match &self.preference {
            Preference::Default => true,
            Preference::Provider(id) => id == &provider.info.id,
            Preference::Contributors(ids) => ids.contains(&provider.info.id),
            Preference::Disabled => false,
        }
    }

    fn active(&self) -> impl Iterator<Item = &Provider> {
        self.providers.iter().filter(|p| self.included(p))
    }

    fn check_enabled(&self) -> Result<(), String> {
        let Contract { game, id, .. } = self.contract;
        if self.preference == Preference::Disabled {
            return Err(format!("能力 {game}/{id} 已禁用"));
        }
        if let Some(reason) = self.load_error.as_ref().or(self.blocked.as_ref()) {
            return Err(reason.clone());
        }
        if self.providers.is_empty() {
            return Err(format!("能力 {game}/{id} 未安装任何实现"));
        }
        Ok(())
    }

    fn resolve(&self, requested: Option<&str>) -> Result<&Provider, String> {
        self.check_enabled()?;
        let Contract { game, id, .. } = self.contract;
        let choice = requested
            .or_else(|| self.default_id())
            .ok_or_else(|| format!("能力 {game}/{id} 没有默认实现，请明确选择"))?;
        let selected = self.named(choice)?;
        if !self.included(selected) {
            return Err(format!("未启用贡献 {game}/{id}/{choice}"));
        }
        Ok(selected)
    }
}

/// Per-capability implementation ID. The registry owns the object, but never
/// takes ownership of the document or plan passed to it by the caller.
#[derive(Clone)]
pub struct Provider {
    contract: Contract,
    info: ProviderDescriptor,
    preferred: bool,
    offers_example: bool,
    prepare: Vec<PrepareHook>,
    registration: u64,
    implementation: Arc<dyn Any + Send + Sync>,
}

impl Slot for Provider {
    type Item = Self;
}

impl Provider {
    pub fn new<C: Capability>(
        id: impl Into<String>,
        label: impl Into<String>,
        description: impl Into<String>,
        implementation: Arc<C::Provider>,
    ) -> Self {
        Self {
            contract: Contract::of::<C>(),
            info: ProviderDescriptor {
                id: id.into(),
                label: label.into(),
                description: description.into(),
                menu_group: None,
            },
            preferred: false,
            offers_example: false,
            prepare: Vec::new(),
            registration: next_registration_id(),
            // Any requires a sized payload even when the provider is a trait object.
            implementation: Arc::new(implementation),
        }
    }

    #[must_use]
    pub fn menu_group(mut self, group: impl Into<String>) -> Self {
        self.info.menu_group = Some(group.into());
        self
    }

    /// This implementation contributes a starter to [Document::example].
    /// Only active contributions are advertised. Discovery sees this flag
    /// without access to a callable provider or the starter contents.
    #[must_use]
    pub fn offers_example(mut self) -> Self {
        self.offers_example = true;
        self
    }

    /// The host can use this implementation by default. Two preferred
    /// implementations for one service are an assembly error. Without a
    /// preference even a lone implementation requires explicit selection.
    #[must_use]
    pub fn preferred(mut self) -> Self {
        self.preferred = true;
        self
    }

    /// Attach this implementation's native import step without changing the
    /// service contract. All callable implementations run after the service,
    /// in registration order: a session may later select any of them.
    ///
    /// For additive services narrowed to one provider, only that provider
    /// participates in import and execution. Keep preparation deterministic
    /// and cheap. A setup error rejects the whole
    /// import, even for a non-default provider. For optional metadata, store
    /// its validation result in the game catalog and report it on invocation.
    /// Appends a step. Earlier registrations stay in effect, and a failed
    /// step aborts import before invoking subsequent ones.
    #[must_use]
    pub fn prepare(
        mut self,
        install: impl Fn(&mut Slots<'_>) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.prepare.push(PrepareHook::new(install));
        self
    }
}

// This is created only from the registry. Both typed lookups and erased
// transport calls follow the very same service and implementation.
#[derive(Clone, Copy)]
struct Binding<'a> {
    game: &'a Game,
    service: &'a Service,
    provider: &'a Provider,
}

// A provider can be shared by several installations with different defaults
// for its dependencies. Keep neither the installation nor the plugin alive.
#[derive(Debug)]
struct BindingIdentity {
    services: Weak<Vec<Service>>,
    registration: u64,
}

impl BindingIdentity {
    fn matches(&self, selected: Binding<'_>) -> bool {
        self.services
            .ptr_eq(&Arc::downgrade(&selected.game.services))
            && self.registration == selected.provider.registration
    }
}

impl<'a> Binding<'a> {
    fn identity(self) -> BindingIdentity {
        BindingIdentity {
            services: Arc::downgrade(&self.game.services),
            registration: self.provider.registration,
        }
    }

    fn typed<C: Capability>(self) -> Selected<'a, C> {
        let shared = self
            .provider
            .implementation
            .downcast_ref::<Arc<C::Provider>>()
            .expect("Provider::new seals the implementation to its capability marker");
        Selected {
            provider: shared.as_ref(),
            shared,
            binding: self,
        }
    }
}

impl Game {
    // Compare exactly what we execute. A new provider can add an import
    // to an already prepared service without changing prepare_order.
    fn imports(&self) -> impl Iterator<Item = (&'static str, Option<&str>, &PrepareHook)> {
        self.prepare_order.iter().flat_map(move |&i| {
            let service = &self.services[i];
            let id = service.contract.id;
            let first = service.prepare.iter().map(move |hook| (id, None, hook));
            first.chain(service.active().flat_map(move |provider| {
                let name = provider.info.id.as_str();
                provider
                    .prepare
                    .iter()
                    .map(move |hook| (id, Some(name), hook))
            }))
        })
    }

    // A rejected group and an explicitly disabled group can both have
    // zero hooks, but only the latter permits an intentionally empty import.
    fn import_errors(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.services
            .iter()
            .filter(|s| s.preference != Preference::Disabled)
            .filter_map(|s| Some((s.contract.id, s.load_error.as_deref()?)))
    }

    fn same_imports(&self, other: &Self) -> bool {
        if !Arc::ptr_eq(&self.origin, &other.origin)
            || !self.import_errors().eq(other.import_errors())
        {
            return false;
        }
        let mut theirs = other.imports();
        self.imports().all(|(id, provider, hook)| {
            theirs.next().is_some_and(|(key, name, other)| {
                id == key && provider == name && hook.id == other.id
            })
        }) && theirs.next().is_none()
    }

    fn prepare(&self, slots: &mut Slots<'_>) -> Result<(), String> {
        let game = &self.id;
        for (capability, provider, install) in self.imports() {
            (install.run)(slots).map_err(|e| match provider {
                Some(id) => format!("{game}/{capability}/{id} — {e}"),
                None => format!("{game}/{capability} — {e}"),
            })?;
        }
        Ok(())
    }

    fn with_imports<T>(
        &self,
        consume: impl FnOnce(&mut Slots<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        finish(App::new(), |slots| {
            self.prepare(slots)?;
            consume(slots)
        })
        .map_err(|e| format!("游戏 {} — {e}", self.id))
    }

    fn service(&self, id: &str) -> Result<&Service, String> {
        self.services
            .iter()
            .find(|s| s.contract.id == id)
            .ok_or_else(|| format!("未注册能力 {}/{}", self.id, id))
    }
}

impl Service {
    fn bind<'a>(&'a self, game: &'a Game, provider: Option<&str>) -> Result<Binding<'a>, String> {
        Ok(Binding {
            game,
            service: self,
            provider: self.resolve(provider)?,
        })
    }
}

/// Resolve once per job. A hot loop can borrow the provider directly.
pub struct Selected<'a, C: Capability> {
    pub provider: &'a C::Provider,
    shared: &'a Arc<C::Provider>,
    binding: Binding<'a>,
}

impl<C: Capability> fmt::Debug for Selected<'_, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", C::GAME, C::ID, self.id())
    }
}

impl<'a, C: Capability> Selected<'a, C> {
    pub fn id(&self) -> &'a str {
        &self.binding.provider.info.id
    }

    /// The display name at registration, including for aliased implementations.
    pub fn label(&self) -> &'a str {
        &self.binding.provider.info.label
    }

    /// Obtain a direct dependency declared by [Service::requires] with
    /// this exact command's choices, including across edits and host
    /// reconfiguration. An ID alias or transitive dependency is not enough.
    /// Resolve outside pricing or other hot loops.
    pub fn required<D: Capability>(&self) -> Result<Selected<'a, D>, String> {
        self.dependency::<D>(None)
    }

    /// Borrow an exact dependency declared with [Service::requires_provider].
    /// A dependency on one contributor does not grant access to its siblings.
    pub fn required_provider<D: Capability>(&self, id: &str) -> Result<Selected<'a, D>, String> {
        self.dependency::<D>(Some(id))
    }

    fn dependency<D: Capability>(&self, provider: Option<&str>) -> Result<Selected<'a, D>, String> {
        let Binding { game, service, .. } = self.binding;
        let requirement = service
            .requires
            .iter()
            .find(|r| {
                r.contract.game == D::GAME
                    && r.contract.id == D::ID
                    && r.provider.as_deref() == provider
            })
            .ok_or_else(|| {
                let suffix = provider.map(|id| format!("/{id}")).unwrap_or_default();
                format!(
                    "能力 {}/{} 未声明依赖 {}/{}{suffix}",
                    C::GAME,
                    C::ID,
                    D::GAME,
                    D::ID
                )
            })?;
        requirement.contract.check(TypeId::of::<D>())?;
        Ok(game.service(D::ID)?.bind(game, provider)?.typed())
    }

    /// Move the selected implementation into a worker without retaining
    /// the other services.
    pub fn shared(&self) -> Arc<C::Provider> {
        self.shared.clone()
    }

    /// Is this the same implementation object, including if it was registered
    /// under another ID? This says nothing about its selected dependencies.
    pub fn is_implementation(&self, implementation: &Arc<C::Provider>) -> bool {
        std::ptr::addr_eq(Arc::as_ptr(self.shared), Arc::as_ptr(implementation))
    }
}

/// Check a stored reference using the same case-sensitive registration
/// syntax as installed games, services and providers.
pub fn validate_id(id: &str) -> Result<(), String> {
    if !id.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    {
        return Err(format!("无效的注册 ID {id:?}"));
    }
    Ok(())
}
fn validate(id: &str, label: &str, description: &str) -> Result<(), String> {
    validate_id(id)?;
    if [label, description]
        .into_iter()
        .any(|s| s.is_empty() || s.trim() != s || s.contains(char::is_control))
    {
        return Err(format!("注册项 {id:?} 需要有效的标题和说明"));
    }
    Ok(())
}

/// Cheap immutable snapshots. Policy changes detach only the small registry,
/// not provider objects. No per-entity or per-column dynamic lookup is needed.
#[derive(Clone, Default)]
pub struct Games {
    entries: Arc<Vec<Game>>,
}

impl fmt::Debug for Games {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Games").field(&self.descriptors()).finish()
    }
}

impl Games {
    pub fn assemble(slots: &mut Slots<'_>) -> Result<Self, String> {
        Self::default().extend(slots)
    }

    /// Bind to this immutable installation. No environment variables or
    /// host-global defaults are read by the registry.
    pub fn bind_adapters(&self, slots: &mut Slots<'_>) -> Result<(), String> {
        for game in self.entries.iter() {
            if !game.bind.is_empty() {
                game.with_imports(|imports| {
                    for bind in &game.bind {
                        bind(self, imports, slots)?;
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    /// Add another set of plugins atomically, e.g. a desktop layout provider
    /// over the services a headless application already installed.
    pub fn extend(&self, slots: &mut Slots<'_>) -> Result<Self, String> {
        let games = slots.take::<Game>();
        let services = slots.take::<Service>();
        let providers = slots.take::<Provider>();
        if games.is_empty() && services.is_empty() && providers.is_empty() {
            return Ok(self.clone());
        }
        let mut next = self.clone();
        let entries = Arc::make_mut(&mut next.entries);
        for game in games {
            validate(&game.id, &game.label, &game.description)?;
            if entries.iter().any(|g| g.id == game.id) {
                return Err(format!("重复注册游戏 {}", game.id));
            }
            entries.push(game);
        }
        for service in services {
            let Contract { game, id, .. } = service.contract;
            validate(id, &service.label, &service.description)?;
            let owner = entries
                .iter_mut()
                .find(|g| g.id == game)
                .ok_or_else(|| format!("能力 {game}/{id} 缺少对应的游戏"))?;
            if owner.services.iter().any(|s| s.contract.id == id) {
                return Err(format!("重复注册能力 {game}/{id}"));
            }
            Arc::make_mut(&mut owner.services).push(service);
        }
        for provider in providers {
            let Contract {
                game,
                id,
                marker,
                compose,
            } = provider.contract;
            let info = &provider.info;
            validate(&info.id, &info.label, &info.description)?;
            if let Some(group) = &info.menu_group
                && (group.is_empty() || group.trim() != group || group.contains(char::is_control))
            {
                return Err(format!("注册项 {:?} 的菜单分组无效", info.id));
            }
            let (g, s) = next.locate(game, id)?;
            let entry = &mut Arc::make_mut(&mut next.entries)[g];
            let owner = &mut Arc::make_mut(&mut entry.services)[s];
            owner.contract.check(marker)?;
            if owner.providers.iter().any(|p| p.info.id == info.id) {
                return Err(format!("重复注册实现 {game}/{id}/{}", info.id));
            }
            if compose && provider.preferred {
                return Err(format!("叠加能力 {game}/{id} 不接受默认实现 {}", info.id));
            }
            if provider.preferred
                && let Some(previous) = owner.providers.iter().find(|p| p.preferred)
            {
                return Err(format!(
                    "能力 {game}/{id} 同时指定了默认实现 {} 和 {}",
                    previous.info.id, info.id
                ));
            }
            owner.providers.push(provider);
        }
        for game in Arc::make_mut(&mut next.entries) {
            game.check_services()?;
        }
        Ok(next)
    }

    fn position(&self, game: &str, capability: &str) -> Option<(usize, usize)> {
        let g = self.entries.iter().position(|g| g.id == game)?;
        let s = self.entries[g]
            .services
            .iter()
            .position(|s| s.contract.id == capability)?;
        Some((g, s))
    }

    fn locate(&self, game: &str, capability: &str) -> Result<(usize, usize), String> {
        self.position(game, capability).ok_or_else(|| {
            if self.entries.iter().any(|g| g.id == game) {
                format!("未注册能力 {game}/{capability}")
            } else {
                format!("未注册游戏 {game:?}")
            }
        })
    }

    fn service(&self, game: &str, capability: &str) -> Result<(&Game, &Service), String> {
        let (g, s) = self.locate(game, capability)?;
        Ok((&self.entries[g], &self.entries[g].services[s]))
    }

    /// Resolve an external address without invoking any plugin code.
    pub fn resolve(
        &self,
        game: &str,
        capability: &str,
        provider: Option<&str>,
    ) -> Result<&str, String> {
        let (_, service) = self.service(game, capability)?;
        Ok(&service.resolve(provider)?.info.id)
    }

    /// Optional optimization or editor. Absence, explicit-only policy or a
    /// disabled service means no default. A type mismatch is always an error.
    /// Use select for explicit requests, where absence must be diagnosed.
    pub fn preferred<C: Capability>(&self) -> Result<Option<Selected<'_, C>>, String> {
        let Some((g, s)) = self.position(C::GAME, C::ID) else {
            return Ok(None);
        };
        let service = &self.entries[g].services[s];
        service.contract.check(TypeId::of::<C>())?;
        if service.default_id().is_none() {
            return Ok(None);
        }
        self.select::<C>(None).map(Some)
    }

    pub fn select<C: Capability>(&self, provider: Option<&str>) -> Result<Selected<'_, C>, String> {
        let (game, service) = self.service(C::GAME, C::ID)?;
        service.contract.check(TypeId::of::<C>())?;
        Ok(service.bind(game, provider)?.typed())
    }

    /// Ordered alternatives for services whose contract supports trying
    /// more than one provider (e.g. physical layouts). A disabled service
    /// never exposes executable objects, even to an explicit request.
    pub fn alternatives<C: Capability>(&self) -> Result<Vec<Selected<'_, C>>, String> {
        let (game, service) = self.service(C::GAME, C::ID)?;
        service.contract.check(TypeId::of::<C>())?;
        service.check_enabled()?;
        Ok(service
            .active()
            .map(|provider| {
                Binding {
                    game,
                    service,
                    provider,
                }
                .typed()
            })
            .collect())
    }

    /// Bind all contributors of an additive contract once, before work starts.
    /// Missing contributions and a deliberate opt-out yield an empty list.
    /// A broken dependency or a name collision with a different marker must
    /// fail the whole request, even if the consumer could proceed without it.
    pub fn contributors<C: Capability>(&self) -> Result<Vec<Selected<'_, C>>, String> {
        if !C::COMPOSE {
            return Err(format!("能力 {}/{} 未声明可叠加", C::GAME, C::ID));
        }
        let Some((g, s)) = self.position(C::GAME, C::ID) else {
            return Ok(Vec::new());
        };
        let service = &self.entries[g].services[s];
        service.contract.check(TypeId::of::<C>())?;
        if service.preference == Preference::Disabled {
            return Ok(Vec::new());
        }
        if let Some(reason) = &service.load_error {
            return Err(reason.clone());
        }
        if service.providers.is_empty() {
            return Ok(Vec::new());
        }
        self.alternatives::<C>()
    }

    /// Probe a genuinely optional default, e.g. an acceleration path.
    /// Absence, explicit-only and disabled are all `None`. A mismatched SDK
    /// is still an error. For a user-requested provider use [Self::select].
    pub fn optional<C: Capability>(&self) -> Result<Option<Selected<'_, C>>, String> {
        let Some((g, s)) = self.position(C::GAME, C::ID) else {
            return Ok(None);
        };
        let service = &self.entries[g].services[s];
        service.contract.check(TypeId::of::<C>())?;
        service
            .default_id()
            .map(|id| service.bind(&self.entries[g], Some(id)).map(Binding::typed))
            .transpose()
    }

    /// Quarantine a failed optional installation. Never advertise a
    /// partially installed set as complete. Other services and the base
    /// document remain usable, and discovery retains the original reason.
    pub fn reject_group<C: Capability>(&mut self, reason: String) -> Result<(), String> {
        let (g, s) = self.locate(C::GAME, C::ID)?;
        self.entries[g].services[s]
            .contract
            .check(TypeId::of::<C>())?;
        let game = &mut Arc::make_mut(&mut self.entries)[g];
        Arc::make_mut(&mut game.services)[s].load_error = Some(reason);
        game.check_services()
    }

    /// Change only this host's preference. Validate before detaching so a
    /// rejected choice, or re-applying the same policy, preserves identity.
    pub fn set_preference(
        &mut self,
        game: &str,
        capability: &str,
        preference: Preference,
    ) -> Result<(), String> {
        let (g, s) = self.locate(game, capability)?;
        let service = &self.entries[g].services[s];
        // A failed group never publishes a partial provider list. A well-formed
        // preference for a missing member must preserve the installation fault
        // instead of turning it into an unrelated host-wide "unknown ID".
        let check_name = |id: &str| {
            if service.load_error.is_some() {
                validate_id(id)
            } else {
                service.named(id).map(|_| ())
            }
        };
        match &preference {
            Preference::Provider(id) => {
                check_name(id)?;
            }
            Preference::Contributors(ids) => {
                if !service.contract.compose || ids.is_empty() {
                    return Err(format!(
                        "能力 {game}/{capability} 需要非空且可叠加的实现列表"
                    ));
                }
                for id in ids {
                    check_name(id)?;
                }
            }
            _ => {}
        }
        if service.preference != preference {
            let entry = &mut Arc::make_mut(&mut self.entries)[g];
            Arc::make_mut(&mut entry.services)[s].preference = preference;
            // The validated graph and marker types have not changed.
            entry
                .check_services()
                .expect("preference cannot add a dependency");
        }
        Ok(())
    }

    /// In-process identity of the installation and choices, not a persisted
    /// revision. Matching wire IDs alone cannot establish this.
    pub fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.entries, &other.entries)
    }

    /// Installed game identities in discovery order. Enumerating slots does
    /// not materialize the provider descriptions or their input schemas.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|game| game.id.as_str())
    }

    /// Separate discovery from invocation, in per-slot installation order.
    pub fn descriptors(&self) -> Vec<GameDescriptor> {
        self.entries
            .iter()
            .map(|g| GameDescriptor {
                id: g.id.clone(),
                label: g.label.clone(),
                description: g.description.clone(),
                document: g.reader.as_ref().map(|reader| reader.descriptor(g)),
                capabilities: g
                    .services
                    .iter()
                    .map(|s| CapabilityDescriptor {
                        id: s.contract.id.into(),
                        label: s.label.clone(),
                        description: s.description.clone(),
                        default_provider: s.default_id().map(str::to_owned),
                        contributors: s.contract.compose.then(|| {
                            if s.check_enabled().is_err() {
                                return Vec::new();
                            }
                            s.active().map(|p| p.info.id.clone()).collect()
                        }),
                        unavailable: s.check_enabled().err(),
                        input_schema: s.operation.as_ref().map(|op| (op.schema)()),
                        write: s.operation.as_ref().and_then(document::Handler::write_mode),
                        providers: s.providers.iter().map(|p| p.info.clone()).collect(),
                    })
                    .collect(),
            })
            .collect()
    }
}
