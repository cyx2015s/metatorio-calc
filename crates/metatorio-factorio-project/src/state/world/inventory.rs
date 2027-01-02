//! A project edit may remove a location or a working point used elsewhere.
//! Check authored references, including disabled rows, dormant expression
//! terms and settings currently shadowed in every factory.
use super::*;
use crate::settings::{Setting, fields};
use metatorio_factorio_catalog::processes::ProcessPlan;
use metatorio_factorio_model::validate::{validate_budgets, validate_location, validate_resource};
use std::sync::Arc;

impl Edit<'_> {
    /// Staged by the runtime against the same base catalog that will be
    /// used after commit. Clearing the final source also removes the component.
    pub(in crate::state) fn configure_processes(
        &mut self,
        id: Entity,
        provider: &str,
        plan: Option<Arc<ProcessPlan>>,
        store: &PrototypeStore,
    ) -> Result<bool, RuntimeError> {
        let previous = self
            .ecs()
            .get::<rows::ProjectPlans>(id)
            .cloned()
            .unwrap_or_default();
        let next = previous
            .with(provider.to_owned(), plan)
            .map_err(RuntimeError::InvalidValue)?;
        if previous.same_instance(&next) {
            return Ok(false);
        }
        let installed = store.resource::<rows::ProjectPlans>();
        if installed != (!next.is_empty()).then_some(&next) {
            return Err(RuntimeError::InvalidOperation(
                "请先使用项目绑定的原型编译生产扩展",
            ));
        }
        if previous.get(provider).is_some() {
            check_references(&self.world, id, provider, store)?;
        }
        if let Some(compiled) = installed {
            self.world.w.insert(id, compiled.clone());
        } else {
            self.world.w.remove::<rows::ProjectPlans>(id);
        }
        invalidate_inventory(&mut self.world.w, id, self.rev);
        Ok(true)
    }
}

fn check_references(
    document: &DocumentWorld,
    project: Entity,
    provider: &str,
    store: &PrototypeStore,
) -> Result<(), RuntimeError> {
    let w = &document.w;
    let belongs = |site: &Location| {
        site.custom_id()
            .is_some_and(|id| id.namespace() == provider)
    };
    for owner in std::iter::once(project).chain(nodes::<FactoryId>(w, project)) {
        if let Some(Setting::Own(filters)) = w.get::<Setting<fields::ProcessFilters>>(owner) {
            metatorio_factorio_model::process_filters::resolve(
                store,
                filters.iter().filter(|f| f.provider == provider),
            )?;
        }
        if let Some(Setting::Own(edges)) = w.get::<Setting<fields::Connections>>(owner) {
            for edge in edges.iter().filter(|e| {
                e.relation.namespace() == provider || belongs(&e.from) || belongs(&e.to)
            }) {
                edge.validate(store).map_err(RuntimeError::InvalidValue)?;
            }
        }
        if let Some(Setting::Own(links)) = w.get::<Setting<fields::OrbitalLinks>>(owner) {
            for site in links
                .as_ref()
                .iter()
                .flatten()
                .flat_map(|l| [&l.ground, &l.platform])
                .filter(|l| belongs(l))
            {
                validate_location(Some(store), site)?;
            }
        }
    }
    for owner in nodes::<FactoryId>(w, project) {
        let scope = read::ReadScope::at(document, owner);
        let default = scope.factory_environment().default_location();
        let check = |site: &Location| {
            if belongs(site) {
                validate_location(Some(store), site).map_err(|_| {
                    RuntimeError::InvalidValue(format!(
                        "工厂「{}」仍在使用地点 {site}，请保留该站点或先移除相关引用",
                        scope.name()
                    ))
                })?;
            }
            Ok::<_, RuntimeError>(())
        };
        if let Some(site) = &default {
            check(site)?;
        }
        for (position, row) in scope.rows().enumerate() {
            let fields = row.content;
            for site in row.location.into_iter().chain(fields.peer) {
                check(site)?;
            }
            if fields.process.is_some_and(|k| k.provider == provider) {
                metatorio_core::expand::validate_instance(
                    store,
                    fields,
                    row.location.or(default.as_ref()),
                )
                .map_err(|reason| {
                    RuntimeError::InvalidValue(format!(
                        "工厂「{}」的第 {} 行仍在使用该生产方式，请先调整该行。{reason}",
                        scope.name(),
                        position + 1
                    ))
                })?;
            }
        }
        for resource in flows::resources(w, owner) {
            if let Some(site) = &resource.location {
                check(site)?;
            }
            if resource
                .flow
                .get::<metatorio_core::ResourceId>()
                .is_some_and(|id| id.namespace() == provider)
                || resource
                    .dimensions
                    .iter()
                    .any(|a| a.axis.namespace() == provider)
            {
                validate_resource(Some(store), resource)?;
            }
        }
        validate_budgets(store, scope.budgets())?;
    }
    Ok(())
}
