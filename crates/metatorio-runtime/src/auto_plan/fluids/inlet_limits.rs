//! Report unsupported devices without repeating the generator or boiler
//! selection rules. An interval narrower than one degree is still usable.
use super::*;

fn inspect(
    store: &PrototypeStore,
    record: PrototypeRecord<'_>,
    selected: Option<&Mechanic>,
    mut report: impl FnMut(String),
) {
    if let Some(generator) = record.component::<BurnerGeneratorComponent>() {
        if selected.is_none()
            && let Err(reason) = metatorio_core::energy::validate_burner_generator(generator)
        {
            report(format!(
                "燃烧发电机 {} 未参与自动规划，{reason}。",
                record.name
            ));
        }
        return;
    }
    if let Some(b) = record.component::<BoilerComponent>()
        && let Some(reason) = boilers::working_limit(store, b, selected)
    {
        report(format!("锅炉 {} 的工质受限。{reason}。", record.name));
    }
    if let Some(g) = record.component::<GeneratorComponent>() {
        let carrier = match selected {
            Some(Mechanic::Generator(m)) => Some(m.fluid.as_str()),
            _ => None,
        };
        if let Err(reason) = inlets::generator(store, g, carrier) {
            report(format!("发电机 {} 未参与自动规划，{reason}。", record.name));
        }
    }
}

/// Check eligibility on the same surfaces as enumeration. The restriction also
/// affects locally produced fluids, including plants with no external inputs.
pub(super) fn candidate_limits(
    store: &PrototypeStore,
    access: &Accessibility,
    ignore_surface: bool,
    factory: Option<&crate::FactoryFrame>,
    notes: &mut Vec<String>,
) {
    for r in store.group(PrototypeGroup::Recipe) {
        if metatorio_tasks::check_cancelled().is_err() {
            return;
        }
        if let Err(reason) = r.recipe_inlets()
            && let Some(recipe) = r.component::<RecipeComponent>()
            && recipe_available(access, r, recipe)
        {
            notes.push(format!("{reason}，该配方未参与自动规划。"));
        }
    }
    // A provider can rule out a machine in several terrains or grades.
    // Emit each distinct restriction once, under the same site checks.
    let mut restricted = std::collections::HashMap::<_, BTreeSet<_>>::new();
    for (device, reason) in metatorio_core::Processes::active(store).limitations() {
        restricted.entry(device).or_default().insert(reason);
    }
    let mut environments = Vec::new();
    for r in store.group(PrototypeGroup::Entity) {
        if metatorio_tasks::check_cancelled().is_err() {
            return;
        }
        let mut report = |issue: String| {
            if !access.is_accessible(&Accessible::Entity(r.name.clone())) {
                return;
            }
            if environments.is_empty() {
                let mut add = |planet, surface| {
                    environments.push(SurfaceEnvironment::at(
                        store,
                        planet,
                        surface,
                        ignore_surface,
                    ));
                };
                if let Some(f) = factory {
                    add(
                        f.environment.planet.as_deref(),
                        f.environment.surface.as_deref(),
                    );
                } else {
                    for p in store.group(PrototypeGroup::Planet) {
                        if access.is_accessible(&Accessible::Planet(p.name.clone())) {
                            add(Some(p.identity().name.as_str()), None);
                        }
                    }
                    let (planet, surface) = crate::universe::environment_for(&Location::Space);
                    add(planet, surface);
                }
            }
            if environments
                .iter()
                .any(|e| buildable_on_surface(store, r, e))
            {
                notes.push(issue);
            }
        };
        if let Some(reasons) = restricted.get(r.name.as_str()) {
            for reason in reasons {
                report((*reason).to_owned());
            }
        }
        inspect(store, r, None, report);
    }
}

pub(crate) fn explain_inlets<'a>(
    description: &mut String,
    store: &PrototypeStore,
    active: impl Iterator<Item = &'a Mechanic>,
) {
    let mut issues = BTreeSet::new();
    for m in active {
        if metatorio_tasks::check_cancelled().is_err() {
            return;
        }
        if let Some(id) = m.references().machine
            && let Some(r) = store.entity(&id.id)
        {
            inspect(store, r, Some(m), |s| {
                issues.insert(s);
            });
        }
    }
    for issue in issues {
        description.push('\n');
        description.push_str(&issue);
    }
}
