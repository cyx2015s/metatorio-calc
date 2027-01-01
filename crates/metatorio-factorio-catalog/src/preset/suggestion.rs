use super::{MechanicAction, MechanicKind, NewMechanic, SelectionEdit, TemperatureEdit};
use metatorio_core::{
    Location, ProcessKey,
    process::{PortBinding, RouteEnd},
};
use serde::Serialize;
/// 目录中的候选机制。仅按名称匹配或需要额外编辑、降温时在 note 中说明。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    /// The activity can be inserted into any matching table. Its host
    /// may differ from the queried inventory (e.g. remote production).
    pub preset: NewMechanic,
    /// An installation selected by the binding, which can differ from
    /// the requested inventory. Omitted if inherited or still to be chosen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<Location>,
    /// The endpoint tied to the inventory in the query, independent of
    /// the final net direction after adding any fixed inputs and outputs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_end: Option<RouteEnd>,
    pub name: String,
    /// 目录中 producer 产出该流，consumer 消耗该流，return 仅表示内部回流。
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A paged collector can search the borrowed assignment before allocating a
/// preset or rendering its note. Decorators can also just supply a closure.
pub trait Suggestions {
    fn push(&mut self, row: Suggestion);

    fn process(
        &mut self,
        key: &ProcessKey,
        binding: &PortBinding<'_>,
        role: &str,
        note: &dyn Fn() -> Option<String>,
    ) {
        self.push(Suggestion::process(key, binding, role, note()));
    }
}

impl<F: FnMut(Suggestion)> Suggestions for F {
    fn push(&mut self, row: Suggestion) {
        self(row);
    }
}

impl Suggestion {
    pub fn process(
        key: &ProcessKey,
        binding: &PortBinding<'_>,
        role: &str,
        note: Option<String>,
    ) -> Self {
        let choose = MechanicAction::Select(SelectionEdit::Process(
            metatorio_core::process::ProcessPick {
                key: key.clone(),
                tile: binding.tile.map(str::to_owned),
            },
        ));
        let mut preset = NewMechanic::new(MechanicKind::Process).with(choose);
        if let Some(item) = binding.item {
            preset
                .fields
                .push(MechanicAction::Select(SelectionEdit::Item(item.clone())));
        }
        if let Some(peer) = binding.peer {
            preset.fields.push(MechanicAction::SetPeer(peer.clone()));
        }
        if let Some(input) = binding.input {
            preset
                .fields
                .push(MechanicAction::SetTemperature(TemperatureEdit::Input(
                    Some(input),
                )));
        }
        Self {
            preset,
            host: binding.host.cloned(),
            matched_end: binding.matched_end,
            name: key.to_string(),
            role: role.to_owned(),
            note,
        }
    }
}
