//! A saved or proposed line must mean the same work after crossing a process
//! boundary. A provider id alone cannot establish that: for example, a coater
//! may expand a manufacturing basis supplied by a different installation.
use super::{Line, Project};
use crate::{
    Document,
    mechanism::{Candidate, CapacityKey, CapacityOwner, Choices, Direction, Limits},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// Only selected results, persisted lines and detached plan actions carry
/// this record. Handwritten lines and pricing candidates stay lightweight.
/// Only the order reader accepts a missing record in an old document.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RecordedLine<R = Replay> {
    pub kind: String,
    pub choice: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_machines: Option<f64>,
    pub replay: R,
}

impl<R> RecordedLine<R> {
    pub(super) fn new(line: Line, replay: R) -> Self {
        Self {
            kind: line.kind,
            choice: line.choice,
            max_machines: line.max_machines,
            replay,
        }
    }

    pub(super) fn into_parts(self) -> (Line, R) {
        let Self {
            kind,
            choice,
            max_machines,
            replay,
        } = self;
        (
            Line {
                kind,
                choice,
                max_machines,
            },
            replay,
        )
    }
}

/// Preserve the four-field wire record for ports without a discharge
/// contract. A changed packing limit affects delivery even if the LP matches.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
struct RecordedPort(
    Direction,
    i32,
    u8,
    f64,
    #[serde(default, skip_serializing_if = "Option::is_none")] Option<u8>,
);

/// The four-element array was written before local capacity names were
/// scoped. It is compared only on file import, never on plan adoption.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
enum RecordedDraw {
    Scoped {
        capacity: CapacityKey,
        amount: f64,
        maximum: f64,
    },
    Legacy(String, String, f64, f64),
}

impl RecordedDraw {
    fn sort_key(&self) -> (Option<&CapacityOwner>, &str) {
        match self {
            Self::Scoped { capacity, .. } => (Some(&capacity.owner), &capacity.key),
            Self::Legacy(key, ..) => (None, key),
        }
    }
}

/// Exact, inspectable expansion of one unit of work. Deliberately exclude
/// presentation strings, generation settings and unrelated providers.
/// Gross port order matters for delivery. Independent draws are keyed.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Replay {
    method: Option<i32>,
    machine: i32,
    machine_seconds: f64,
    work_multiplier: f64,
    rated_kw: f64,
    idle_kw: f64,
    site: Option<String>,
    /// Direction, item, proliferation points, gross quantity, optional direct stack.
    ports: Vec<RecordedPort>,
    draws: Vec<RecordedDraw>,
    approximate: bool,
}

impl Replay {
    pub(super) fn scoped_draws(&self) -> bool {
        self.draws
            .iter()
            .any(|d| matches!(d, RecordedDraw::Scoped { .. }))
    }

    pub(super) fn legacy_draws(&self) -> bool {
        self.draws
            .iter()
            .any(|d| matches!(d, RecordedDraw::Legacy(..)))
    }

    /// Describe even an idle line from its checked ports. The native choice
    /// belongs to its provider and need not have any particular JSON shape.
    #[cfg(feature = "editors")]
    pub(crate) fn description(&self, catalog: &crate::catalog::Catalog) -> Result<String, String> {
        use crate::mechanism::Material;

        let mut parts = vec![catalog.item(self.machine)?.name.clone()];
        parts.extend(self.site.iter().cloned());
        let mut feeds = Vec::new();
        let mut outputs = Vec::new();
        for &RecordedPort(direction, item, points, ..) in &self.ports {
            let name = Material { item, points }.label(catalog)?;
            match direction {
                Direction::Feed => feeds.push(name),
                Direction::Product => outputs.push(name),
                Direction::Return => outputs.push(format!("返还{name}")),
            }
        }
        if feeds.is_empty() {
            parts.extend(outputs);
        } else if outputs.is_empty() {
            parts.push(format!("消耗 {}", feeds.join("、")));
        } else {
            parts.push(format!("{} → {}", feeds.join("、"), outputs.join("、")));
        }
        Ok(parts.join(" · "))
    }

    fn difference(&self, actual: &Self) -> String {
        if self.machine != actual.machine
            || self.method != actual.method
            || self.site != actual.site
        {
            "所用设备、工艺或地点已变化".into()
        } else if self.machine_seconds != actual.machine_seconds {
            format!(
                "每单位工作需要的设备秒从 {} 变为 {}",
                self.machine_seconds, actual.machine_seconds
            )
        } else if self.work_multiplier != actual.work_multiplier
            || self.rated_kw != actual.rated_kw
            || self.idle_kw != actual.idle_kw
        {
            "设备额定功率、工作倍率或待机功率已变化".into()
        } else if self.ports != actual.ports {
            "物料端口、返还量、增产点数或直出堆数已变化".into()
        } else if self.draws != actual.draws {
            "共享容量的归属、种类、单位、用量或上限已变化".into()
        } else {
            "产线的估算条件已变化".into()
        }
    }

    fn capture(row: &Candidate, capacities: &Limits) -> Self {
        let p = &row.process;
        let mut draws: Vec<_> = p
            .draws
            .iter()
            .map(|d| RecordedDraw::Scoped {
                capacity: d.capacity().clone(),
                amount: d.amount,
                maximum: capacities[&d.key].maximum,
            })
            .collect();
        draws.sort_unstable_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        Self {
            method: p.method,
            machine: p.machine,
            machine_seconds: p.machine_seconds,
            work_multiplier: p.work_multiplier,
            rated_kw: row.rated_kw,
            idle_kw: row.idle_kw,
            site: p.site.clone(),
            ports: p
                .ports
                .iter()
                .map(|port| {
                    RecordedPort(
                        port.direction,
                        port.material.item,
                        port.material.points,
                        port.units,
                        port.direct_stack_limit,
                    )
                })
                .collect(),
            draws,
            approximate: p.approximation.is_some(),
        }
    }

    /// Reproduce the old writer, including its ordering. Never split an
    /// old key to infer an owner or reinterpret an author's local name.
    fn as_legacy(&self) -> Self {
        let mut replay = self.clone();
        for draw in &mut replay.draws {
            if let RecordedDraw::Scoped {
                capacity,
                amount,
                maximum,
            } = draw
            {
                *draw = RecordedDraw::Legacy(
                    capacity.owner.legacy_name(&capacity.key),
                    std::mem::take(&mut capacity.unit),
                    *amount,
                    *maximum,
                );
            }
        }
        replay
            .draws
            .sort_unstable_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        replay
    }
}

impl Candidate {
    pub(crate) fn recorded(self, capacities: &Limits) -> Candidate<RecordedLine> {
        let replay = Replay::capture(&self, capacities);
        Candidate {
            configured: self.configured,
            line: RecordedLine::new(self.line, replay),
            process: self.process,
            rated_kw: self.rated_kw,
            idle_kw: self.idle_kw,
        }
    }
}

impl Document {
    /// A detached suggestion can depend on a capped, already-installed line
    /// as well as its additions. This includes the original choices from a
    /// legacy order, which another host might have migrated differently.
    pub fn configured_lines(&self) -> Vec<RecordedLine> {
        let world = self.project().world();
        world
            .iter::<Line>()
            .map(|(e, line)| {
                let replay = world.get::<Replay>(e).expect("published line was checked");
                RecordedLine::new(line.clone(), replay.clone())
            })
            .collect()
    }

    /// Check the entire declared setup without generating choices or
    /// materializing another copy of the snapshot.
    pub fn verify_configured(&self, lines: &[RecordedLine]) -> Result<(), String> {
        let world = self.project().world();
        let mut expected = lines.iter();
        for (entity, line) in world.iter::<Line>() {
            let Some(record) = expected.next().filter(|record| {
                record.kind == line.kind
                    && record.choice == line.choice
                    && record.max_machines == line.max_machines
            }) else {
                return Err(format!(
                    "已配置的 {} 产线 {} 与原方案不兼容，请检查选择、上限和顺序后重新规划",
                    line.kind, line.choice
                ));
            };
            let actual = world
                .get::<Replay>(entity)
                .expect("published line was checked");
            if record.replay != *actual {
                return Err(format!(
                    "已配置的 {} 产线 {} 与原方案不兼容，{}，请重新规划",
                    line.kind,
                    line.choice,
                    record.replay.difference(actual)
                ));
            }
        }
        if let Some(missing) = expected.next() {
            return Err(format!(
                "缺少原方案依赖的 {} 产线 {}，请重新规划",
                missing.kind, missing.choice
            ));
        }
        Ok(())
    }
}

impl Project {
    /// Called after expanding just the configured rows, including installed
    /// constraints. An edit to this project's own rules or sites can change
    /// those rows. A proposal or file from elsewhere must first match.
    pub(crate) fn bind(
        &mut self,
        choices: &Choices,
        previous: Option<&Self>,
        import_legacy_draws: bool,
    ) -> Result<(), String> {
        if import_legacy_draws {
            let mut seen = BTreeSet::new();
            for k in choices.capacities.keys() {
                if !seen.insert(k.owner.legacy_name(&k.key)) {
                    return Err(format!(
                        "旧工程中的容量 {k} 有多个可能的来源，请重新确认产线"
                    ));
                }
            }
        }
        let mut changes = Vec::new();
        let mut candidates = choices.candidates.iter();
        for (entity, line) in self.world.iter::<Line>() {
            let row = candidates
                .next()
                .expect("one expansion per configured line");
            debug_assert!(row.configured && line.kind == row.line.kind);
            let actual = Replay::capture(row, &choices.capacities);
            if let Some(expected) = self.world.get::<Replay>(entity) {
                if *expected == actual {
                    continue;
                }
                let local = previous.is_some_and(|p| {
                    p.world.get::<Line>(entity) == Some(line)
                        && p.world.get::<Replay>(entity) == Some(expected)
                });
                if !local && !(import_legacy_draws && *expected == actual.as_legacy()) {
                    return Err(format!(
                        "{} 产线 {} 的物理展开与原方案不兼容，{}，请核对机制后重新规划",
                        line.kind,
                        line.choice,
                        expected.difference(&actual)
                    ));
                }
            }
            changes.push((entity, actual));
        }
        debug_assert!(candidates.next().is_none());
        for (entity, replay) in changes {
            self.world.insert(entity, replay);
        }
        Ok(())
    }
}
