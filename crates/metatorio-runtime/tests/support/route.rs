//! A fixed physical proposal for the shared orbital inventory.
//! Editors choose the same roles through ordinary Process selections.
use metatorio_core::{
    IdWithQuality, LocalActivity, Location, PlanColumn, ProcessKey, ProcessMechanic,
};

pub fn shipment(process: ProcessKey, host: Location, item: IdWithQuality) -> PlanColumn {
    let activity = LocalActivity::process(ProcessMechanic {
        process,
        machine: None,
        item: Some(item),
        peer: Some(Location::space()),
    });
    PlanColumn::placed(activity, Some(host))
}
