use super::*;

/// An input declaration remains in the problem even when a particular
/// machine cannot consume it. Surface this distinction on either solve outcome.
pub(crate) fn planning_notices<'a>(
    store: &PrototypeStore,
    access: &Accessibility,
    ignore_surface: bool,
    factory: Option<&crate::FactoryFrame>,
    balances: impl Iterator<Item = (Option<&'a Location>, &'a DualVar)>,
    selected: impl Iterator<Item = &'a Mechanic>,
) -> Vec<String> {
    let mut notes = Vec::new();
    inlet_limits::candidate_limits(store, access, ignore_surface, factory, &mut notes);
    let mut checked = std::collections::HashSet::new();
    for (location, supply) in balances {
        if metatorio_solver::control::check_cancelled().is_err() {
            return notes;
        }
        let (kind, filter) = match supply {
            DualVar::FluidHeat { filter } => ("流体热量", filter),
            DualVar::FluidFuel { filter } => ("流体燃料", filter),
            _ => continue,
        };
        if !checked.insert((location, supply)) {
            continue;
        }
        let (planet, surface) = if let Some(here) = location {
            if here
                .planet_name()
                .is_some_and(|p| !access.is_accessible(&Accessible::Planet(p.into())))
            {
                continue;
            }
            crate::universe::environment_for(here)
        } else if let Some(f) = factory {
            (
                f.environment.planet.as_deref(),
                f.environment.surface.as_deref(),
            )
        } else {
            (None, None)
        };
        let environment = SurfaceEnvironment::at(store, planet, surface, ignore_surface);
        let inputs = LocalInputs {
            abstract_balance: vec![supply],
            ..Default::default()
        };
        let affected: Vec<_> = store
            .group(PrototypeGroup::Entity)
            .filter_map(|r| {
                let s = source(r)?;
                (inputs.has_abstract_balance(s)
                    && !lossless(store, s)
                    && access.is_accessible(&Accessible::Entity(r.name.clone()))
                    && buildable_on_surface(store, r, &environment))
                .then_some(r.identity().name.as_str())
            })
            .collect();
        if !affected.is_empty() {
            let prefix = location.map(|x| format!("{x} · ")).unwrap_or_default();
            let name = if filter.is_empty() {
                "不限流体"
            } else {
                filter.as_str()
            };
            let message = format!(
                "{prefix}抽象外供或目标中的{kind}（{name}）无法表达流量、温区、排放或废液差异。{} 的自动候选需要具体流体，请提供相应流体及温度。",
                affected.join("、")
            );
            if !notes.contains(&message) {
                notes.push(message);
            }
        }
    }
    let mut inferred = BTreeSet::new();
    let mut anonymous = BTreeSet::new();
    for m in selected {
        if metatorio_solver::control::check_cancelled().is_err() {
            return notes;
        }
        let refs = m.references();
        let Some(id) = refs.machine else { continue };
        let Some(s) = store.entity(&id.id).and_then(source) else {
            continue;
        };
        if refs.fuel.is_none() {
            if !lossless(store, s) {
                anonymous.insert(id.id.as_str());
            }
        } else if !s.scale_fluid_usage.unwrap_or(false) && s.fluid_usage_per_tick == 0. {
            inferred.insert(id.id.as_str());
        }
    }
    if !inferred.is_empty() {
        notes.push(format!(
            "{} 未声明每刻流量，也未明确启用按需缩放。当前按功率需求计算流量，游戏可能从原型推导固定流量，尚未核验。",
            inferred.into_iter().collect::<Vec<_>>().join("、")
        ));
    }
    if !anonymous.is_empty() {
        notes.push(format!(
            "{} 保留了手工未选流体的配置，按抽象能源核算。请指定实际流体以核对流量、温区、废液和排放。",
            anonymous.into_iter().collect::<Vec<_>>().join("、")
        ));
    }
    notes
}
