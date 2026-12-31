//! A native DSP extension point. A family owns its typed choices and
//! generation settings. Both handwritten lines and generated choices pass
//! through the same physical expansion before any matrix is built.
use crate::{
    GAME,
    catalog::{BuiltBy, Catalog, Exchanger, Grants, Item, MAX_CARGO_STACK, Power},
    order::{Line, Project, positive},
};
use metatorio_games::{Capability, Games, Provider};
use metatorio_solver::AIndexMap;
use schemars::JsonSchema;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

mod composition;
pub use composition::Basis;
use composition::Batches;
mod settings;
pub use settings::{SettingsEditor, SettingsRow};

#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub catalog: &'a Catalog,
    pub project: &'a Project,
    grants: &'a Grants,
    families: &'a Families,
    caller: Option<&'a BoundFamily<'a>>,
    batches: Option<&'a Batches>,
}

impl Context<'_> {
    /// Explicit grants apply to methods, never to all ways of making an item.
    pub fn researched(self, method: i32) -> bool {
        self.catalog.process_entity(method).is_some_and(|entity| {
            self.grants
                .as_ref()
                .is_none_or(|active| active.contains(&entity))
        })
    }

    pub fn permits_process(self, method: i32) -> bool {
        self.researched(method) && !self.project.rules().exclude.contains(&method)
    }

    /// Construction access is independent of whether the planner should
    /// *produce* buildings. Non-machine infrastructure uses this too.
    pub fn equipment_unlocked(self, item: i32) -> bool {
        match self.grants {
            Some(active) => self
                .catalog
                .item_entity(item)
                .is_ok_and(|entity| active.contains(&entity)),
            None => self.catalog.item_component::<BuiltBy>(item).is_some(),
        }
    }

    pub fn permits_machine(self, item: i32) -> bool {
        self.project.rules().permits(item) && self.equipment_unlocked(item)
    }
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord, Serialize, serde::Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Feed,
    Product,
    Return,
}

/// A homogeneous stream, identified before any ports are netted. In the
/// base game proliferation points belong to the cargo, not the recipe or
/// the item prototype. Two differently coated streams are not fungible.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, PartialOrd, Ord, Serialize)]
pub struct Material {
    pub item: i32,
    pub points: u8,
}

impl Material {
    pub const fn raw(item: i32) -> Self {
        Self { item, points: 0 }
    }

    pub fn label(self, catalog: &Catalog) -> Result<String, String> {
        let name = &catalog.item(self.item)?.name;
        Ok(if self.points == 0 {
            name.clone()
        } else {
            format!("{name} · {} 点", self.points)
        })
    }
}

/// Amount per native activity, in items. The activity can be a craft,
/// an extracted item, a conversion group or any other conserved batch.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Port {
    #[serde(flatten)]
    pub material: Material,
    pub direction: Direction,
    pub units: f64,
    /// Maximum items in a newly emitted cargo, before external stacking
    /// or diversion. None means the process supplies no such evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direct_stack_limit: Option<u8>,
}

impl Port {
    pub const fn new(material: Material, direction: Direction, units: f64) -> Self {
        Self {
            material,
            direction,
            units,
            direct_stack_limit: None,
        }
    }

    pub const fn plain(item: i32, direction: Direction, units: f64) -> Self {
        Self::new(Material::raw(item), direction, units)
    }
}

/// One aggregate throughput limit supplied by an installed mechanism.
/// A single declaration can be shared by several families. Stable keys
/// and explicit units prevent accidental double allocation or unit mixing.
#[derive(Debug, Serialize)]
pub struct Capacity {
    pub key: String,
    pub label: String,
    pub unit: String,
    pub maximum: f64,
}

impl Capacity {
    pub(crate) fn declare(
        self,
        capacities: &mut BTreeMap<String, Self>,
        owner: &str,
    ) -> Result<(), String> {
        if self.key.trim().is_empty()
            || self.unit.trim().is_empty()
            || self.label.trim().is_empty()
            || !crate::order::nonnegative(self.maximum)
        {
            return Err(format!("{owner} 声明了无效的可用量"));
        }
        let key = self.key.clone();
        if capacities.insert(key.clone(), self).is_some() {
            return Err(format!("多个来源重复声明容量 {key}"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Draw {
    pub key: String,
    pub unit: String,
    /// Contribution at one native unit per second.
    pub amount: f64,
}

#[derive(Debug, Serialize)]
pub struct Choices {
    pub candidates: Vec<Candidate>,
    pub capacities: BTreeMap<String, Capacity>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Process {
    /// Optional native process identity for exclusions and progress.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<i32>,
    pub title: String,
    pub machine: i32,
    /// Label for one unit of native work. A solution is expressed in
    /// these units per second. All ports use the same basis.
    pub unit: String,
    /// Machine time required for one unit of activity. Multiplying by
    /// units/second gives the equivalent working machine count.
    pub machine_seconds: f64,
    /// Draw while running, relative to the nominal device rating. Active
    /// duration and active power are independent physical quantities.
    pub work_multiplier: f64,
    /// All choices that use this site compete for the same positions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    /// Gross ports in physical order. Never reconstructed from LP balances.
    pub ports: Vec<Port>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub draws: Vec<Draw>,
    /// Explicit opt-in before admitting a stochastic or estimated process.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approximation: Option<String>,
}

impl Process {
    /// LP aggregation is deliberately downstream of the physical record.
    /// A 100-in, 99-return, 1-out loop contributes -1 and +1. Reducing
    /// the ports first would lose the transport and startup obligations.
    pub(crate) fn contributions(&self) -> impl Iterator<Item = (Material, f64)> + '_ {
        self.ports.iter().map(|p| {
            (
                p.material,
                if p.direction == Direction::Feed {
                    -p.units
                } else {
                    p.units
                },
            )
        })
    }
}

/// A plugin can declare its own selection keys and settings without
/// modifying any project, solver, frontend, or host enum.
pub trait Mechanism: Send + Sync + 'static {
    type Choice: Serialize + DeserializeOwned + JsonSchema + PartialEq + 'static;
    type Settings: DeserializeOwned + JsonSchema;

    /// Optional controls for the family’s own entry in the order worksheet.
    fn settings_editor(&self) -> Option<SettingsEditor<Self::Settings>> {
        None
    }

    /// Validate an explicitly configured family even on manual solves.
    /// The returned limits belong to the problem, regardless of which
    /// proposals make it into the working set.
    fn configure(&self, _: Context<'_>, _: &Self::Settings) -> Result<Vec<Capacity>, String> {
        Ok(Vec::new())
    }
    fn generate(
        &self,
        context: Context<'_>,
        settings: Option<Self::Settings>,
    ) -> Result<Vec<Self::Choice>, String>;
    fn expand(&self, context: Context<'_>, choice: &Self::Choice) -> Result<Process, String>;
}

pub struct Mechanisms;
impl Capability for Mechanisms {
    const GAME: &'static str = GAME;
    const ID: &'static str = "mechanisms";
    const COMPOSE: bool = true;
    type Provider = Family;
}

pub fn provider(id: &str, label: &str, description: &str, family: impl Mechanism) -> Provider {
    Provider::new::<Mechanisms>(id, label, description, Arc::new(Family(Box::new(family))))
}

pub struct Family(Box<dyn Methods>);
trait Methods: Send + Sync + settings::Controls {
    fn choice_type(&self) -> std::any::TypeId;
    fn choice_schema(&self) -> Value;
    fn settings_schema(&self) -> Value;
    fn configure(&self, ctx: Context<'_>, data: &Value) -> Result<Vec<Capacity>, String>;
    fn expand_line(&self, ctx: Context<'_>, choice: &Value) -> Result<(Value, Process), String>;
    fn generate_all(
        &self,
        ctx: Context<'_>,
        settings: Option<&Value>,
    ) -> Result<Vec<(Value, Process)>, String>;
}

/// Slots are local to a single immutable registry. A resolved family always
/// carries the context that supplied it, including its generation batches.
struct BoundFamily<'a> {
    ctx: Context<'a>,
    slot: usize,
    kind: &'a str,
    methods: &'a dyn Methods,
}

impl<'a> Context<'a> {
    fn family(self, kind: &str) -> Result<BoundFamily<'a>, String> {
        let slot = self
            .families
            .0
            .get_index_of(kind)
            .ok_or_else(|| format!("未安装或未启用生产机制 {kind}"))?;
        Ok(self.family_at(slot))
    }

    fn family_at(self, slot: usize) -> BoundFamily<'a> {
        let (kind, family) = self.families.0.get_index(slot).expect("registered family");
        BoundFamily {
            ctx: self,
            slot,
            kind,
            methods: family.0.as_ref(),
        }
    }
}

fn decode<T: DeserializeOwned>(value: &Value) -> Result<T, String> {
    metatorio_json::from_record(value.clone())
}
fn encode<T: Serialize>(value: &T) -> Result<Value, String> {
    let mut value = serde_json::to_value(value).map_err(|e| e.to_string())?;
    value.sort_all_objects();
    Ok(value)
}
fn resolve<M: Mechanism>(
    family: &M,
    ctx: Context<'_>,
    choice: M::Choice,
) -> Result<(Value, Process), String> {
    let key = encode(&choice)?;
    let persisted = decode::<M::Choice>(&key)?;
    if persisted != choice || encode(&persisted)? != key {
        return Err("生产选择不能无损写回工程".into());
    }
    Ok((key, family.expand(ctx, &persisted)?))
}

impl<M: Mechanism> Methods for M {
    fn choice_type(&self) -> std::any::TypeId {
        std::any::TypeId::of::<M::Choice>()
    }

    fn choice_schema(&self) -> Value {
        schemars::schema_for!(M::Choice).to_value()
    }
    fn settings_schema(&self) -> Value {
        schemars::schema_for!(M::Settings).to_value()
    }
    fn configure(&self, ctx: Context<'_>, data: &Value) -> Result<Vec<Capacity>, String> {
        Mechanism::configure(self, ctx, &decode::<M::Settings>(data)?)
    }
    fn expand_line(&self, ctx: Context<'_>, choice: &Value) -> Result<(Value, Process), String> {
        resolve(self, ctx, decode::<M::Choice>(choice)?)
    }
    fn generate_all(
        &self,
        ctx: Context<'_>,
        settings: Option<&Value>,
    ) -> Result<Vec<(Value, Process)>, String> {
        let settings = settings.map(decode).transpose()?;
        self.generate(ctx, settings)?
            .into_iter()
            .map(|choice| {
                metatorio_tasks::check_cancelled()?;
                resolve(self, ctx, choice)
            })
            .collect()
    }
}

/// A validated decision in the immutable planning problem.
#[derive(Debug, Serialize)]
pub struct Candidate<L = Line> {
    pub configured: bool,
    pub line: L,
    pub process: Process,
    pub rated_kw: f64,
    pub idle_kw: f64,
}

impl Candidate {
    fn checked(
        ctx: Context<'_>,
        line: Line,
        process: Process,
        configured: bool,
    ) -> Result<Self, String> {
        let machine = process.machine;
        if !ctx.permits_machine(machine) {
            return Err(format!("设备 {machine} 未解锁或被工程规则禁用"));
        }
        if let Some(id) = process.method
            && !ctx.permits_process(id)
        {
            return Err(format!("工艺 {id} 不存在、未解锁或被工程规则禁用"));
        }
        let power = ctx
            .catalog
            .item_component::<Power>(machine)
            .ok_or_else(|| format!("设备 {machine} 缺少额定功耗"))?;
        if let Some(id) = &process.site {
            ctx.project.site(id)?;
        }
        if process.title.trim().is_empty()
            || process.unit.trim().is_empty()
            || !positive(process.machine_seconds)
            || !positive(process.work_multiplier)
            || process.ports.is_empty()
            || process
                .approximation
                .as_ref()
                .is_some_and(|x| x.trim().is_empty())
        {
            return Err(format!("{} 没有有效的物理定义", line.kind));
        }
        for port in &process.ports {
            ctx.catalog.item(port.material.item)?;
            if port.material.points > 4 {
                return Err(format!("{} 端口增产点数超出原版范围", line.kind));
            }
            if let Some(limit) = port.direct_stack_limit
                && (port.direction == Direction::Feed || !(1..=MAX_CARGO_STACK).contains(&limit))
            {
                return Err(format!(
                    "{} 只有输出口可声明直出堆数，范围为 1 至 4",
                    line.kind
                ));
            }
            if !positive(port.units) {
                return Err(format!(
                    "{} 物品 {} 端口速率无效",
                    line.kind, port.material.item
                ));
            }
        }
        let (work_kw, idle_kw) = match power.grid_kw() {
            Some(load) => load,
            // A native exchanger transfers energy with no rated overhead.
            None if power.work_j_per_tick == 0
                && ctx.catalog.item_component::<Exchanger>(machine).is_some() =>
            {
                (0., 0.)
            }
            None => {
                return Err(format!(
                    "设备 {machine} 不是普通电网用电设备，无法按额定功耗结算"
                ));
            }
        };
        let rated_kw = work_kw * process.work_multiplier;
        if !rated_kw.is_finite() || (work_kw > 0. && rated_kw == 0.) {
            return Err(format!("设备 {machine} 运行功率超出可表示范围"));
        }
        Ok(Self {
            configured,
            line,
            process,
            rated_kw,
            idle_kw,
        })
    }
}

#[derive(Serialize)]
pub struct FamilyInfo {
    pub kind: String,
    pub choice: Value,
    pub parameters: Value,
}

/// The registry's composition order also assigns automatic candidate indices.
pub(crate) struct Families(AIndexMap<String, Arc<Family>>);

impl Families {
    pub(crate) fn context<'a>(
        &'a self,
        catalog: &'a Catalog,
        project: &'a Project,
        grants: &'a Grants,
    ) -> Context<'a> {
        Context {
            catalog,
            grants,
            project,
            families: self,
            caller: None,
            batches: None,
        }
    }

    pub fn load(games: &Games) -> Result<Self, String> {
        Ok(Self(
            games
                .contributors::<Mechanisms>()?
                .into_iter()
                .map(|s| (s.id().to_string(), s.shared()))
                .collect(),
        ))
    }
    pub fn describe(&self) -> Vec<FamilyInfo> {
        self.0
            .iter()
            .map(|(kind, f)| FamilyInfo {
                kind: kind.clone(),
                choice: f.0.choice_schema(),
                parameters: f.0.settings_schema(),
            })
            .collect()
    }
}

impl Context<'_> {
    pub(crate) fn collect(self, automatic: bool) -> Result<Choices, String> {
        let settings = &self.project.rules().parameters;
        let mut capacities = BTreeMap::new();
        // Reject unknown settings, then configure in the declared order
        // regardless of how the parameter object was serialized.
        for kind in settings.keys() {
            self.family(kind)?;
        }
        for (kind, family) in &self.families.0 {
            let Some(value) = settings.get(kind) else {
                continue;
            };
            for supply in family
                .0
                .configure(self, value)
                .map_err(|e| format!("{kind} 参数无效，{e}"))?
            {
                supply.declare(&mut capacities, kind)?;
            }
        }
        let mut result: Vec<Candidate> = Vec::new();
        // Use the same value equality as Basis and replay. Equal choices
        // such as -0.0 and 0.0 can have different JSON spellings.
        let mut seen = vec![HashMap::new(); self.families.0.len()];
        for (_, line) in self.project.world().iter::<Line>() {
            let family = self.family(&line.kind)?;
            let kind = family.kind;
            let (choice, process) = family
                .expand_line(&line.choice)
                .map_err(|e| format!("{kind} 产线无效，{e}"))?;
            if seen[family.slot]
                .insert(choice.clone(), result.len())
                .is_some()
            {
                return Err(format!("重复产线 {kind} {choice}"));
            }
            let line = Line {
                kind: kind.to_owned(),
                choice,
                max_machines: line.max_machines,
            };
            result.push(Candidate::checked(self, line, process, true)?);
        }
        if automatic {
            for (family, candidates) in Batches::generate(self)? {
                let kind = family.kind;
                // Each batch is consumed once. Release its index before
                // admitting the next family's choices.
                let mut seen = std::mem::take(&mut seen[family.slot]);
                for (choice, process) in candidates {
                    // A generated copy may not bypass a user's installed limit.
                    if let Some(&index) = seen.get(&choice) {
                        if result[index].process != process {
                            return Err(format!("{kind} 对同一选择 {choice} 给出不同物理过程"));
                        }
                        continue;
                    }
                    if !self.permits_machine(process.machine)
                        || process.method.is_some_and(|id| !self.permits_process(id))
                    {
                        continue;
                    }
                    seen.insert(choice.clone(), result.len());
                    let line = Line {
                        kind: kind.to_owned(),
                        choice,
                        max_machines: None,
                    };
                    result.push(Candidate::checked(self, line, process, false)?);
                }
            }
        }
        for c in &result {
            let mut keys = std::collections::BTreeSet::new();
            for draw in &c.process.draws {
                let limit = capacities
                    .get(&draw.key)
                    .ok_or_else(|| format!("{} 需要先声明容量 {}", c.line.kind, draw.key))?;
                if draw.unit != limit.unit || !positive(draw.amount) || !keys.insert(&draw.key) {
                    return Err(format!(
                        "{} 对容量 {} 的用量、单位无效或重复",
                        c.line.kind, draw.key
                    ));
                }
            }
        }
        Ok(Choices {
            candidates: result,
            capacities,
        })
    }
}

/// Each native device descriptor is attached to its item entity.
pub fn machines<T: Send + Sync + 'static>(ctx: Context<'_>) -> impl Iterator<Item = (i32, &T)> {
    ctx.catalog
        .world()
        .iter::<T>()
        .filter_map(move |(entity, machine)| {
            let item = ctx.catalog.world().get::<Item>(entity)?;
            ctx.permits_machine(item.id).then_some((item.id, machine))
        })
}
