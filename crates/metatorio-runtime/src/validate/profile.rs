//! A force decision removes known choices. Keep arbitrary missing-mod
//! drafts editable and never translate their recorded IDs to a successor.
use super::{
    DualVar, Fuel, LocalActivity, MechanicId, PrototypeGroup, PrototypeStore, RuntimeError,
};
use metatorio_core::{Accessible, LocatedMechanic, ModuleConfig};

pub(super) fn retired(store: &PrototypeStore, group: PrototypeGroup, name: &str) -> Option<String> {
    let status = store.retired(group, name)?;
    match group {
        PrototypeGroup::Recipe if status == metatorio_data::store::Retired::Disabled => {
            Some(format!("当前规则已禁用配方 {name}，请核对后重新选择"))
        }
        PrototypeGroup::Recipe => store
            .recipe_replacement(name)
            .map(|to| format!("当前规则已将配方 {name} 替换为 {to}，请核对后重新选择")),
        PrototypeGroup::Entity if status == metatorio_data::store::Retired::ScriptOnly => {
            Some(format!("插件塔 {name} 由脚本管理，不能手工放置"))
        }
        PrototypeGroup::Entity => store
            .replacement(group, name)
            .map(|to| format!("当前规则已将设备 {name} 替换为 {to}，请核对后重新选择")),
        PrototypeGroup::Item if status == metatorio_data::store::Retired::ScriptOnly => {
            Some(format!("插件 {name} 由脚本管理，不能作为普通物品使用"))
        }
        _ => None,
    }
}

pub(super) fn retired_fixed_recipe(store: &PrototypeStore, machine: &str) -> Option<String> {
    let assembler = store
        .entity(machine)?
        .component::<metatorio_data::AssemblingMachineComponent>()?;
    let issue = retired(store, PrototypeGroup::Recipe, &assembler.fixed_recipe)?;
    Some(format!("设备 {machine} 的固定配方已失效。{issue}"))
}

pub(super) fn check_milestone(
    store: &PrototypeStore,
    node: &Accessible,
) -> Result<(), RuntimeError> {
    let issue = match node {
        Accessible::Recipe(name) => retired(store, PrototypeGroup::Recipe, name),
        Accessible::Entity(name) => retired(store, PrototypeGroup::Entity, name),
        Accessible::Item(name) => retired(store, PrototypeGroup::Item, name),
        _ => None,
    };
    if let Some(issue) = issue {
        return Err(RuntimeError::InvalidValue(issue));
    }
    Ok(())
}

pub(super) fn retired_config(store: &PrototypeStore, config: &ModuleConfig) -> Option<String> {
    store.profile_id()?;
    let item = |name: &str| retired(store, PrototypeGroup::Item, name);
    config
        .modules
        .iter()
        .find_map(|id| item(&id.id))
        .or_else(|| {
            config.beacons.iter().find_map(|b| {
                retired(store, PrototypeGroup::Entity, &b.beacon.id)
                    .or_else(|| b.modules.iter().find_map(|(id, _)| item(&id.id)))
            })
        })
}

fn row_issue(
    store: &PrototypeStore,
    refs: metatorio_core::mechanic::MechanicRefs<'_>,
) -> Option<String> {
    store.profile_id()?;
    if let (Some(recipe), Some(machine)) = (refs.recipe, refs.machine)
        && !recipe.id.is_empty()
        && let Some(issue) = retired(store, PrototypeGroup::Recipe, &recipe.id)
            .or_else(|| retired_fixed_recipe(store, &machine.id))
    {
        return Some(issue);
    }
    if let Some(issue) = refs
        .silo
        .and_then(|id| retired(store, PrototypeGroup::Entity, id))
    {
        return Some(issue);
    }
    for id in [refs.machine, refs.accumulator].into_iter().flatten() {
        if let Some(issue) = retired(store, PrototypeGroup::Entity, &id.id) {
            return Some(issue);
        }
    }
    let fuel = match refs.fuel {
        Some(Fuel::Item { item }) => Some(item),
        _ => None,
    };
    for id in [refs.item, fuel].into_iter().flatten() {
        if let Some(issue) = retired(store, PrototypeGroup::Item, &id.id) {
            return Some(issue);
        }
    }
    let config = refs.modules?;
    retired_config(store, config).or_else(|| {
        metatorio_core::modules::check_beacon_channels(store, &refs.machine?.id, &config.beacons)
            .err()
    })
}

fn row_result(
    id: impl Into<Option<MechanicId>>,
    issue: Option<String>,
) -> Result<(), RuntimeError> {
    if let Some(issue) = issue {
        return Err(RuntimeError::InvalidValue(match id.into() {
            Some(id) => format!("机制 #{}：{issue}", id.0),
            None => issue,
        }));
    }
    Ok(())
}

/// Check a projected context before discarding idle loads. This checks
/// only force restrictions, not general machine compatibility. Pass None
/// if the caller supplies its own row identifier in diagnostics.
pub fn check_profile_row(
    store: &PrototypeStore,
    id: impl Into<Option<MechanicId>>,
    row: &LocalActivity,
) -> Result<(), RuntimeError> {
    check_refs(store, id, row.references())
}

pub(super) fn check_refs(
    store: &PrototypeStore,
    id: impl Into<Option<MechanicId>>,
    refs: metatorio_core::mechanic::MechanicRefs<'_>,
) -> Result<(), RuntimeError> {
    row_result(id, row_issue(store, refs))
}

pub(crate) fn check_located_profile_row(
    store: &PrototypeStore,
    id: impl Into<Option<MechanicId>>,
    row: &LocatedMechanic,
) -> Result<(), RuntimeError> {
    match row {
        LocatedMechanic::Local(local) => check_profile_row(store, id, &local.mechanic),
        LocatedMechanic::Cargo(m) => row_result(id, cargo_issue(store, &m.location, &m.item)),
    }
}

fn cargo_issue(
    store: &PrototypeStore,
    location: &metatorio_core::Location,
    item: &metatorio_core::IdWithQuality,
) -> Option<String> {
    super::physical_cargo(Some(store), location, item)
        .err()
        .map(|e| e.to_string())
}

pub(crate) fn check_profile_content(
    store: &PrototypeStore,
    row: crate::state::read::ReadRow<'_>,
) -> Result<(), RuntimeError> {
    use crate::state::read::ReadContent;
    let issue = match row.content {
        ReadContent::Local(local) => row_issue(store, local.references()),
        ReadContent::Cargo(_, item) => {
            cargo_issue(store, row.location.expect("cargo location"), item)
        }
    };
    row_result(row.id, issue)
}
// Check original terms before they can cancel or become a free source.
// Only known restrictions matter: an unrelated missing mod remains editable.
fn check_flows<'a>(
    store: &PrototypeStore,
    flows: impl Iterator<Item = &'a DualVar>,
) -> Result<(), RuntimeError> {
    let restricted = store.restrictions().is_some();
    for flow in flows {
        let issue = match flow {
            DualVar::Fluid { name, temperature } => super::fluid_issue(store, name, *temperature),
            _ if !restricted => None,
            DualVar::Entity(id) => retired(store, PrototypeGroup::Entity, &id.id),
            DualVar::Item(id) => retired(store, PrototypeGroup::Item, &id.id),
            DualVar::VirtualScience(name) => retired(store, PrototypeGroup::Item, name),
            _ => None,
        };
        if let Some(issue) = issue {
            let mut diagnostic = crate::Diagnostic::new("invalid-flow", issue);
            diagnostic.flows.push(flow.clone());
            return Err(RuntimeError::Diagnostic(Box::new(diagnostic)));
        }
    }
    Ok(())
}

/// Validate the original World before a plan can discard rows or
/// replace their IDs. Scope restrictions also apply to cancelling terms.
pub(crate) fn scope_profile(
    store: &PrototypeStore,
    scope: crate::state::read::ReadScope<'_>,
    preserve: bool,
) -> Result<(), RuntimeError> {
    let targets = (0..scope.target_count()).map(|i| scope.target(i).1);
    let prices = (0..scope.external_input_count()).map(|i| scope.external_input(i).1);
    let terms = (0..scope.expression_count()).flat_map(|i| {
        scope
            .terms(i)
            .filter_map(|(_, flow, c)| (c != 0.).then_some(flow))
    });
    check_flows(store, targets.chain(prices).chain(terms))?;
    if preserve && store.restrictions().is_some() {
        for row in scope.rows().filter(|r| r.enabled) {
            check_profile_content(store, row)?;
        }
    }
    Ok(())
}

/// A blueprint can be given an already solved, sparse status. Validate
/// the original document before trusting the surviving production rows.
pub fn check_profile_factory(
    store: &PrototypeStore,
    factory: &crate::FactoryFrame,
) -> Result<(), RuntimeError> {
    factory_profile(store, factory, true, &[])?;
    if store.restrictions().is_some() {
        super::validate_budgets(store, &factory.budgets, false)?;
    }
    Ok(())
}

// Candidate exports and publications may bypass the solver. Check original
// IDs before enumeration renumbers them, or writeback allocates new IDs.
pub(crate) fn factory_profile(
    store: &PrototypeStore,
    factory: &crate::FactoryFrame,
    preserve: bool,
    plan: &[LocalActivity],
) -> Result<(), RuntimeError> {
    check_flows(store, factory.balance_keys())?;
    if store.restrictions().is_some() {
        if preserve {
            for e in factory.mechanics.iter().filter(|e| e.enabled) {
                check_profile_row(store, e.id, &e.mechanic)?;
            }
        }
        for row in plan {
            check_profile_row(store, None, row)?;
        }
    }
    Ok(())
}

pub(crate) fn universe_profile(
    store: &PrototypeStore,
    universe: &crate::UniverseFrame,
    preserve: bool,
    plan: &[LocatedMechanic],
) -> Result<(), RuntimeError> {
    check_flows(store, universe.balance_keys().map(|key| &key.flow))?;
    if store.restrictions().is_some() {
        if preserve {
            for e in universe.mechanics.iter().filter(|e| e.enabled) {
                check_located_profile_row(store, e.id, &e.mechanic)?;
            }
        }
        for row in plan {
            check_located_profile_row(store, None, row)?;
        }
    }
    Ok(())
}
