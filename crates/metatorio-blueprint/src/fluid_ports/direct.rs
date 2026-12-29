//! Fixed operation and energy interfaces are separate from recipe slots.
//! Direct contact requires every face to be representable.
use super::{FluidPortDef, FluidPortKind, FluidPortRegistry, connection};
use crate::PortRole;
use metatorio_data::{
    BoilerComponent, BurnerGeneratorComponent, FluidBox, GeneratorComponent,
    store::{
        PrototypeStore,
        placement::{BoxContacts, FluidContacts},
    },
    types::{BoilerMode, EnergySource},
};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct DeviceBox {
    pub role: PortRole,
    /// Whether this box supplies the machine (negative activity port) or
    /// receives a product. Contacts on an inlet may still be bidirectional.
    pub output: bool,
    pub filter: Option<String>,
    pub extent: Option<i32>,
    pub faces: Vec<FluidPortDef>,
}

impl FluidPortRegistry {
    /// A missing entry is not evidence that a device has no fluid ports.
    pub fn device_boxes(&self, name: &str) -> Option<&[DeviceBox]> {
        self.physical.direct.get(name).map(Vec::as_slice)
    }
}

fn parse(
    storage: &FluidBox,
    contacts: Option<&BoxContacts>,
    role: PortRole,
    output: bool,
) -> Option<DeviceBox> {
    let expected = if output { "output" } else { "input" };
    if storage.production_type.as_deref()? != expected {
        return None;
    }
    let faces = contacts?
        .connections
        .iter()
        .map(|c| connection(c, FluidPortKind::InputOutput).ok())
        .collect::<Option<Vec<_>>>()?;
    let extent = storage
        .max_pipeline_extent
        .map(i32::try_from)
        .transpose()
        .ok()?;
    (!faces.is_empty()).then_some(DeviceBox {
        role,
        output,
        filter: storage.filter.clone().filter(|s| !s.is_empty()),
        extent,
        faces,
    })
}

pub(super) fn load(store: &PrototypeStore) -> HashMap<String, Vec<DeviceBox>> {
    let mut result = HashMap::new();
    for (record, c) in store.query::<FluidContacts>() {
        let (inlet, outlet, source) = if let Some(boiler) = record.component::<BoilerComponent>() {
            // A boiler may declare an output despite heating in place.
            (
                &boiler.fluid_box,
                matches!(boiler.mode, Some(BoilerMode::OutputToSeparatePipe))
                    .then_some(&boiler.output_fluid_box),
                Some(&boiler.energy_source),
            )
        } else if let Some(generator) = record.component::<GeneratorComponent>() {
            (
                &generator.fluid_box,
                generator.output_fluid_box.as_ref(),
                None,
            )
        } else {
            continue;
        };
        let mut boxes = Vec::new();
        let Some(input) = parse(inlet, c.primary.as_deref(), PortRole::Operation, false) else {
            continue;
        };
        boxes.push(input);
        if let Some(outlet) = outlet {
            let Some(output) = parse(outlet, c.output.as_deref(), PortRole::Operation, true) else {
                continue;
            };
            boxes.push(output);
        }
        if let Some(EnergySource::Fluid(energy)) = source {
            let Some(fuel) = parse(
                &energy.fluid_box,
                c.energy.as_deref(),
                PortRole::Fuel,
                false,
            ) else {
                continue;
            };
            boxes.push(fuel);
            if let Some(outlet) = &energy.output_fluid_box {
                let Some(spent) = parse(outlet, c.spent.as_deref(), PortRole::Fuel, true) else {
                    continue;
                };
                boxes.push(spent);
            }
        }
        result.insert(record.name.clone(), boxes);
    }
    for (r, _) in store.query::<BurnerGeneratorComponent>() {
        if r.component::<FluidContacts>().is_none() {
            result.insert(r.name.clone(), Vec::new());
        }
    }
    result
}
