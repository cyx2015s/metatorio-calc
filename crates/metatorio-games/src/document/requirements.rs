//! A document's required semantics, independent of release numbers and
//! of the optional tools installed in a particular host.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Stable, game-local identifiers. An unreadable requirement must never be
/// downgraded to an optional provider preference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileContract {
    pub game: String,
    pub requires: Vec<String>,
}

/// Evaluate a game's rules against the *payload*. Readers and writers use
/// the same predicates. A reader accepts extra declarations it understands
/// (e.g. after removing the last override by hand), but no unknown ones.
pub struct FileFeatures {
    game: &'static str,
    rules: Vec<(&'static str, bool)>,
}

impl FileFeatures {
    pub fn new(game: &'static str) -> Self {
        Self {
            game,
            rules: Vec::new(),
        }
    }

    pub fn uses(mut self, capability: &'static str, active: bool) -> Self {
        if let Some((_, used)) = self.rules.iter_mut().find(|(id, _)| *id == capability) {
            *used |= active;
        } else {
            self.rules.push((capability, active));
        }
        self
    }

    pub fn contract(self) -> FileContract {
        FileContract {
            game: self.game.into(),
            requires: self
                .rules
                .into_iter()
                .filter_map(|(key, active)| active.then(|| key.into()))
                .collect(),
        }
    }

    pub fn check(&self, declared: &FileContract) -> Result<(), String> {
        if declared.game != self.game {
            return Err(format!(
                "工程属于 {}，当前加载器为 {}",
                declared.game, self.game
            ));
        }
        // Stop at the first duplicate or unknown entry. Work is bounded by
        // the game's vocabulary even for an arbitrarily long input list.
        for (i, key) in declared.requires.iter().enumerate() {
            if !self.rules.iter().any(|(id, _)| key == id) {
                return Err(format!(
                    "无法读取 {} 工程。当前加载器不支持必需能力 {key}",
                    self.game
                ));
            }
            if declared.requires[..i].contains(key) {
                return Err(format!("工程重复声明必需能力 {key}"));
            }
        }
        for (key, active) in &self.rules {
            if *active && !declared.requires.iter().any(|id| id == key) {
                return Err(format!("工程内容使用了未声明的必需能力 {key}"));
            }
        }
        Ok(())
    }
}
