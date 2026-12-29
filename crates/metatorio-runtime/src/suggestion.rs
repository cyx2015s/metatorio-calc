//! Optional, read-only Factorio recommendations. A provider receives the
//! selected prototype catalog and a flow, never an editable workspace.

use crate::NewMechanic;
use metatorio_core::DualVar;
use metatorio_data::store::PrototypeStore;
use serde::Serialize;

pub struct Recommendations;

impl metatorio_games::Capability for Recommendations {
    const GAME: &'static str = crate::factorio::ID;
    const ID: &'static str = "recommend";
    type Provider =
        dyn Fn(&PrototypeStore, DualVar) -> Result<Vec<Suggestion>, String> + Send + Sync;
}

impl metatorio_games::Operation for Recommendations {
    type Document = crate::factorio::Project;
    type Input = DualVar;
    fn invoke<'a>(
        document: &'a Self::Document,
        recommend: metatorio_games::Selected<'a, Self>,
        flow: DualVar,
    ) -> Result<impl metatorio_games::Response + 'a, String> {
        Ok(document.answer((recommend.provider)(document.store(), flow)?))
    }
}

/// Install this command once, alongside the Factorio document. The host
/// chooses its providers separately.
pub fn install_service(app: &mut ecs_app::App) {
    use metatorio_games::Service;
    app.provide::<Service>(Service::command::<Recommendations>(
        "供需推荐",
        "按指定目录中的流查找生产和消耗机制，不修改工厂",
    ));
}

/// 目录中的候选机制。仅按名称匹配或需要额外编辑、降温时在 note 中说明。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct Suggestion {
    /// The exact same command body for either factory. Only the target
    /// scope and, for a universe, its site are supplied by the caller.
    pub preset: NewMechanic,
    pub name: String,
    /// "producer" = 产出该流；"consumer" = 消耗该流（作为原料）。
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}
