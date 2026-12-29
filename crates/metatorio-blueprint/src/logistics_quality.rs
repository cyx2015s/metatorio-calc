//! An equipment grade changes inserter motion and pole geometry, never
//! hand capacity, belt speed or a receiver's solved material balance.
use crate::{LayoutOptions, LogisticsCatalog, schema::BlueprintEntity};
use metatorio_data::{
    QualityComponent,
    store::{PrototypeGroup, PrototypeStore},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LogisticsQuality {
    pub name: String,
    pub inserter_speed_multiplier: f64,
    pub supply_distance_bonus: f64,
    pub wire_reach_bonus: f64,
}

impl LogisticsQuality {
    pub(crate) fn resolve(store: &PrototypeStore, name: &str) -> Option<Self> {
        let q = store
            .get(PrototypeGroup::Quality, name)?
            .component::<QualityComponent>()?;
        if q.level == 0 {
            return None;
        }
        let grade = Self {
            name: name.to_owned(),
            inserter_speed_multiplier: q.inserter_speed_multiplier(),
            supply_distance_bonus: q.electric_pole_supply_area_distance_bonus(),
            wire_reach_bonus: q.electric_pole_wire_reach_bonus(),
        };
        (grade.inserter_speed_multiplier > 0.
            && grade.inserter_speed_multiplier.is_finite()
            && grade.supply_distance_bonus.is_finite()
            && grade.wire_reach_bonus.is_finite())
        .then_some(grade)
    }
}

impl LayoutOptions {
    /// Resolve both choices atomically against unlocked qualities. Omitted
    /// selections keep the normal-grade logistics of existing documents.
    pub fn set_logistics_qualities(
        &mut self,
        catalog: &LogisticsCatalog,
        arm: Option<&str>,
        pole: Option<&str>,
    ) -> Result<(), String> {
        let resolve = |key: Option<&str>| match key {
            None | Some("" | "normal") => Ok(None),
            Some(name) => catalog
                .qualities
                .iter()
                .find(|q| q.name == name)
                .cloned()
                .map(Some)
                .ok_or_else(|| format!("物流设备品质不可用 {name}")),
        };
        let selected = (resolve(arm)?, resolve(pole)?);
        (self.inserter_quality, self.pole_quality) = selected;
        Ok(())
    }

    pub fn wire_reach(&self) -> f64 {
        self.pole.as_ref().map_or(0., |p| {
            p.wire_reach
                + self
                    .pole_quality
                    .as_ref()
                    .map_or(0., |q| q.wire_reach_bonus)
        })
    }

    pub(crate) fn inserter_multiplier(&self) -> f64 {
        self.inserter_quality
            .as_ref()
            .map_or(1., |q| q.inserter_speed_multiplier)
    }

    pub(crate) fn check_qualities(&self, store: &PrototypeStore) -> Result<(), String> {
        for selected in [&self.inserter_quality, &self.pole_quality]
            .into_iter()
            .flatten()
        {
            if LogisticsQuality::resolve(store, &selected.name).as_ref() != Some(selected) {
                return Err(format!("物流设备品质与当前原型不符 {}", selected.name));
            }
        }
        if !(self.supply_distance() > 0. && self.wire_reach() > 0.) && self.pole_quality.is_some() {
            return Err("物流设备品质无法提供有效供电范围".into());
        }
        Ok(())
    }

    pub(crate) fn set_entity_qualities(
        &self,
        entities: &mut [BlueprintEntity],
        arm: impl Fn(&str) -> bool,
    ) {
        if self.inserter_quality.is_none() && self.pole_quality.is_none() {
            return;
        }
        for e in entities {
            let grade = if self.is_pole(&e.name) {
                &self.pole_quality
            } else if arm(&e.name)
                || e.name == self.inserter_name
                || e.name == self.long_inserter_name
                || self.output_inserter_name.as_ref() == Some(&e.name)
            {
                &self.inserter_quality
            } else {
                continue;
            };
            e.quality = grade.as_ref().map(|q| q.name.clone());
        }
    }
}
