//! Optional stock-flow audit. A projected LP estimates the loss margin
//! before starting the game. Measurements live in separate files and
//! never replace the physical delivery checks.
use super::{SuiteOptions, lua_escape_long_string};
use metatorio_blueprint::{FactoryPlan, FluidPortRegistry, GeneratedBlueprint};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

#[path = "dynamics/balance.rs"]
mod balance;
#[path = "dynamics/history.rs"]
mod history;

const STEP: u32 = 1800;
type Point = [f64; 2];

fn signal(name: &str) -> String {
    if name.contains('@') {
        name.to_owned()
    } else {
        format!("{name}@normal")
    }
}

pub(super) fn selection(text: &str) -> Result<Vec<String>, String> {
    if text.trim() == "*" {
        return Ok(vec!["*".into()]);
    }
    let mut seen = BTreeSet::new();
    for raw in text.split(',').map(str::trim) {
        let key = signal(raw);
        let (name, quality) = key.split_once('@').unwrap();
        if name.is_empty()
            || name == "*"
            || name.starts_with("fluid:")
            || quality.is_empty()
            || quality.contains('@')
            || !seen.insert(key)
        {
            return Err(format!(
                "expected distinct internal item[@quality] keys, got {raw:?}"
            ));
        }
    }
    Ok(seen.into_iter().collect())
}

#[derive(Debug, Serialize)]
struct Receiver {
    branch: usize,
    recipe: String,
    planned_per_sec: f64,
    /// Expected loss per input of an isolated self-return, never a
    /// measured count of destroyed items.
    loss_fraction: Option<f64>,
}

#[derive(Debug, Serialize)]
struct Projection {
    planned_use_per_sec: f64,
    planned_loss_per_sec: f64,
    full: balance::Limits,
    threshold: balance::Limits,
    receivers: Vec<Receiver>,
    auxiliary_feeds: Vec<Point>,
    #[serde(skip)]
    machines: Vec<Vec<Point>>,
}

#[derive(Debug, Serialize)]
struct Disposal {
    machine: String,
    /// Zero for standby-only outlets. This is not the observed drain rate.
    overflow_per_sec: f64,
    per_item: metatorio_blueprint::fluid_ports::ReclamationWork,
}

#[derive(Debug, Serialize)]
pub(super) struct Audit {
    /// Prototype load estimate. No physical capacity is inferred from it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    disposal: BTreeMap<String, Disposal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    absorption: Option<metatorio_blueprint::extract::Absorption>,
    items: BTreeMap<String, Projection>,
    #[serde(skip)]
    exclude: Vec<Point>,
    #[serde(skip)]
    plan: FactoryPlan,
    #[serde(skip)]
    relief: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Frame {
    tick: u32,
    items: BTreeMap<String, Stock>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Stock {
    belts: u64,
    boxes: u64,
    carried: u64,
    auxiliary: u64,
    branches: Vec<Intake>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Intake {
    dropped: u64,
    stock: u64,
    empty: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hands: Option<HandTicks>,
}

/// Mutually exclusive statuses counted only on single-ingredient
/// receivers. A multi-input machine may have a shared or filtered hand.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct HandTicks {
    arms: u32,
    source: u64,
    batch: u64,
    destination: u64,
}
impl HandTicks {
    fn delta(&self, earlier: &Self, ticks: u32) -> Option<Self> {
        let d = Self {
            arms: self.arms,
            source: self.source.checked_sub(earlier.source)?,
            batch: self.batch.checked_sub(earlier.batch)?,
            destination: self.destination.checked_sub(earlier.destination)?,
        };
        let total = d.source.checked_add(d.batch)?.checked_add(d.destination)?;
        (d.arms == earlier.arms && d.arms > 0 && total <= u64::from(ticks) * u64::from(d.arms))
            .then_some(d)
    }
}

impl Audit {
    pub fn new(
        generated: &GeneratedBlueprint,
        ports: &FluidPortRegistry,
        options: &SuiteOptions,
        productivity: impl Fn(&str) -> f64,
    ) -> Result<Option<Self>, String> {
        if options.flow_audit.is_empty() {
            return Ok(None);
        }
        let plan = &generated.plan;
        let layout = &generated.layout_report;
        let entities = &generated.blueprint.entities;
        let relief: BTreeSet<_> = layout
            .recovery_loops
            .iter()
            .map(|q| signal(&q.item))
            .collect();
        let watched = super::intermediates::watched(plan, ports);
        let at = |id| {
            entities
                .iter()
                .find(|e| e.entity_number == id)
                .map(|e| [e.position.x, e.position.y])
                .ok_or_else(|| format!("missing flow audit entity {id}"))
        };
        let mut exclude = vec![];
        for q in &layout.recovery_loops {
            for id in q.hands.into_iter().chain(q.bins) {
                exclude.push(at(id)?);
            }
        }
        let mut items = BTreeMap::new();
        let selected = if options.flow_audit == ["*"] {
            &watched
        } else {
            &options.flow_audit
        };
        if selected.is_empty() {
            eprintln!("  [LP] no eligible internal items in {}", plan.name);
            return Ok(None);
        }
        for key in selected {
            if !watched.contains(key) {
                return Err(format!(
                    "{}: flow audit requires an unseeded, nonperishable internal item, got {key}",
                    plan.name
                ));
            }
            let receivers = balance::consumers(plan, key);
            let mut machines = vec![];
            let mut planned_use_per_sec = 0.;
            let mut planned_loss_per_sec = 0.;
            for r in &receivers {
                let row = &layout.branch_layouts[r.branch];
                let points: Vec<_> = entities
                    .iter()
                    .filter(|e| {
                        e.name == row.machine && row.contains_machine(e.position.x, e.position.y)
                    })
                    .map(|e| [e.position.x, e.position.y])
                    .collect();
                if points.len() != row.machine_count || points.is_empty() {
                    return Err(format!(
                        "ambiguous flow audit receivers for {key} at branch {}",
                        r.branch
                    ));
                }
                machines.push(points);
                if let Some(f) = r.loss_fraction {
                    planned_loss_per_sec += f * r.planned_per_sec;
                } else {
                    planned_use_per_sec += r.planned_per_sec;
                }
            }
            let auxiliary_feeds = layout
                .recovery_loops
                .iter()
                .filter(|q| signal(&q.item) == *key)
                .map(|q| at(q.feed))
                .collect::<Result<_, _>>()?;
            let project = |fraction| {
                balance::limits(plan, &relief, key, fraction)
                    .map_err(|e| format!("{}: {key} at {fraction:.4} of demand: {e}", plan.name))
            };
            let full = project(1.)?;
            let threshold = project(options.min_ratio)?;
            eprintln!(
                "  [LP] {key}: nominal use {planned_use_per_sec:.4}/s, net loss {planned_loss_per_sec:.4}/s, loss ceilings {:.4}/s at target and {:.4}/s at {:.1}%",
                full.maximum_loss_per_sec,
                threshold.maximum_loss_per_sec,
                100. * options.min_ratio
            );
            items.insert(
                key.clone(),
                Projection {
                    planned_use_per_sec,
                    planned_loss_per_sec,
                    receivers,
                    auxiliary_feeds,
                    machines,
                    full,
                    threshold,
                },
            );
        }
        let mut disposal = BTreeMap::new();
        for (key, rate) in plan
            .overflow_items
            .iter()
            .map(|(k, r)| (k, *r))
            .chain(layout.recovery_loops.iter().map(|q| (&q.item, 0.)))
        {
            let item = signal(key);
            if disposal.contains_key(&item) {
                continue;
            }
            for b in &plan.branches {
                if b.is_direct_drop
                    && b.item_outputs.iter().any(|(k, _)| k == key)
                    && let Some(per_item) = ports.reclamation_work(b, key, &productivity)
                {
                    disposal.insert(
                        item,
                        Disposal {
                            machine: b.machine.clone(),
                            overflow_per_sec: rate,
                            per_item,
                        },
                    );
                    break;
                }
            }
        }
        Ok(Some(Self {
            disposal,
            absorption: plan.absorption(layout.recovery_loops.iter().map(|q| q.item.as_str())),
            items,
            exclude,
            plan: plan.clone(),
            relief,
        }))
    }

    pub fn offline(&self, out: &Path, slug: &str) -> std::io::Result<()> {
        self.write(out, slug, BTreeMap::new())
    }

    fn write(
        &self,
        out: &Path,
        slug: &str,
        measured: BTreeMap<&str, history::Report>,
    ) -> std::io::Result<()> {
        let joint = balance::joint(&self.plan, &self.relief, &self.items, &measured)
            .map_err(std::io::Error::other)?;
        #[derive(Serialize)]
        struct Report<'a> {
            #[serde(flatten)]
            audit: &'a Audit,
            #[serde(skip_serializing_if = "BTreeMap::is_empty")]
            measured: BTreeMap<&'a str, history::Report>,
            #[serde(skip_serializing_if = "BTreeMap::is_empty")]
            joint: BTreeMap<&'static str, balance::Joint>,
        }
        std::fs::write(
            out.join(format!("{slug}.dynamics.json")),
            serde_json::to_vec_pretty(&Report {
                audit: self,
                measured,
                joint,
            })?,
        )
    }

    pub fn configure(&self, lua: &mut String) {
        fn points(lua: &mut String, ps: &[Point]) {
            lua.push('{');
            for [x, y] in ps {
                write!(lua, "{{{x},{y}}},").unwrap();
            }
            lua.push('}');
        }
        write!(lua, "      flow = {{step={STEP}, exclude=").unwrap();
        points(lua, &self.exclude);
        lua.push_str(", items={\n");
        for (k, p) in &self.items {
            let (name, quality) = k.split_once('@').unwrap();
            writeln!(
                lua,
                "        {{key={}, name={}, quality={}, receivers={{",
                lua_escape_long_string(k),
                lua_escape_long_string(name),
                lua_escape_long_string(quality)
            )
            .unwrap();
            for (group, r) in p.machines.iter().zip(&p.receivers) {
                let single = self.plan.branches[r.branch].item_inputs.len() == 1;
                write!(lua, "{{single={single},points=").unwrap();
                points(lua, group);
                lua.push_str("},");
            }
            lua.push_str("}, feeds=");
            points(lua, &p.auxiliary_feeds);
            lua.push_str("},\n");
        }
        lua.push_str("      }},\n");
    }

    pub fn analyse(
        &self,
        frames: &[Frame],
        opt: &SuiteOptions,
        dir: &Path,
        slug: &str,
    ) -> Result<(), String> {
        let end = opt.warmup_ticks + 2 * opt.window_ticks + opt.sustain_ticks;
        let mut ticks: BTreeSet<_> = (0..=end).step_by(STEP as usize).collect();
        ticks.extend([
            opt.warmup_ticks,
            opt.warmup_ticks + opt.window_ticks,
            opt.warmup_ticks + 2 * opt.window_ticks,
            end,
        ]);
        if frames.iter().map(|s| s.tick).ne(ticks)
            || frames.iter().any(|s| s.items.keys().ne(self.items.keys()))
        {
            return Err("inconsistent flow samples or missing measurement boundary".into());
        }
        let mut measured = BTreeMap::new();
        for (key, p) in &self.items {
            let report = history::analyse(frames, key, p, opt)?;
            report.print(key);
            measured.insert(key.as_str(), report);
        }
        self.write(dir, slug, measured).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_reasons_are_disjoint_per_hand_tick() {
        let initial = HandTicks {
            arms: 2,
            source: 5,
            batch: 7,
            destination: 0,
        };
        let mut end = HandTicks {
            arms: 2,
            source: 12,
            batch: 10,
            destination: 10,
        };
        assert_eq!(end.delta(&initial, 10).unwrap().source, 7);
        assert!(end.delta(&initial, 9).is_none());
        end.arms = 3;
        assert!(end.delta(&initial, 10).is_none());
        end.arms = 2;
        end.batch = 6;
        assert!(end.delta(&initial, 10).is_none());
    }
}
