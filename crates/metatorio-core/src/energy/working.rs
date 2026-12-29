//! Feasible working-fluid temperatures. Test existence before any
//! grade is selected. Do not bind a default temperature for the editor,
//! alter the set of locally available supplies, or infer a fuel inlet.
use crate::Temperature;
use metatorio_data::{
    BoilerComponent, FluidComponent, GeneratorComponent,
    store::{PrototypeGroup, PrototypeStore},
    types::BoilerMode,
};

pub struct GeneratorWindow {
    pub grades: [Temperature; 2],
    /// At the lower endpoint disposal may be possible even with a shut
    /// electrical port. The hot end can have the opposite behavior.
    pub consumes_low: bool,
    pub consumes_high: bool,
}

impl GeneratorWindow {
    /// Chemical conversion is constant across the interval. Sensible heat
    /// grows monotonically above the fluid's default. A zero-energy fluid
    /// can only be consumed by the device's explicit disposal behavior.
    /// Check the same output law as expansion, including the electrical cap.
    pub fn new(g: &GeneratorComponent, name: &str, fluid: &FluidComponent) -> Option<Self> {
        let grades = Temperature::range(
            fluid.input_bounds(g.minimum_input_temperature, g.maximum_input_temperature),
        )?;
        let consumes =
            |t: Temperature| g.get_output(name, fluid, t.degrees()).fluid_used_per_second > 0.;
        let consumes_low = consumes(grades[0]);
        let consumes_high = if g.burns_fluid || grades[0] == grades[1] {
            consumes_low
        } else {
            consumes(grades[1])
        };
        (consumes_low || consumes_high).then_some(Self {
            grades,
            consumes_low,
            consumes_high,
        })
    }
}

/// Working temperatures depend on a device AND its selected medium.
/// An unpinned chemical inlet uses the whole interval. A sensible-heat
/// inlet or boiler uses a specific inherited temperature, which need not
/// itself be admissible. Never silently substitute the nearest endpoint.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub struct WorkingWindow {
    pub grades: [Temperature; 2],
    pub default_input: Option<Temperature>,
    /// Set only for a boiler with a separate, fixed outlet. In a shared
    /// box the editable outlet inherits the upper limit of the inlet.
    pub separate: Option<Temperature>,
}

impl WorkingWindow {
    pub fn inlet(fluid: &FluidComponent, bounds: [f64; 2], burns_fluid: bool) -> Option<Self> {
        let grades = Temperature::range(bounds)?;
        let default_input = if burns_fluid {
            None
        } else {
            Some(Temperature::new(fluid.default_temperature)?)
        };
        Some(Self {
            grades,
            default_input,
            separate: None,
        })
    }

    #[inline]
    pub fn input(self, selected: Option<Temperature>) -> Option<[Temperature; 2]> {
        let [lo, hi] = self.grades;
        let Some(point) = selected.or(self.default_input) else {
            return Some(self.grades);
        };
        (lo..=hi).contains(&point).then_some(point.point())
    }

    /// Only an internal heating step can use the selected output role.
    /// A dormant setting on a fixed-outlet device is preserved but ignored.
    pub fn heating_step(
        self,
        input: Option<Temperature>,
        output: Option<Temperature>,
    ) -> Option<[Temperature; 2]> {
        let [from, _] = self.input(input)?;
        let hi = self.grades[1];
        let to = match self.separate {
            Some(fixed) => fixed,
            None => {
                let chosen = output.unwrap_or(hi);
                if chosen > hi {
                    return None;
                }
                chosen
            }
        };
        (to > from).then_some([from, to])
    }

    pub fn boiler(
        store: &PrototypeStore,
        b: &BoilerComponent,
        fluid: &FluidComponent,
    ) -> Result<Self, &'static str> {
        let grades = Temperature::range(
            fluid.input_bounds(b.minimum_input_temperature, b.maximum_input_temperature),
        )
        .ok_or("无有效入口温区")?;
        let separate = match b.mode() {
            BoilerMode::HeatFluidInside => {
                if grades[0] == grades[1] {
                    return Err("在流体箱内加热需要两个不同的温度");
                }
                if fluid.heat_capacity().amount <= 0. {
                    return Err("箱内加热需要正的热容");
                }
                None
            }
            BoilerMode::OutputToSeparatePipe => {
                let product = match b.output_fluid_box.filter() {
                    Some(out) => store
                        .get(PrototypeGroup::Fluid, out)
                        .and_then(|r| r.component::<FluidComponent>())
                        .ok_or("找不到出口流体")?,
                    None => fluid,
                };
                let t = b
                    .separate_target(product)
                    .ok_or("缺少目标温度，或目标超出出口流体的温区")?;
                let target = Temperature::new(t).ok_or("出口温度必须是有限数")?;
                if target <= grades[0] {
                    return Err("目标温度没有高于入口最低温度");
                }
                if product.heat_capacity().amount <= 0. || fluid.heat_capacity().amount <= 0. {
                    return Err("入口和出口均需要正的热容");
                }
                Some(target)
            }
        };
        let default_input =
            Some(Temperature::new(fluid.default_temperature).ok_or("工质默认温度无效")?);
        Ok(Self {
            grades,
            default_input,
            separate,
        })
    }
}
