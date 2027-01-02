//! Bind per-project operating points to an immutable prototype installation.
//! The World owns inputs, never a copy of the compiled graph or the dump.
use super::*;
use metatorio_factorio_catalog::processes::ProjectPlans;

#[derive(Debug, Clone)]
struct Compiled {
    base: StoreIdentity,
    store: Arc<PrototypeStore>,
}

/// Retain at most the last compiled instance per live project. Old history
/// checkpoints carry only their source, not every reachability graph.
#[derive(Debug, Default)]
pub(super) struct Cache(Mutex<HashMap<ProjectId, Compiled>>);

impl Cache {
    pub(super) fn fork(&self) -> Self {
        Self(Mutex::new(self.0.lock().unwrap().clone()))
    }

    pub(super) fn clear(&mut self) {
        self.0.get_mut().unwrap().clear();
    }
    pub(super) fn remove(&mut self, project: ProjectId) {
        self.0.get_mut().unwrap().remove(&project);
    }
}

impl Runtime {
    pub fn context_arc(&self, project: ProjectId) -> Result<Arc<PrototypeStore>, RuntimeError> {
        let (_, base, _) = self.installed(self.state.project_context(project)?)?;
        self.project_store(project, base.store.clone())
    }

    fn plans(&self, project: ProjectId) -> Option<&ProjectPlans> {
        self.state.read_project(project)?.process_plans()
    }

    pub(super) fn project_store(
        &self,
        project: ProjectId,
        base: Arc<PrototypeStore>,
    ) -> Result<Arc<PrototypeStore>, RuntimeError> {
        self.project_catalogs
            .resolve(project, base, self.plans(project))
    }
}

impl Cache {
    pub(super) fn resolve(
        &self,
        project: ProjectId,
        base: Arc<PrototypeStore>,
        plans: Option<&ProjectPlans>,
    ) -> Result<Arc<PrototypeStore>, RuntimeError> {
        let Some(plans) = plans else { return Ok(base) };
        let identity = StoreIdentity::of(&base);
        if let Some(entry) = self.0.lock().unwrap().get(&project)
            && entry.base == identity
            && entry
                .store
                .resource::<ProjectPlans>()
                .is_some_and(|p| p.same_instance(plans))
        {
            return Ok(entry.store.clone());
        }
        let store = Arc::new(plans.compile(&base).map_err(RuntimeError::InvalidValue)?);
        self.0.lock().unwrap().insert(
            project,
            Compiled {
                base: identity,
                store: store.clone(),
            },
        );
        Ok(store)
    }
}
impl Runtime {
    pub(super) fn configure(
        &mut self,
        project: ProjectId,
        message: AppMessage,
    ) -> Result<DispatchResult, RuntimeError> {
        let AppMessage::Project {
            action: ProjectAction::ConfigureProcesses { provider, plan, .. },
            ..
        } = &message
        else {
            unreachable!()
        };
        let (_, installed, _) = self.installed(self.state.project_context(project)?)?;
        let base = installed.store.clone();
        let previous = self.plans(project).cloned().unwrap_or_default();
        let next = previous
            .with(provider.clone(), plan.clone())
            .map_err(RuntimeError::InvalidValue)?;
        if previous.same_instance(&next) {
            // Placing a row from an already committed configuration needs no
            // new inventory. Keep the same compiled store and cache identity.
            let store = self.project_store(project, base)?;
            return self
                .state
                .dispatch_in(message, Some(&store), self.active_context.as_deref());
        }
        let store = if next.is_empty() {
            base.clone()
        } else {
            Arc::new(next.compile(&base).map_err(RuntimeError::InvalidValue)?)
        };
        let result =
            self.state
                .dispatch_in(message, Some(&store), self.active_context.as_deref())?;
        if next.is_empty() {
            self.project_catalogs.remove(project);
        } else {
            self.project_catalogs.0.get_mut().unwrap().insert(
                project,
                Compiled {
                    base: StoreIdentity::of(&base),
                    store,
                },
            );
        }
        Ok(result)
    }
}
