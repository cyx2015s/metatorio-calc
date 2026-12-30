//! Project the planned recipe rates onto internal materials. Transport
//! and disposal are relaxed. Each other recipe and external source is
//! limited to its scheduled load. No new sinks or ingredients are added.
use super::{Receiver, signal};
use metatorio_blueprint::FactoryPlan;
use metatorio_blueprint::extract::BranchSpec;
use metatorio_solver::{
    lp::solve_lp,
    lp_model::{Constraint, Expression, ProblemVariables, Variable, variable},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Serialize)]
pub(super) struct Limits {
    pub target_fraction: f64,
    /// Two separate LP optima, not one simultaneously feasible solution.
    pub minimum_use_per_sec: f64,
    pub maximum_loss_per_sec: f64,
}

/// Products from a planned self-return can only feed the same material
/// pool. A multi-product recycler remains a producer in the LP, even if
/// it is called a recycler. Its other products can constrain the answer.
fn loss_fraction(b: &BranchSpec, key: &str, rate: f64) -> Option<f64> {
    if !b.fluid_inputs.is_empty()
        || !b.fluid_outputs.is_empty()
        || b.item_inputs.len() != 1
        || b.item_outputs.iter().any(|(k, _)| signal(k) != key)
    {
        return None;
    }
    let retained: f64 = b.item_outputs.iter().map(|(_, r)| r).sum();
    (retained >= 0. && retained < rate).then_some(1. - retained / rate)
}

pub(super) fn consumers(plan: &FactoryPlan, key: &str) -> Vec<Receiver> {
    plan.branches
        .iter()
        .enumerate()
        .filter_map(|(index, b)| {
            let rate: f64 = b
                .item_inputs
                .iter()
                .filter(|(k, _)| signal(k) == key)
                .map(|(_, r)| r)
                .sum();
            (rate > 0.).then(|| Receiver {
                branch: index,
                recipe: b.recipe.clone(),
                planned_per_sec: rate,
                loss_fraction: loss_fraction(b, key, rate),
            })
        })
        .collect()
}

// Avoid conflating a fluid with a solid of the same name. A generated
// plan already has one resolved temperature network per fluid.
#[derive(Eq, PartialEq, Ord, PartialOrd)]
enum Resource {
    Item(String),
    Fluid(String),
}

/// Keep ordinary production within the branch loads of the solved plan.
/// Net sinks can run faster to measure the slack available to disposal,
/// without allowing an arbitrarily fast upstream recipe to create it.
struct Model {
    vars: ProblemVariables,
    constraints: Vec<Constraint>,
    fraction: Variable,
    loads: Vec<Variable>,
    drains: BTreeMap<String, Variable>,
}

impl Model {
    fn new(plan: &FactoryPlan, relief: &BTreeSet<String>) -> Self {
        use Resource::{Fluid, Item};
        let mut vars = ProblemVariables::new();
        let fraction = vars.add(variable().min(0.).max(1.));
        let mut rows = BTreeMap::<Resource, Expression>::new();
        let mut loads = Vec::new();
        for b in &plan.branches {
            let disposal = matches!(b.item_inputs.as_slice(), [(k,r)] if loss_fraction(b,&signal(k),*r).is_some());
            let mut def = variable().min(0.);
            if !disposal {
                def = def.max(1.);
            }
            let load = vars.add(def);
            loads.push(load);
            for (name, r) in &b.item_inputs {
                *rows.entry(Item(signal(name))).or_default() -= *r * load;
            }
            for (name, r) in &b.item_outputs {
                *rows.entry(Item(signal(name))).or_default() += *r * load;
            }
            for (name, r) in &b.fluid_inputs {
                *rows.entry(Fluid(name.clone())).or_default() -= *r * load;
            }
            for (name, r) in &b.fluid_outputs {
                *rows.entry(Fluid(name.clone())).or_default() += *r * load;
            }
        }
        for (name, r) in &plan.external_items {
            *rows.entry(Item(signal(name))).or_default() += vars.add(variable().min(0.).max(*r));
        }
        for (name, r) in &plan.external_fluids {
            *rows.entry(Fluid(name.clone())).or_default() += vars.add(variable().min(0.).max(*r));
        }
        for (name, r) in &plan.target_outputs {
            let k = match name.strip_prefix("fluid:") {
                Some(s) => Fluid(s.into()),
                None => Item(signal(name)),
            };
            *rows.entry(k).or_default() -= *r * fraction;
        }
        for (name, r) in &plan.terrain_demand_items {
            *rows.entry(Item(signal(name))).or_default() -= *r * fraction;
        }
        for (name, r) in &plan.terrain_demand_fluids {
            *rows.entry(Fluid(name.clone())).or_default() -= *r * fraction;
        }
        for (name, _) in &plan.overflow_items {
            *rows.entry(Item(signal(name))).or_default() -= vars.add(variable().min(0.));
        }
        for (name, _) in &plan.overflow_fluids {
            *rows.entry(Fluid(name.clone())).or_default() -= vars.add(variable().min(0.));
        }
        let mut drains = BTreeMap::new();
        for name in relief {
            let drain = vars.add(variable().min(0.));
            *rows.entry(Item(name.clone())).or_default() -= drain;
            drains.insert(name.clone(), drain);
        }
        let constraints = rows.into_values().map(|row| row.eq(0.)).collect();
        Self {
            vars,
            constraints,
            fraction,
            loads,
            drains,
        }
    }

    fn use_of(&self, receivers: &[Receiver]) -> Expression {
        let mut draw = Expression::default();
        for r in receivers.iter().filter(|r| r.loss_fraction.is_none()) {
            draw += r.planned_per_sec * self.loads[r.branch];
        }
        draw
    }

    fn solve(self, objective: Expression, maximise: bool) -> Result<f64, String> {
        let sign = if maximise { -1. } else { 1. };
        let solution = solve_lp(sign * objective.clone(), self.constraints, self.vars)
            .map_err(|e| format!("flow LP: {e:?}"))?;
        let value = objective
            .linear_coefficients()
            .map(|(var, c)| c * solution.value(var))
            .sum::<f64>();
        if !value.is_finite() || value < -1e-6 {
            return Err("invalid flow projection".into());
        }
        Ok(value.max(0.))
    }
}

pub(super) fn limits(
    plan: &FactoryPlan,
    relief: &BTreeSet<String>,
    key: &str,
    target_fraction: f64,
) -> Result<Limits, String> {
    let receivers = consumers(plan, key);
    let fixed = || {
        let mut model = Model::new(plan, relief);
        model
            .constraints
            .push(Expression::from(model.fraction).eq(target_fraction));
        model
    };
    let m = fixed();
    let gross = m.use_of(&receivers);
    let minimum_use_per_sec = m.solve(gross, false)?;
    let m = fixed();
    let mut loss = Expression::default();
    for r in &receivers {
        if let Some(f) = r.loss_fraction {
            loss += (r.planned_per_sec * f) * m.loads[r.branch];
        }
    }
    if let Some(&drain) = m.drains.get(key) {
        loss += drain;
    }
    Ok(Limits {
        target_fraction,
        minimum_use_per_sec,
        maximum_loss_per_sec: m.solve(loss, true)?,
    })
}

/// Fractions of *all* requested outputs attainable in the same LP. These
/// are fixed-observation scenarios, not estimates of realised deliveries.
/// Releasing the caps on one item does not remove other constraints.
#[derive(Debug, Serialize)]
pub(super) struct Joint {
    by_receiver: f64,
    pooled_use: f64,
    stock_neutral: Option<f64>,
    retain_auxiliary: Option<f64>,
    release_receiver_limits: BTreeMap<String, f64>,
}

pub(super) fn joint(
    plan: &FactoryPlan,
    relief: &BTreeSet<String>,
    items: &BTreeMap<String, super::Projection>,
    reports: &BTreeMap<&str, super::history::Report>,
) -> Result<BTreeMap<&'static str, Joint>, String> {
    use super::history::Window;
    type Select = fn(&super::history::Report) -> Option<&Window>;
    let mut out = BTreeMap::new();
    let periods: [(&str, Select); 4] = [
        ("first", |r| Some(&r.first)),
        ("second", |r| Some(&r.second)),
        ("sustain", |r| r.sustain.as_ref()),
        ("post_warmup", |r| Some(&r.post_warmup)),
    ];
    for (label, select) in periods {
        if !reports.values().any(|r| select(r).is_some()) {
            continue;
        }
        // Keep one common time base and one set of loads, even when
        // several measurements describe inputs of the same machine.
        let run = |omit: Option<&str>,
                   pooled: Option<fn(&Window) -> Option<f64>>|
         -> Result<Option<f64>, String> {
            let mut m = Model::new(plan, relief);
            for (&k, report) in reports {
                if Some(k) == omit {
                    continue;
                }
                let w = select(report).ok_or("mismatched flow windows")?;
                let receivers = &items[k].receivers;
                if receivers.iter().all(|r| r.loss_fraction.is_some()) {
                    continue;
                }
                if let Some(cap) = pooled {
                    let Some(rate) = cap(w) else { return Ok(None) };
                    m.constraints.push(m.use_of(receivers).leq(rate));
                } else {
                    for (r, actual) in receivers.iter().zip(&w.receivers) {
                        if r.loss_fraction.is_none() {
                            m.constraints.push(
                                (r.planned_per_sec * m.loads[r.branch]).leq(actual.used_per_sec),
                            );
                        }
                    }
                }
            }
            let objective = m.fraction.into();
            m.solve(objective, true).map(Some)
        };
        let by_receiver = run(None, None)?.unwrap();
        let pooled_use = run(None, Some(|w| Some(w.useful_per_sec)))?.unwrap();
        let mut release_receiver_limits = BTreeMap::new();
        if by_receiver < 1. - 1e-6 {
            for &k in reports.keys() {
                let fraction = run(Some(k), None)?.unwrap();
                if fraction > by_receiver + 1e-6 {
                    release_receiver_limits.insert(k.to_owned(), fraction);
                }
            }
        }
        let stock_neutral = run(None, Some(|w| w.pooled.max_without_stock_depletion_per_sec))?;
        let retain_auxiliary = run(
            None,
            Some(|w| w.retain_auxiliary.max_without_stock_depletion_per_sec),
        )?;
        out.insert(
            label,
            Joint {
                by_receiver,
                pooled_use,
                stock_neutral,
                retain_auxiliary,
                release_receiver_limits,
            },
        );
    }
    Ok(out)
}

#[cfg(all(test, feature = "highs"))]
mod tests {
    use super::*;

    fn row(index: usize, input: (&str, f64), output: (&str, f64)) -> BranchSpec {
        serde_json::from_value(serde_json::json!({
            "index":index,"recipe":"unit","recipe_quality":"normal","machine":"press","machine_quality":"normal",
            "exact_machines":1.0,"machine_count":1,"footprint":[3,3],"machine_modules":[],
            "item_inputs":[input],"item_outputs":[output],"fluid_inputs":[],"fluid_outputs":[]
        })).unwrap()
    }
    fn plan() -> FactoryPlan {
        FactoryPlan {
            external_items: vec![("ore".into(), 10.)],
            target_outputs: vec![("plate".into(), 9.)],
            branches: vec![
                row(0, ("ore", 10.), ("mix", 10.)),
                row(1, ("mix", 9.), ("plate", 9.)),
                row(2, ("mix", 4. / 3.), ("mix", 1. / 3.)),
            ],
            ..FactoryPlan::default()
        }
    }

    #[test]
    fn a_frozen_plan_cannot_create_spare_material_by_expanding_a_branch() {
        let mut p = plan();
        p.external_items[0].1 = 50.;
        let b = limits(&p, &BTreeSet::new(), "mix@normal", 1.).unwrap();
        assert!((b.maximum_loss_per_sec - 1.).abs() < 1e-7);
        // At lower demand only the net sink may expand. Capping that
        // sink as well would incorrectly report no new margin.
        let b = limits(&p, &BTreeSet::new(), "mix@normal", 0.5).unwrap();
        assert!((b.maximum_loss_per_sec - 5.5).abs() < 1e-7);
    }

    #[test]
    fn two_products_share_one_material_and_one_supply_limit() {
        use super::super::{Frame, Intake, Projection, Stock, SuiteOptions, history};
        let mut p = plan();
        let key = "mix@normal";
        p.branches[1] = row(1, ("mix", 6.), ("plate", 6.));
        p.branches.push(row(3, ("mix", 3.), ("foil", 3.)));
        p.target_outputs = vec![("plate".into(), 6.), ("foil".into(), 3.)];
        let relief = BTreeSet::from([key.to_owned()]);
        let spec = Projection {
            receivers: consumers(&p, key),
            full: limits(&p, &relief, key, 1.).unwrap(),
            threshold: limits(&p, &relief, key, 0.95).unwrap(),
            planned_use_per_sec: 9.,
            planned_loss_per_sec: 1.,
            machines: vec![vec![[0., 0.]]; 3],
            auxiliary_feeds: vec![[1., 1.]],
        };
        // Each second the first product receives three instead of six.
        // Two of the five sent to the other branch could be redirected,
        // and one more is being irreversibly diverted to an auxiliary.
        let mut frames: Vec<_> = (0..=3u32)
            .map(|t| {
                let intake = |n: u64| Intake {
                    dropped: n * u64::from(t),
                    stock: 0,
                    empty: 1,
                    hands: None,
                };
                Frame {
                    tick: t * 60,
                    items: BTreeMap::from([(
                        key.to_owned(),
                        Stock {
                            belts: 0,
                            boxes: 0,
                            carried: 0,
                            auxiliary: t.into(),
                            branches: vec![intake(3), intake(0), intake(5)],
                        },
                    )]),
                }
            })
            .collect();
        let opt = SuiteOptions {
            warmup_ticks: 60,
            window_ticks: 60,
            ..Default::default()
        };
        let report = history::analyse(&frames, key, &spec, &opt).unwrap();
        frames[3].items.get_mut(key).unwrap().branches[0].stock = 4;
        assert!(history::analyse(&frames, key, &spec, &opt).is_err());
        frames[3].items.get_mut(key).unwrap().branches[0].dropped = 0;
        assert!(history::analyse(&frames, key, &spec, &opt).is_err());
        let items = BTreeMap::from([(key.to_owned(), spec)]);
        let measured = BTreeMap::from([(key, report)]);
        let windows = joint(&p, &relief, &items, &measured).unwrap();
        assert!(!windows.contains_key("sustain"));
        let result = &windows["post_warmup"];
        assert!((result.by_receiver - 0.5).abs() < 1e-7);
        assert!((result.pooled_use - 8. / 9.).abs() < 1e-7);
        assert!((result.stock_neutral.unwrap() - 8. / 9.).abs() < 1e-7);
        assert!((result.retain_auxiliary.unwrap() - 1.).abs() < 1e-7);
        assert!((result.release_receiver_limits[key] - 1.).abs() < 1e-7);
    }

    #[test]
    fn self_return_is_a_net_loss_and_a_disposal_pair_adds_no_material() {
        let plan = plan();
        assert_eq!(consumers(&plan, "mix@normal")[1].loss_fraction, Some(0.75));
        for relief in [BTreeSet::new(), BTreeSet::from(["mix@normal".to_owned()])] {
            for fraction in [1., 0.95, 0.5] {
                let b = limits(&plan, &relief, "mix@normal", fraction).unwrap();
                assert!((b.minimum_use_per_sec - 9. * fraction).abs() < 1e-7);
                assert!((b.maximum_loss_per_sec - (10. - 9. * fraction)).abs() < 1e-7);
            }
        }
    }

    #[test]
    fn a_required_coproduct_constrains_loss_and_quality_is_not_interchangeable() {
        let mut p = plan();
        p.branches[0].item_outputs.push(("mix@rare".into(), 0.5));
        p.branches[1].item_inputs.push(("mix@rare".into(), 0.5));
        let relief = BTreeSet::from(["mix@rare".to_owned()]);
        let b = limits(&p, &relief, "mix@rare", 1.).unwrap();
        assert!((b.minimum_use_per_sec - 0.5).abs() < 1e-7);
        assert!(b.maximum_loss_per_sec < 1e-7);
        p.branches[1].item_inputs[1].1 = 0.6;
        assert!(limits(&p, &relief, "mix@rare", 1.).is_err());
    }
}
