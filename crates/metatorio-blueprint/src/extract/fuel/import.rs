//! A solved negative fuel balance can represent a real external source that
//! has no ItemFuel mechanic. Materialize only those watts, never a shortfall
//! inferred from rounding a burner count or a failed allocation.
use metatorio_core::{Context, DualVar, IdWithQuality, NORMAL_QUALITY};
use metatorio_data::{ItemComponent, PrototypeBaseComponent, store::PrototypeGroup};
use metatorio_runtime::solve::{FactoryFrame, FlowBalance};

use super::{ActiveRow, Port, Source};

#[derive(Debug)]
pub(super) struct Import {
    pub item: IdWithQuality,
    pub joules: f64,
}

pub(super) fn resolve<'a>(
    balance: &'a FlowBalance,
    factory: &FactoryFrame,
    rows: &[ActiveRow<'_>],
    ctx: &Context<'_>,
    demands: &[Port<'_>],
) -> Option<Port<'a, Source>> {
    let watts = -balance.amount;
    if !watts.is_finite() || watts <= 1e-6 {
        return None;
    }
    let (categories, burnt, exact) = match &balance.flow {
        DualVar::ItemFuel {
            category,
            has_burnt_result,
        } => (category, *has_burnt_result, true),
        DualVar::ItemFuelSupply {
            category,
            has_burnt_result,
        } => (category, *has_burnt_result, false),
        _ => return None,
    };
    let prototype = |id: &str| {
        ctx.prototype
            .get(PrototypeGroup::Item, id)?
            .component::<ItemComponent>()
    };
    let compatible = |p: &ItemComponent| {
        let energy = p.fuel_value().amount;
        energy.is_finite()
            && energy > 0.0
            && if exact {
                (burnt || p.burnt_result.is_empty())
                    && p.fuel_categories.iter().any(|c| categories.contains(c))
            } else {
                // Supply keys describe the entire category set, not just an
                // overlap. A substitute must be usable on precisely those edges.
                p.fuel_categories == *categories && burnt != p.burnt_result.is_empty()
            }
    };
    // Like the LP, allow an implicit import only on a genuinely unprovided
    // demand. Even an enabled provider solved at zero rules out free makeup.
    let explicit = factory
        .external_inputs
        .iter()
        .any(|i| i.flow == balance.flow);
    if !explicit
        && (factory.strict_source
            || !exact
            || factory.mechanics.iter().any(|m| {
                m.enabled
                    && super::converter_item(m.mechanic.components())
                        .and_then(|item| prototype(&item.id))
                        .is_some_and(compatible)
            }))
    {
        return None;
    }

    // Abstract imports carry no multiplier. A solved burner may only
    // receive neutral material here, even when a cheaper fuel exists.
    let neutral_only = demands.iter().any(|d| {
        d.reserved.is_some() && d.available() > 0. && d.compatible(categories, burnt, exact)
    });
    let candidate = |item: &IdWithQuality| {
        let p = prototype(&item.id)?;
        // Don't introduce an unmodelled spent product, consume an internal
        // product, or change a target expression by choosing its material.
        if !compatible(p)
            || !p.burnt_result.is_empty()
            || neutral_only && p.fuel_emissions_multiplier != 1.
        {
            return None;
        }
        let key = DualVar::Item(item.clone());
        if rows
            .iter()
            .flat_map(|r| &r.flows)
            .any(|f| f.get(&key).is_some_and(|&v| v > 0.))
            || factory.targets.iter().any(|t| t.flow == key)
            || factory
                .target_expressions
                .iter()
                .flat_map(|e| e.active_terms())
                .any(|t| t.flow == key)
        {
            return None;
        }
        Some(Import {
            item: item.clone(),
            joules: p.fuel_value().amount,
        })
    };
    let selected = factory
        .external_inputs
        .iter()
        .filter_map(|input| {
            let DualVar::Item(id) = &input.flow else {
                return None;
            };
            let fuel = candidate(id)?;
            Some((input.penalty / fuel.joules, fuel))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, f)| f)
        .or_else(|| candidate(&IdWithQuality::new("coal", NORMAL_QUALITY)))
        .or_else(|| {
            // No implicit ranking among mod-specific fuels. Use a unique
            // visible, compatible choice (e.g. nutrients) or ask for one.
            let mut choices = ctx
                .prototype
                .group(PrototypeGroup::Item)
                .filter(|r| {
                    !r.component::<PrototypeBaseComponent>()
                        .is_some_and(|p| p.hidden)
                })
                .filter_map(|r| candidate(&IdWithQuality::new(&r.name, NORMAL_QUALITY)));
            let only = choices.next()?;
            choices.next().is_none().then_some(only)
        })?;
    Some(Port {
        row: Source::Import {
            fuel: selected,
            exact,
        },
        categories,
        burnt,
        watts,
        reserved: None,
    })
}
