//! Host preferences. Assembly, document opening and capability calls never
//! read environment variables implicitly.
use super::{Games, Preference};

/// A comma-separated list of game/service=provider. A single "-" disables
/// the capability. For an additive service, a+b includes both in the
/// installation's order. Only a locally configured host selects code here.
pub const PROVIDERS: &str = "METATORIO_PROVIDERS";

/// Validate the entire selection before installing it. A typo must not
/// silently restore a provider that was meant to be disabled.
pub fn select_providers(mut games: Games, input: &str) -> Result<Games, String> {
    if input.trim().is_empty() {
        return Ok(games);
    }
    let mut seen = std::collections::HashSet::new();
    for pair in input.split(',').map(str::trim) {
        let Some(((game, service), id)) = pair
            .split_once('=')
            .and_then(|(key, id)| Some((key.split_once('/')?, id)))
        else {
            return Err(format!(
                "{PROVIDERS} 需要 game/service=provider，收到 {pair:?}"
            ));
        };
        if !seen.insert((game, service)) {
            return Err(format!("{PROVIDERS} 重复指定 {game}/{service}"));
        }
        let choice = if id == "-" {
            Preference::Disabled
        } else if id.contains('+') {
            let mut set = std::collections::BTreeSet::new();
            for part in id.split('+') {
                if part.is_empty() || !set.insert(part.to_owned()) {
                    return Err(format!("{PROVIDERS} 实现名称为空或重复 {id:?}"));
                }
            }
            Preference::Contributors(set)
        } else {
            Preference::Provider(id.into())
        };
        games
            .set_preference(game, service, choice)
            .map_err(|e| format!("{PROVIDERS} — {e}"))?;
    }
    Ok(games)
}

impl Games {
    /// Explicit opt-in at a process entry point. Embedded clients can use
    /// [select_providers] or [Games::set_preference] with local inputs.
    pub fn with_provider_env(self) -> Result<Self, String> {
        match std::env::var(PROVIDERS) {
            Ok(input) => select_providers(self, &input),
            Err(std::env::VarError::NotPresent) => Ok(self),
            Err(_) => Err(format!("{PROVIDERS} 不是有效文本")),
        }
    }
}
