use metatorio_core::{DualVar, LocalActivity, Location, expand::item_fuel_supply};
use metatorio_data::{ItemComponent, store::PrototypeStore};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

macro_rules! id_type {
    ($name:ident) => {
        #[cfg_attr(feature = "specta", derive(specta::Type))]
        #[derive(
            Debug,
            Clone,
            Copy,
            Default,
            PartialEq,
            Eq,
            Hash,
            PartialOrd,
            Ord,
            Serialize,
            Deserialize,
            JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl From<u64> for $name {
            fn from(value: u64) -> Self {
                Self(value)
            }
        }

        impl From<$name> for u64 {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

id_type!(FactoryId);
id_type!(MechanicId);

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FuelDraw {
    /// Enabled item conversion row, including the exact fuel quality.
    pub source: MechanicId,
    pub watts: f64,
    /// Add these totals per second to the nominal preview times activity.
    /// They belong to the consuming row at its own location, including
    /// pollutants with a zero nominal balance.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emission_delta: Vec<(String, f64)>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MechanicSolution {
    /// None for a plain compatibility group. In a metered group only these
    /// draws may have a non-unit multiplier. The remainder burns at 1x.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fuel_draws: Option<Vec<FuelDraw>>,
    pub mechanic: MechanicId,
    pub amount: f64,
    /// 单台实例成本（按设备占地格数计算，尺寸缺失时估算每台 16 格）。
    pub cost: f64,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResourceBalance<F> {
    pub flow: F,
    pub amount: f64,
}

pub type FlowBalance = ResourceBalance<DualVar>;

/// A nonzero transfer of one resource into another at the same site.
/// Amounts use the native per-second balance units, independent of the
/// scaling chosen for LP columns. Cooling can additionally release heat.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ResourceTransfer {
    pub location: Option<Location>,
    pub from: DualVar,
    pub to: DualVar,
    pub amount: f64,
    pub released_heat_watts: f64,
}

/// A sparse solution must be bound to one unambiguous set of configured
/// rows. Keep both sides private so the mapping cannot go stale on its
/// way to a consumer. No copy of a mechanism or solution is required.
pub struct Activities<'a> {
    enabled: HashMap<MechanicId, &'a LocalActivity>,
    mechanics: &'a [MechanicSolution],
}

impl<'a> Activities<'a> {
    pub fn bind(
        enabled: HashMap<MechanicId, &'a LocalActivity>,
        mechanics: &'a [MechanicSolution],
        store: &PrototypeStore,
    ) -> Result<Self, String> {
        let mut solved = HashSet::with_capacity(mechanics.len());
        let mut drawn = HashMap::<MechanicId, f64>::new();
        for row in mechanics {
            let id = row.mechanic;
            if !enabled.contains_key(&id) {
                return Err(format!("已求解的机制 #{} 不存在或未启用。", id.0));
            }
            if !solved.insert(id) {
                return Err(format!(
                    "已求解的机制 #{} 重复，无法确定对应的物理负载",
                    id.0
                ));
            }
            if !row.amount.is_finite() || row.amount < 0. {
                return Err(format!("机制 #{} 的求解用量无效。", id.0));
            }
            for draw in row.fuel_draws.iter().flatten() {
                if row.amount == 0.
                    || !draw.watts.is_finite()
                    || draw.watts <= 0.
                    || draw
                        .emission_delta
                        .iter()
                        .any(|(_, rate)| !rate.is_finite())
                {
                    return Err(format!("机制 #{} 的燃料分配或排放修正无效。", id.0));
                }
                *drawn.entry(draw.source).or_default() += draw.watts;
            }
        }
        // Metered draws may share a source and precede it in the result.
        // A converter can also serve a direct energy order. Check only the
        // upper bound, without reconstructing neutral or unmetered burns.
        for row in mechanics {
            if drawn.is_empty() {
                break;
            }
            let Some(watts) = drawn.remove(&row.mechanic) else {
                continue;
            };
            let supply = enabled[&row.mechanic]
                .components()
                .solid_fuel_input()
                .and_then(|fuel| store.item(&fuel.id))
                .and_then(|record| record.component::<ItemComponent>())
                .and_then(item_fuel_supply)
                .map(|(_, joules)| row.amount * joules);
            if !watts.is_finite()
                || supply.is_none_or(|available| {
                    !available.is_finite() || watts - available > 1e-8 * available
                })
            {
                return Err(format!(
                    "机制 #{} 无法提供已分配的燃料功率。",
                    row.mechanic.0
                ));
            }
        }
        if let Some(id) = drawn.keys().next() {
            return Err(format!("燃料来源 #{} 不在当前工厂的求解结果中。", id.0));
        }
        Ok(Self { enabled, mechanics })
    }

    /// Resolve recorded links, e.g. the source of an assigned burner fuel.
    pub fn configured(&self, id: MechanicId) -> Option<&'a LocalActivity> {
        self.enabled.get(&id).copied()
    }

    /// All enabled providers, including those with no positive duty.
    pub fn enabled(&self) -> impl Iterator<Item = &'a LocalActivity> + '_ {
        self.enabled.values().copied()
    }

    pub fn mechanics(&self) -> &'a [MechanicSolution] {
        self.mechanics
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = SolvedActivity<'a>> + '_ {
        self.mechanics.iter().map(|row| SolvedActivity {
            row,
            definition: self.enabled[&row.mechanic],
        })
    }
}

/// One bound result row. Its scalar can denote machine equivalents, an
/// inventory, a conversion rate or a delivery rate, depending on the activity.
#[derive(Clone, Copy)]
pub struct SolvedActivity<'a> {
    pub row: &'a MechanicSolution,
    pub definition: &'a LocalActivity,
}

impl SolvedActivity<'_> {
    pub fn machines(self) -> Option<f64> {
        self.definition
            .components()
            .machine
            .map(|_| self.row.amount)
    }
}
