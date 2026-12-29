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

/// A fixed outlet can be served by one exact inlet grade. Inside a
/// working box both ends of a strictly increasing step must fit.
pub struct BoilerWindow {
    pub grades: [Temperature; 2],
    pub separate: Option<Temperature>,
}

impl BoilerWindow {
    pub fn new(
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
        Ok(Self { grades, separate })
    }
}
