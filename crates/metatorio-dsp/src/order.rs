//! Project entities live in a separate World from the immutable item catalog.
//! A field omitted by a patch is left alone. Replacing a collection only
//! changes entities of that type, and a rejected draft is simply discarded.
use crate::{
    catalog::{BuiltBy, Catalog, Extraction, Miner},
    constraint::{Constraint, Definition},
};
use metatorio_ecs::{Entity, World};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

mod replay;
pub use replay::{RecordedLine, Replay};

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub item: i32,
    pub per_second: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Supply {
    pub item: i32,
    /// Objective units for one item/s purchased.
    pub cost: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_per_second: Option<f64>,
}

/// A placement with the declared coverage must exist for each machine.
/// Two drills need not reach the same number of nodes at the same site.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    pub machine: i32,
    pub nodes: u32,
}

/// Drills cover a number of veins, pumps draw a particular ocean, and a
/// well has a current observed yield. None consumes an imaginary ore input.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum Deposit {
    Ore { vein: i32, coverage: Vec<Coverage> },
    Ocean { item: i32 },
    Oil { base_per_second: f64 },
}

impl Deposit {
    pub fn source(&self) -> Extraction {
        match self {
            Self::Ore { .. } => Extraction::Vein,
            Self::Ocean { .. } => Extraction::Water,
            Self::Oil { .. } => Extraction::Oil,
        }
    }

    pub fn accepts(&self, machine: i32) -> bool {
        match self {
            Self::Ore { coverage, .. } => coverage.iter().any(|c| c.machine == machine),
            _ => true,
        }
    }

    fn check(&self, catalog: &Catalog) -> Result<(), String> {
        if let Self::Ore { vein, coverage } = self {
            if catalog.vein(*vein)?.product == 1007 || coverage.is_empty() {
                return Err("矿机需要固体矿脉和每种机型的覆盖数，原油请指定油井产量".into());
            }
            let mut seen = BTreeSet::new();
            for c in coverage {
                if !seen.insert(c.machine)
                    || c.nodes == 0
                    || !catalog
                        .item_component::<Miner>(c.machine)
                        .is_some_and(|m| m.source == Extraction::Vein)
                {
                    return Err(format!("矿区机型 {} 重复、不匹配或覆盖数无效", c.machine));
                }
            }
        } else {
            self.pump(catalog)?;
        }
        Ok(())
    }

    /// Units at a one-second drill period and baseline mining technology.
    pub fn yield_at_one_second(
        &self,
        catalog: &Catalog,
        machine: i32,
    ) -> Result<(i32, f64), String> {
        if let Self::Ore { vein, coverage } = self {
            let c = coverage
                .iter()
                .find(|c| c.machine == machine)
                .ok_or_else(|| format!("矿区没有机型 {machine} 的覆盖数"))?;
            Ok((catalog.vein(*vein)?.product, f64::from(c.nodes)))
        } else {
            self.pump(catalog)
        }
    }

    fn pump(&self, catalog: &Catalog) -> Result<(i32, f64), String> {
        match *self {
            Self::Ore { .. } => Err("矿脉不能使用泵".into()),
            Self::Ocean { item } => {
                // Water and sulfuric acid are the two pumpable vanilla oceans.
                if !matches!(item, 1000 | 1116) || !catalog.item(item)?.fluid {
                    return Err("原版水泵只支持水或硫酸海".into());
                }
                Ok((item, 1.0))
            }
            Self::Oil { base_per_second } => {
                if !positive(base_per_second) || !catalog.item(1007)?.fluid {
                    return Err("油井需要正的基础原油产量".into());
                }
                Ok((1007, base_per_second))
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Site {
    pub id: String,
    pub deposit: Deposit,
    /// 所有机型共享的可用位置数。正整数表示已知上限，null 表示规划时不限位置，仍需现场核实。
    #[serde(deserialize_with = "Option::deserialize")]
    #[schemars(schema_with = "Option::<u32>::json_schema")]
    pub positions: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Line {
    /// Registered process family. The family validates its own native choice.
    pub kind: String,
    pub choice: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_machines: Option<f64>,
}

fn one() -> f64 {
    1.
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    /// By default every item balances exactly, including coproducts.
    #[serde(default)]
    pub allow_surplus: Vec<i32>,
    /// A whitelist. An explicit empty list forbids every machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machines: Option<Vec<i32>>,
    #[serde(default)]
    pub exclude: Vec<i32>,
    /// IDs active at this instant. Omission means an unrestricted sandbox.
    /// A present empty list only opens methods with no research gate.
    /// Research grants methods, it does not infer bonuses, inventories or
    /// trigger additional research via the prerequisite graph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub researched: Option<Vec<i32>>,
    /// Mining technology speed multiplier at the current planning epoch.
    #[serde(default = "one")]
    pub mining_speed: f64,
    /// Rated working power of active machine equivalents, excluding idle
    /// power, inserters, belts and logistics. Not the built grid's peak.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rated_kw: Option<f64>,
    /// Added to the unit machine cost per rated kW.
    #[serde(default)]
    pub cost_per_kw: f64,
    /// Per-family generation options. Unknown or unavailable families fail.
    #[serde(default)]
    pub parameters: BTreeMap<String, Value>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            allow_surplus: Vec::new(),
            machines: None,
            exclude: Vec::new(),
            researched: None,
            mining_speed: 1.,
            max_rated_kw: None,
            cost_per_kw: 0.,
            parameters: BTreeMap::new(),
        }
    }
}

impl Rules {
    pub(crate) fn permits(&self, machine: i32) -> bool {
        self.machines
            .as_ref()
            .is_none_or(|ids| ids.contains(&machine))
    }
}

/// File boundary only. Runtime queries and edits operate on entities.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Order {
    /// A hand-authored order may omit the contract. Saved plans must
    /// preserve the physical basis of every configured line.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "contract"
    )]
    pub schema_version: Option<metatorio_games::FileContract>,
    pub targets: Vec<Target>,
    #[serde(default)]
    pub supplies: Vec<Supply>,
    #[serde(default)]
    pub sites: Vec<Site>,
    #[serde(default)]
    pub lines: Vec<RecordedLine<Option<Replay>>>,
    #[serde(default)]
    pub rules: Rules,
    /// Frozen constraints by stable instance ID. Older orders have none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub constraints: BTreeMap<String, Definition>,
}

fn contract<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<metatorio_games::FileContract>, D::Error> {
    metatorio_games::FileContract::deserialize(d).map(Some)
}

impl Order {
    const SCOPED_CAPACITIES: &'static str = "scoped-capacities";

    fn uses_scoped_capacities(&self) -> bool {
        self.lines
            .iter()
            .any(|line| line.replay.as_ref().is_some_and(Replay::scoped_draws))
    }

    pub(crate) fn legacy_capacities(&self) -> Result<bool, String> {
        let legacy = self
            .lines
            .iter()
            .any(|line| line.replay.as_ref().is_some_and(Replay::legacy_draws));
        if legacy
            && (self.uses_scoped_capacities()
                || self
                    .schema_version
                    .as_ref()
                    .is_some_and(|v| v.requires.iter().any(|r| r == Self::SCOPED_CAPACITIES)))
        {
            return Err("产线回放缺少已声明的容量归属".into());
        }
        Ok(legacy)
    }

    fn features(&self) -> metatorio_games::FileFeatures {
        metatorio_games::FileFeatures::new(crate::GAME)
            .uses("line-replay", !self.lines.is_empty())
            .uses(Self::SCOPED_CAPACITIES, self.uses_scoped_capacities())
            .uses("frozen-constraints", !self.constraints.is_empty())
            .uses(
                "unbounded-site-positions",
                self.sites.iter().any(|site| site.positions.is_none()),
            )
    }
}

/// A missing key keeps the current value. For an explicit key, both
/// decoding and the form schema use T, including null only if T admits it.
#[derive(Default, Debug, Serialize, JsonSchema)]
#[serde(untagged)]
#[schemars(with = "T", inline)]
pub enum Update<T> {
    #[default]
    Keep,
    Set(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Update<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        T::deserialize(d).map(Self::Set)
    }
}

impl<T> Update<T> {
    fn unchanged(&self) -> bool {
        matches!(self, Self::Keep)
    }

    fn apply(self, current: &mut T) -> bool
    where
        T: PartialEq,
    {
        if let Self::Set(next) = self
            && next != *current
        {
            *current = next;
            true
        } else {
            false
        }
    }
}

/// 只更新提交的规则。列表整段替换，未提交的规则保持原样。
#[derive(Default, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RuleChange {
    /// 允许余量的物品编号。[] 表示所有物品精确平衡。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub allow_surplus: Update<Vec<i32>>,
    /// 设备白名单。[] 禁用所有设备，null 解除限制。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub machines: Update<Option<Vec<i32>>>,
    /// 排除的工艺编号。[] 取消排除。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub exclude: Update<Vec<i32>>,
    /// 已解锁科技。[] 表示尚未研究，null 解除科技限制。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub researched: Update<Option<Vec<i32>>>,
    /// 采集速度倍率。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub mining_speed: Update<f64>,
    /// 额定工作功率上限（kW）。null 解除限制。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub max_rated_kw: Update<Option<f64>>,
    /// 每千瓦额定功率的附加成本。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub cost_per_kw: Update<f64>,
    /// 按机制族整段替换参数。某族的值为 null 时仅清除该族，{} 不改变任何族。
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, Value>,
}

impl Rules {
    fn update_parameter(&mut self, family: String, replacement: Option<Value>) -> bool {
        let Some(value) = replacement else {
            return self.parameters.remove(&family).is_some();
        };
        if self.parameters.get(&family) == Some(&value) {
            return false;
        }
        self.parameters.insert(family, value);
        true
    }
}

impl RuleChange {
    fn apply(self, rules: &mut Rules) -> bool {
        let mut changed = self.allow_surplus.apply(&mut rules.allow_surplus);
        changed |= self.machines.apply(&mut rules.machines);
        changed |= self.exclude.apply(&mut rules.exclude);
        changed |= self.researched.apply(&mut rules.researched);
        changed |= self.mining_speed.apply(&mut rules.mining_speed);
        changed |= self.max_rated_kw.apply(&mut rules.max_rated_kw);
        changed |= self.cost_per_kw.apply(&mut rules.cost_per_kw);
        for (family, replacement) in self.parameters {
            // Only the batch patch reserves JSON null for removal.
            changed |=
                rules.update_parameter(family, (!replacement.is_null()).then_some(replacement));
        }
        changed
    }
}

/// 只改动提交的字段。目标、外供、地点和产线按列表整段替换。
#[derive(Default, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Change {
    /// 替换全部目标，至少保留一个。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub targets: Update<Vec<Target>>,
    /// 替换全部外供，[] 清空。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub supplies: Update<Vec<Supply>>,
    /// 替换全部采集地点，[] 清空。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub sites: Update<Vec<Site>>,
    /// 替换全部产线，[] 清空。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub lines: Update<Vec<Line>>,
    /// 按字段修改规则。
    #[serde(skip_serializing_if = "Update::unchanged")]
    pub rules: Update<RuleChange>,
    /// 按编号替换冻结约束。某项为 null 时仅删除该项，其余约束不变。
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub constraints: BTreeMap<String, Option<Definition>>,
}

pub(crate) fn positive(x: f64) -> bool {
    x.is_finite() && x > 0.
}
pub(crate) fn nonnegative(x: f64) -> bool {
    x.is_finite() && x >= 0.
}

fn collect<T: Clone + Send + Sync + 'static>(world: &World) -> Vec<T> {
    world.iter::<T>().map(|(_, v)| v.clone()).collect()
}

fn add<T: Clone + Send + Sync + 'static>(world: &mut World, values: Vec<T>) {
    for value in values {
        let e = world.spawn();
        world.insert(e, value);
    }
}

#[derive(Clone)]
pub struct Project {
    world: World,
    root: Entity,
}

impl Project {
    pub(crate) fn new(file: Order) -> Result<Self, String> {
        if let Some(declared) = &file.schema_version {
            file.features().check(declared)?;
        }
        let mut world = World::default();
        let root = world.spawn();
        world.insert(root, file.rules);
        add(&mut world, file.targets);
        add(&mut world, file.supplies);
        add(&mut world, file.sites);
        for record in file.lines {
            let (line, replay) = record.into_parts();
            let entity = world.spawn();
            if let Some(replay) = replay {
                world.insert(entity, replay);
            } else if file.schema_version.is_some() {
                return Err(format!("{} 产线缺少物理回放数据", line.kind));
            }
            world.insert(entity, line);
        }
        for (id, definition) in file.constraints {
            let entity = world.spawn();
            world.insert(entity, Constraint { id, definition });
        }
        Ok(Self { world, root })
    }
    pub fn world(&self) -> &World {
        &self.world
    }
    pub fn rules(&self) -> &Rules {
        self.world.get(self.root).expect("project rules")
    }
    pub fn constraint(&self, id: &str) -> Option<&Definition> {
        self.world
            .iter::<Constraint>()
            .find_map(|(_, c)| (c.id == id).then_some(&c.definition))
    }
    pub fn site(&self, id: &str) -> Result<&Site, String> {
        self.world
            .iter::<Site>()
            .find_map(|(_, s)| (s.id == id).then_some(s))
            .ok_or_else(|| format!("未知采集地点 {id}"))
    }
    pub fn save(&self) -> Order {
        let mut file = Order {
            schema_version: None,
            targets: collect(&self.world),
            supplies: collect(&self.world),
            sites: collect(&self.world),
            lines: self
                .world
                .iter::<Line>()
                .map(|(e, line)| {
                    RecordedLine::new(line.clone(), self.world.get::<Replay>(e).cloned())
                })
                .collect(),
            rules: self.rules().clone(),
            constraints: self
                .world
                .iter::<Constraint>()
                .map(|(_, c)| (c.id.clone(), c.definition.clone()))
                .collect(),
        };
        file.schema_version = Some(file.features().contract());
        file
    }
    pub(crate) fn check(&self, c: &Catalog) -> Result<crate::catalog::Grants, String> {
        let mut goals = BTreeSet::new();
        for (_, t) in self.world.iter::<Target>() {
            c.item(t.item)?;
            if !positive(t.per_second) || !goals.insert(t.item) {
                return Err(format!("目标物品 {} 重复或需求率无效", t.item));
            }
        }
        if goals.is_empty() {
            return Err("请指定每秒生产目标".into());
        }
        let mut supplies = BTreeSet::new();
        for (_, s) in self.world.iter::<Supply>() {
            c.item(s.item)?;
            if !nonnegative(s.cost)
                || s.max_per_second.is_some_and(|x| !nonnegative(x))
                || !supplies.insert(s.item)
            {
                return Err(format!("外供物品 {} 重复或价格、上限无效", s.item));
            }
        }
        let mut sites = BTreeSet::new();
        for (_, s) in self.world.iter::<Site>() {
            if s.id.trim().is_empty() || !sites.insert(&s.id) || s.positions == Some(0) {
                return Err(format!("采集地点 {:?} 重复或位置数无效", s.id));
            }
            s.deposit.check(c)?;
        }
        for (_, l) in self.world.iter::<Line>() {
            if l.max_machines.is_some_and(|x| !nonnegative(x)) {
                return Err(format!("{} 设备数上限无效", l.kind));
            }
        }
        let rules = self.rules();
        if !positive(rules.mining_speed)
            || !nonnegative(rules.cost_per_kw)
            || rules.max_rated_kw.is_some_and(|x| !nonnegative(x))
        {
            return Err("采集倍率、额定功率上限或功率成本无效".into());
        }
        for list in [
            &rules.allow_surplus,
            rules.machines.as_deref().unwrap_or_default(),
        ] {
            let mut seen = BTreeSet::new();
            for &id in list {
                c.item(id)?;
                if !seen.insert(id) {
                    return Err(format!("规则中的物品 {id} 重复"));
                }
            }
        }
        if let Some(ids) = &rules.machines
            && let Some(id) = ids
                .iter()
                .find(|&&id| c.item_component::<BuiltBy>(id).is_none())
        {
            return Err(format!("设备白名单中 {id} 不是可建造设备"));
        }
        let progress = if let Some(ids) = &rules.researched {
            let mut seen = BTreeSet::new();
            for &id in ids {
                let t = c.technology(id)?;
                if !t.can_record() || !seen.insert(id) {
                    return Err(format!("科技 {id} 重复或不可用"));
                }
            }
            Some(seen)
        } else {
            None
        };
        let mut seen = BTreeSet::new();
        for &id in &rules.exclude {
            if !seen.insert(id) || !c.has_process(id) {
                return Err(format!("被排除的工艺 {id} 重复或不存在"));
            }
        }
        Ok(progress.map(|grants| c.grants(&grants)))
    }
}

/// A private working snapshot. A provider cannot remove the rules entity or
/// mutate the published catalog. Rollback and history share untouched pages.
pub struct Draft {
    project: Project,
    changed: bool,
    adopting: bool,
}

impl Draft {
    pub(crate) fn new(project: &Project) -> Self {
        Self {
            project: project.clone(),
            changed: false,
            adopting: false,
        }
    }
    pub(crate) fn finish(self) -> Option<(Project, bool)> {
        self.changed.then_some((self.project, self.adopting))
    }
    pub fn project(&self) -> &Project {
        &self.project
    }

    fn replace<T: Clone + PartialEq + Send + Sync + 'static>(&mut self, values: Update<Vec<T>>) {
        let Update::Set(values) = values else {
            return;
        };
        let w = &mut self.project.world;
        if w.iter::<T>().map(|(_, v)| v).eq(&values) {
            return;
        }
        let old: Vec<_> = w.iter::<T>().map(|(e, _)| e).collect();
        for e in old {
            w.despawn(e);
        }
        add(w, values);
        self.changed = true;
    }

    /// Preserve the entity (and any attached components) when changing a
    /// single boundary. Unrelated inputs and decisions stay untouched.
    pub(crate) fn upsert<T: Clone + PartialEq + Send + Sync + 'static>(
        &mut self,
        matches: impl Fn(&T) -> bool,
        value: Option<T>,
    ) {
        let world = &mut self.project.world;
        let old = world.iter::<T>().find_map(|(e, v)| matches(v).then_some(e));
        match (old, value) {
            (Some(e), Some(v)) if world.get::<T>(e) == Some(&v) => return,
            (Some(e), Some(v)) => {
                world.insert(e, v);
            }
            (Some(e), None) => {
                world.despawn_ordered::<T>(e);
            }
            (None, Some(v)) => {
                let e = world.spawn();
                world.insert(e, v);
            }
            (None, None) => return,
        }
        self.changed = true;
    }

    pub fn target(&mut self, item: i32, rate: Option<f64>) {
        self.upsert(
            |t: &Target| t.item == item,
            rate.map(|per_second| Target { item, per_second }),
        );
    }

    pub fn supply(&mut self, item: i32, terms: Option<(f64, Option<f64>)>) {
        self.upsert(
            |s: &Supply| s.item == item,
            terms.map(|(cost, max_per_second)| Supply {
                item,
                cost,
                max_per_second,
            }),
        );
    }

    pub fn append_line(&mut self, line: Line) {
        let e = self.project.world.spawn();
        self.project.world.insert(e, line);
        self.changed = true;
    }

    /// Row positions are local to the current worksheet ticket.
    #[cfg(feature = "editors")]
    fn line_at(&self, index: usize) -> Result<(Entity, &Line), String> {
        self.project
            .world
            .iter::<Line>()
            .nth(index)
            .ok_or_else(|| "指定的产线已不存在".into())
    }

    #[cfg(feature = "editors")]
    pub(crate) fn remove_line(&mut self, index: usize) -> Result<(), String> {
        let (entity, _) = self.line_at(index)?;
        self.changed |= self.project.world.despawn_ordered::<Line>(entity);
        Ok(())
    }

    #[cfg(feature = "editors")]
    pub(crate) fn set_line_limit(
        &mut self,
        index: usize,
        limit: Option<f64>,
    ) -> Result<(), String> {
        let (entity, line) = self.line_at(index)?;
        if line.max_machines != limit {
            self.project
                .world
                .get_mut::<Line>(entity)
                .expect("configured line")
                .max_machines = limit;
            self.changed = true;
        }
        Ok(())
    }

    /// Carry the planner's evidence across detached actions. The installed
    /// families must reproduce this line before the draft can be published.
    pub fn append_recorded(&mut self, record: RecordedLine) {
        let (line, replay) = record.into_parts();
        let e = self.project.world.spawn();
        self.project.world.insert(e, line);
        self.project.world.insert(e, replay);
        self.changed = true;
        self.adopting = true;
    }

    pub fn apply(&mut self, patch: Change) {
        self.replace(patch.targets);
        self.replace(patch.supplies);
        self.replace(patch.sites);
        self.replace(patch.lines);
        for (id, definition) in patch.constraints {
            self.upsert(
                |c: &Constraint| c.id == id,
                definition.map(|definition| Constraint {
                    id: id.clone(),
                    definition,
                }),
            );
        }
        if let Update::Set(change) = patch.rules {
            self.update_rules(change);
        }
    }

    pub fn update_rules(&mut self, change: RuleChange) {
        self.edit_rules(|rules| change.apply(rules));
    }

    /// None removes a family setting. A present setting can itself encode as null.
    pub fn update_parameter(&mut self, family: String, replacement: Option<Value>) {
        self.edit_rules(|rules| rules.update_parameter(family, replacement));
    }

    fn edit_rules(&mut self, apply: impl FnOnce(&mut Rules) -> bool) {
        let rules = self
            .project
            .world
            .get_mut::<Rules>(self.project.root)
            .expect("project rules");
        self.changed |= apply(rules);
    }
}
