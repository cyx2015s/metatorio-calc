//! A material-preserving layout may still use different active power,
//! installed beacon watts, idle power and emissions. Re-expand only
//! actually selected configurations, outside the candidate search.

use super::activity::ActivityPort;
use crate::{
    Blueprint, ProductionDemand, ProductionRow,
    extract::{BranchSpec, capacity::material_ratios},
};
use metatorio_core::{
    BeaconConfig, Context, DualVar, Flow, IdWithQuality, ModuleConfig,
    expand::{RecipeTerms, physical_flows_components},
    mechanic::MechanicComponents,
};
use metatorio_data::{BeaconComponent, CraftingMachineComponent, types::EnergySource};
use metatorio_runtime::{
    MechanicId,
    analysis::{Indicator, Measure},
    solve::FactoryFrame,
};
use metatorio_solver::CompensatedSum;
use serde::Serialize;
use std::collections::BTreeMap;

/// Source quantities and actual active duty. A group may be one of
/// several cuts of one solve row, or a time-shared furnace.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, Serialize)]
pub struct RecipeAllocation {
    pub mechanic: MechanicId,
    pub recipe: IdWithQuality,
    pub machine: IdWithQuality,
    pub solved: f64,
    pub duty: f64,
    pub groups: usize,
}

/// Differences relative to the immutable production boundary. Signed
/// layout minus solve, at the same output, before auxiliary logistics.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Debug, Default, Serialize)]
pub struct LayoutEffects {
    pub recipes: Vec<RecipeAllocation>,
    pub changes: Vec<ActivityPort>,
    pub unverified: Vec<String>,
}

#[derive(Default)]
pub(super) struct Energy {
    watts: CompensatedSum,
    pollutants: BTreeMap<String, CompensatedSum>,
}

impl Energy {
    // Fixed watts in the LP were scaled by continuous duty, and beacon
    // shares were per receiver. Credit them once per original row.
    pub(super) fn reference(
        &mut self,
        ctx: &Context<'_>,
        fields: MechanicComponents<'_>,
        amount: f64,
    ) -> Result<f64, String> {
        let fixed = RecipeTerms::from_components(fields, ctx)
            .ok_or("无法还原设备固定功率")?
            .fixed_watts;
        let m = ctx
            .prototype
            .entity(&fields.machine.ok_or("缺少生产设备")?.id)
            .and_then(|e| e.component::<CraftingMachineComponent>())
            .ok_or("无法还原设备供能")?;
        self.watts.add(fixed * amount);
        Ok(fixed
            - fields
                .modules
                .ok_or("缺少生产设备的插件配置")?
                .get_consumption_for(ctx, m.effect_receiver.as_ref())
                .max(0.))
    }

    pub(super) fn machines(&mut self, drain: f64, installed: usize) {
        self.watts.add(-drain * installed as f64);
    }

    /// A reweighted bank is admissible only at the actual tower coverage.
    /// Neither the planner's multiplier nor a speed-only estimate suffices.
    pub(super) fn retune(
        &mut self,
        ctx: &Context<'_>,
        source: &ProductionRow<'_>,
        b: &BranchSpec,
        hits: usize,
        duty: f64,
        claimed: f64,
    ) -> Result<(), String> {
        let err = || {
            format!(
                "无法按实际信标覆盖复核机制 #{} 的产量与排放",
                source.sol.mechanic.0
            )
        };
        let Some(config) = source.mechanic.modules else {
            return Err(err());
        };
        let [inputs, outputs] = &source.flows.working;
        let mut installed = ModuleConfig {
            modules: config.modules.clone(),
            beacons: Vec::new(),
        };
        if hits > 0 {
            let field = b.beacon.as_ref().ok_or_else(err)?;
            let mut modules: Vec<(IdWithQuality, usize)> = Vec::new();
            for (id, quality) in &field.modules_per_beacon {
                if let Some((prev, n)) = modules.last_mut()
                    && prev.id == *id
                    && prev.quality == *quality
                {
                    *n = n.checked_add(hits).ok_or_else(err)?;
                } else {
                    modules.push((IdWithQuality::new(id, quality), hits));
                }
            }
            installed.beacons.push(BeaconConfig {
                beacon: IdWithQuality::new(&field.beacon, &field.quality),
                modules,
                count: hits,
                share: 1.,
            });
        }
        let tuned = MechanicComponents {
            modules: Some(&installed),
            ..source.mechanic
        };
        let tuned_flows = physical_flows_components(tuned, ctx).ok_or_else(err)?;
        let [a, z] = tuned_flows.working;
        let ratio = material_ratios([inputs, outputs], [&a, &z]).ok_or_else(err)?;
        // Check the independent energy inlet and spent products at the
        // proposed duty, even when the recipe uses the same materials.
        let fuel = &source.flows.fuel;
        if fuel.len() != tuned_flows.fuel.len()
            || fuel
                .iter()
                .zip(&tuned_flows.fuel)
                .any(|((k, q), (k2, q2))| {
                    let expected = q * ratio;
                    k != k2
                        || !expected.is_finite()
                        || !q2.is_finite()
                        || (expected - q2).abs() > 1e-9 * expected.abs()
                })
        {
            return Err(err());
        }
        if !(ratio > 0. && duty > 0.) || (ratio - claimed).abs() > 1e-8 * ratio {
            return Err(err());
        }
        let quantity = duty * claimed;
        // The fixed terms on both sides have their own installed-count
        // accounting above. Here compare working power and pollution only.
        for (variant, ports, scale) in [
            (source.mechanic, [inputs, outputs], -quantity),
            (tuned, [&a, &z], duty),
        ] {
            let fixed = RecipeTerms::from_components(variant, ctx)
                .ok_or_else(err)?
                .fixed_watts;
            self.operating(ports, fixed, scale);
        }
        Ok(())
    }

    fn operating(&mut self, ports: [&Flow; 2], fixed: f64, scale: f64) {
        self.watts.add(fixed * scale);
        for (key, v) in ports.into_iter().flatten() {
            match key {
                DualVar::Electricity => self.watts.add(*v * scale),
                DualVar::Pollution { name } => self
                    .pollutants
                    .entry(name.clone())
                    .or_default()
                    .add(*v * scale),
                _ => {}
            }
        }
    }

    pub(super) fn finish(
        mut self,
        demand: &ProductionDemand<'_>,
        bp: &Blueprint,
        recipes: Vec<RecipeAllocation>,
    ) -> Result<LayoutEffects, String> {
        let mut report = LayoutEffects {
            recipes,
            ..Default::default()
        };
        let ctx = demand.context();
        let mut towers = BTreeMap::new();
        let mut auxiliary = false;
        for e in &bp.entities {
            let Some(p) = demand.store.entity(&e.name) else {
                continue;
            };
            if let Some(b) = p.component::<BeaconComponent>() {
                if !matches!(
                    b.energy_source,
                    EnergySource::Electric(_) | EnergySource::Void
                ) {
                    report.unverified.push(format!(
                        "信标「{}」不是普通电力设备，待核对其供能。",
                        e.name
                    ));
                    continue;
                }
                *towers
                    .entry((&e.name, e.quality.as_deref().unwrap_or("normal")))
                    .or_insert(0usize) += 1;
                if let EnergySource::Electric(s) = &b.energy_source
                    && let Some(drain) = s.drain
                {
                    self.watts.add(-drain.amount * 60.);
                }
            } else if p.component::<metatorio_data::InserterComponent>().is_some()
                || p.component::<metatorio_data::PumpComponent>().is_some()
                || p.component::<metatorio_data::store::placement::RobotBase>()
                    .is_some()
                || p.component::<metatorio_data::store::placement::Combinator>()
                    .is_some_and(|c| c.electric)
            {
                auxiliary = true;
            }
        }
        for ((id, q), count) in towers {
            let installed = ModuleConfig {
                beacons: vec![BeaconConfig {
                    beacon: IdWithQuality::new(id, q),
                    count,
                    ..Default::default()
                }],
                ..Default::default()
            };
            self.watts.add(-installed.get_consumption(&ctx));
        }
        let power = self.watts.value();
        if !power.is_finite() {
            return Err("设备功率变化量无效。".into());
        }
        if power.abs() > 1e-7 {
            report.changes.push(ActivityPort {
                role: crate::PortRole::Operation,
                flow: DualVar::Electricity,
                rate: power,
            });
        }
        for (name, total) in self.pollutants {
            let rate = total.value();
            if !rate.is_finite() {
                return Err("设备排放变化量无效。".into());
            }
            if rate != 0. {
                report.changes.push(ActivityPort {
                    role: crate::PortRole::Operation,
                    flow: DualVar::Pollution { name },
                    rate,
                });
            }
        }
        let f = demand.factory;
        if grid_matters(f) && (auxiliary || power.abs() > 1e-7) {
            let scope = if auxiliary {
                "，未计机械臂、泵或控制设备的运行耗电"
            } else {
                ""
            };
            report.unverified.push(format!("按已安装的机器与信标持续通电，净电力比原解变化 {power:+.3} W{scope}。需要另核对电力平衡及相关预算。"));
        }
        Ok(report)
    }
}

fn grid_matters(f: &FactoryFrame) -> bool {
    let electricity = |flow: &DualVar| *flow == DualVar::Electricity;
    (f.strict_source && !f.external_inputs.iter().any(|e| electricity(&e.flow)))
        || f.targets.iter().any(|t| electricity(&t.flow))
        || f.target_expressions
            .iter()
            .flat_map(|e| e.active_terms())
            .any(|t| electricity(&t.flow))
        || f.budgets.iter().any(|b| match &b.metric {
            Indicator::Power | Indicator::Cost | Indicator::ExternalCost => true,
            Indicator::Supply(source) => electricity(&source.flow),
            Indicator::Linear(def) => def.terms.iter().any(|t| match &t.measure {
                Measure::NetInput(x) | Measure::NetOutput(x) | Measure::Supply(x) => electricity(x),
                _ => false,
            }),
            _ => false,
        })
}
