//! A native, single-recipe heated mixing planner. No Factorio prototypes.
//!
//! A [Project] is editable data. [Project::compile] resolves all references
//! and checks the same machine rules for automatic and manual selection.
//! [Compiled] borrows the input and checks the plan's origin before joining
//! its quantities to the project's equipment and stress networks.

use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU16, NonZeroU32};

use ecs_app::{Slots, order::Node};
use metatorio_activity_io::{
    Catalog, Failure, Fidelity, Model, NativeExport, NativeProgram,
    editor::Editor,
    json_record, json_string_enum,
    loaders::{Loader, Loaders},
};
use metatorio_forms::{Choice, Error as FormError, Fields};
use metatorio_games::Games;
use metatorio_production::{ActivityTable, Plan, PlanValues, Program, Row};
use metatorio_solver::LpSolver;
use metatorio_solver::lp_model::ResolutionError;
use metatorio_tasks::check_cancelled;
use serde::{Deserialize, Serialize};

pub mod game;
mod geometry;
pub use geometry::{Direction, Layout, Orientation, Port, PortRole};

#[cfg(test)]
mod tests;

pub const LOADER_ID: &str = "foundry";
const EXAMPLE: &str = include_str!("../fixtures/brass.json");

/// Register this game's contracts, providers and native document adapters.
pub use game::install;

/// Bind the loader and editor to one installation. A missing or disabled
/// export service leaves the editor, preview, freeze and solve available.
fn bind(
    games: &Games,
    _: &mut metatorio_games::Slots<'_>,
    slots: &mut Slots<'_>,
) -> Result<(), String> {
    let exporter = games.select::<game::Export>(None).map(|s| s.shared());
    #[cfg(feature = "highs")]
    let pricing = games
        .select::<game::pricing::Pricer>(None)
        .and_then(|pricer| {
            let candidates = pricer.required::<game::candidates::Candidates>()?;
            Ok((candidates.shared(), pricer.shared()))
        });
    let mut loader = Loader::native(
        "黄铜混料",
        "读取原生混料工程，按热模式、供料和应力网络编译稳态近似模型。",
        move |input, evaluation| {
            let project = parse_project(input)?;
            let compiled = project.compile().map_err(Failure::invalid)?;
            evaluation.native_with(
                &compiled,
                || {
                    #[cfg(feature = "highs")]
                    {
                        let (candidates, pricer) = pricing
                            .as_ref()
                            .map_err(|reason| Failure::new("service-unavailable", reason))?;
                        compiled
                            .generate_with(candidates.as_ref(), pricer.as_ref(), Default::default())
                            .map_err(Failure::solve)
                    }
                    #[cfg(not(feature = "highs"))]
                    Err(Failure::new(
                        "service-unavailable",
                        "当前混料插件没有编译列定价服务",
                    ))
                },
                |plan| {
                    Some(match &exporter {
                        Ok(render) => compiled.export_with(plan, render.as_ref()),
                        Err(reason) => NativeExport::Unavailable {
                            reason: reason.clone(),
                        },
                    })
                },
            )
        },
    )
    .with_example("黄铜混料示例", EXAMPLE);
    // The activity adapter has no provider selector. Bind this installation's
    // default editor only; disabled or explicit-only editors stay unavailable.
    let parameters = games.optional::<game::Parameters>()?;
    if parameters
        .as_ref()
        .is_none_or(game::Parameters::is_standard)
    {
        loader = loader.with_revision(&["foundry/1", "oriented-ports/1"]);
    }
    slots.provide::<Loaders>(Node::new(LOADER_ID, loader))?;
    if let Some(selected) = parameters {
        let declare = selected.shared();
        let editor = Editor::new(move |input, fields| {
            let mut project = parse_project(input)?;
            if !fields.is_editing() {
                // Edits are already checked by the loader on preview.
                project.compile().map_err(Failure::invalid)?;
            }
            declare(&mut project, fields)?;
            Ok(project)
        });
        slots.provide::<Editor>(Node::new(LOADER_ID, editor))?;
    }
    Ok(())
}

fn parse_project(input: &str) -> Result<Project, Failure> {
    let project: Project =
        serde_json::from_str(input).map_err(|e| Failure::new("invalid-json", e.to_string()))?;
    project
        .check_version()
        .map_err(|e| Failure::new("unsupported-version", e))?;
    Ok(project)
}

// CLI changes use the first '=' to delimit the value. Escape '%' first so
// a literal "%3D" cannot alias a network or machine named "=".
fn field_key(id: &str) -> String {
    id.replace('%', "%25").replace('=', "%3D")
}

impl Network {
    pub fn capacity_field(&self) -> String {
        format!("capacity/{}", field_key(&self.id))
    }
}

impl Project {
    /// The standard parameter editor permits any physically compatible
    /// machine, even one omitted by a candidate search. Empty means automatic.
    pub fn machine_choices(&self) -> Vec<Choice> {
        let mut options = vec![Choice {
            value: String::new(),
            label: "自动".into(),
        }];
        for machine in &self.machines {
            if machine.exclusion(&self.recipe).is_none() {
                options.push(Choice {
                    value: machine.id.clone(),
                    label: machine.id.clone(),
                });
            }
        }
        options
    }
}

fn edit_project(project: &mut Project, fields: &mut Fields) -> Result<(), FormError> {
    fields.number(
        "target",
        "目标产量",
        "items/s",
        &mut project.target_per_second,
    )?;
    for network in &mut project.networks {
        fields.number(
            network.capacity_field(),
            format!("{} 应力上限", network.id),
            "SU",
            &mut network.capacity,
        )?;
    }
    // Only an absent native selection means automatic. Do not reinterpret
    // an invalid empty machine ID in the source as a form sentinel.
    if project.selected_machine.as_deref() == Some("") {
        return Err(FormError::invalid("empty selected machine"));
    }
    let mut selected = project.selected_machine.take().unwrap_or_default();
    fields.choice(
        "machine",
        "混料设备",
        project.machine_choices(),
        &mut selected,
    )?;
    project.selected_machine = (!selected.is_empty()).then_some(selected);
    for machine in &mut project.machines {
        if let Some(orientation) = &mut machine.footprint.orientation {
            orientation.edit(fields, &machine.id)?;
        }
    }
    Ok(())
}

// Read the original token before an underflow could erase a load or cost.
// The owned form also works with a reader and with already parsed JSON values.
fn number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let token = Box::<serde_json::value::RawValue>::deserialize(d)?;
    metatorio_activity_io::parse_number(token.get()).map_err(serde::de::Error::custom)
}

json_record! {
    #[derive(Clone, Debug, PartialEq)]
    pub struct Project {
        pub version: u32,
        pub ticks_per_second: NonZeroU32,
        pub recipe: Recipe,
        pub fuel: Fuel,
        #[serde(deserialize_with = "number")]
        pub target_per_second: f64,
        pub networks: Vec<Network>,
        pub machines: Vec<Machine>,
        pub supplies: Vec<Supply>,
        /// A missing selection permits all eligible machines, including mixtures.
        pub selected_machine: Option<String>,
    }
}

json_record! {
    #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
    pub struct Item {
        pub id: String,
        pub variant: String,
    }
}

json_record! {
    #[derive(Clone, Debug, PartialEq)]
    pub struct Stack {
        pub item: Item,
        pub count: NonZeroU32,
    }
}

json_string_enum! {
    #[derive(Clone, Debug, PartialEq)]
    pub enum Heat {
        Heated,
        Superheated,
    }
}

// Require the input to opt into both steady-state assumptions. A request
// for discrete burners or limited tool inventory must fail at deserialization.
json_string_enum! {
    #[derive(Clone, Debug, PartialEq)]
    pub enum FuelRule {
        AveragePerCraft,
    }
}

json_string_enum! {
    #[derive(Clone, Debug, PartialEq)]
    pub enum ToolStock {
        Unlimited,
    }
}

json_record! {
    #[derive(Clone, Debug, PartialEq)]
    pub struct Recipe {
        pub id: String,
        pub ticks: NonZeroU32,
        pub inputs: Vec<Stack>,
        pub output: Stack,
        pub heat: Heat,
        pub fuel_rule: FuelRule,
        /// One tool is installed per physical mixer. It is never charged per craft.
        pub installed_tool: Item,
        pub tool_stock: ToolStock,
    }
}

json_record! {
    /// A selected heating policy, independent of the recipe's required mode.
    /// Modes are exact capabilities. No implicit substitution is assumed.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Fuel {
        pub item: Item,
        pub provides: Heat,
        pub burn_ticks: NonZeroU32,
    }
}

json_record! {
    #[derive(Clone, Debug, PartialEq)]
    pub struct Network {
        pub id: String,
        #[serde(deserialize_with = "number")]
        pub capacity: f64,
    }
}

json_record! {
    #[derive(Clone, Debug, PartialEq)]
    pub struct Supply {
        pub item: Item,
        #[serde(deserialize_with = "number")]
        pub cost_per_unit: f64,
    }
}

json_record! {
    #[derive(Clone, Debug, PartialEq)]
    pub struct Machine {
        pub id: String,
        #[serde(deserialize_with = "number")]
        pub speed: f64,
        #[serde(deserialize_with = "number")]
        pub cost: f64,
        pub heat_modes: Vec<Heat>,
        pub network: String,
        #[serde(deserialize_with = "number")]
        pub stress: f64,
        pub footprint: Footprint,
    }
}

json_record! {
    /// Unrotated tile coordinates from the upper left. Each input stack has a
    /// dedicated north port. The south edge serves the product, fuel is separate.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Footprint {
        pub width: NonZeroU16,
        pub height: NonZeroU16,
        pub north_inputs: Vec<u16>,
        pub south_outputs: Vec<u16>,
        /// Absent in legacy documents. Explicit north also opts into layout.
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "geometry::orientation")]
        pub orientation: Option<Orientation>,
    }
}

impl Footprint {
    fn validate(&self, id: &str) -> Result<(), String> {
        for edge in [&self.north_inputs, &self.south_outputs] {
            let mut occupied = BTreeSet::new();
            for &x in edge {
                if x >= self.width.get() || !occupied.insert(x) {
                    return Err(format!(
                        "machine {id}: overlapping or out-of-range port {x}"
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Resource {
    Material(Item),
    Stress(String),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Activity {
    Mix(String),
    Import(Item),
}

#[derive(Debug)]
pub struct Compiled<'a> {
    project: &'a Project,
    program: Program<Resource, Activity>,
    excluded: Vec<Exclusion<'a>>,
}

#[derive(Debug, Serialize)]
pub struct Preview<'a> {
    pub columns: Vec<Column<'a>>,
    pub excluded: &'a [Exclusion<'a>],
    pub missing_supplies: Vec<&'a Item>,
}

#[derive(Debug, Serialize)]
pub struct Column<'a> {
    pub activity: &'a Activity,
    pub cost: f64,
    pub terms: Vec<(&'a Resource, f64)>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Exclusion<'a> {
    pub machine: &'a str,
    pub reason: &'static str,
}

impl Machine {
    /// Physical compatibility alone, independent of a manual selection,
    /// supply availability or the network capacity required by an order.
    pub fn exclusion(&self, recipe: &Recipe) -> Option<&'static str> {
        if !self.heat_modes.contains(&recipe.heat) {
            Some("unsupported heat mode")
        } else if self.footprint.north_inputs.len() < recipe.inputs.len()
            || self.footprint.south_outputs.is_empty()
        {
            Some("insufficient ports")
        } else {
            None
        }
    }
}

fn nonnegative(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
}

/// One eligible physical alternative, before choosing column coordinates.
/// The finite program and on-demand pricing expand the same terms.
#[derive(Clone, Copy)]
pub struct Mixer<'a> {
    project: &'a Project,
    machine: &'a Machine,
    crafts: f64,
    fuel: f64,
}

impl<'a> Mixer<'a> {
    pub fn machine(&self) -> &'a Machine {
        self.machine
    }

    pub fn project(&self) -> &'a Project {
        self.project
    }

    fn activity(self) -> (Activity, f64, impl Iterator<Item = (Resource, f64)> + 'a) {
        let stack = move |s: &Stack, sign: f64| {
            (
                Resource::Material(s.item.clone()),
                sign * self.crafts * f64::from(s.count.get()),
            )
        };
        let recipe = &self.project.recipe;
        let inputs = recipe.inputs.iter().map(move |s| stack(s, -1.));
        let rates = inputs.chain([
            stack(&recipe.output, 1.),
            (
                Resource::Material(self.project.fuel.item.clone()),
                -self.fuel,
            ),
            (
                Resource::Stress(self.machine.network.clone()),
                self.machine.stress,
            ),
        ]);
        (
            Activity::Mix(self.machine.id.clone()),
            self.machine.cost,
            rates,
        )
    }
}

impl Project {
    fn check_version(&self) -> Result<(), String> {
        match self.version {
            1 => Ok(()),
            version => Err(format!("unsupported foundry version {version}")),
        }
    }

    fn declare_rows(
        &self,
        mut row: impl FnMut(Resource, Row) -> Result<(), String>,
    ) -> Result<BTreeSet<&str>, String> {
        self.check_version()?;
        let recipe = &self.recipe;
        if !valid_name(&recipe.id) || recipe.inputs.is_empty() {
            return Err("expected a named recipe with inputs".into());
        }
        if self.fuel.provides != recipe.heat {
            return Err(format!(
                "fuel {:?} provides {:?}, recipe {} requires {:?}",
                self.fuel.item, self.fuel.provides, recipe.id, recipe.heat
            ));
        }
        if !self.target_per_second.is_finite() || self.target_per_second <= 0.0 {
            return Err("expected a positive finite target".into());
        }
        // Keep one balance per native item. Input stacks can repeat and the
        // same item can also be a fuel, but a purchase ID must be unique.
        let mut materials: BTreeMap<_, _> =
            recipe.inputs.iter().map(|s| (&s.item, false)).collect();
        materials.insert(&self.fuel.item, false);
        if materials.insert(&recipe.output.item, false).is_some() {
            return Err("self-consuming recipes require a startup model".into());
        }
        for supply in &self.supplies {
            check_cancelled()?;
            if supply.item == recipe.output.item || !nonnegative(supply.cost_per_unit) {
                return Err(format!("invalid supply for {:?}", supply.item));
            }
            if materials.insert(&supply.item, true) == Some(true) {
                return Err(format!("duplicate supply for {:?}", supply.item));
            }
        }
        for item in materials.keys().copied().chain([&recipe.installed_tool]) {
            if !valid_name(&item.id) || !valid_name(&item.variant) {
                return Err("expected a nonempty item id and variant".into());
            }
        }
        for item in materials.into_keys() {
            let required = if item == &recipe.output.item {
                self.target_per_second
            } else {
                0.0
            };
            row(Resource::Material(item.clone()), Row::Equal(required))?;
        }
        let mut networks = BTreeSet::new();
        for network in &self.networks {
            check_cancelled()?;
            if !valid_name(&network.id) || !nonnegative(network.capacity) {
                return Err(format!("invalid stress network {:?}", network.id));
            }
            if !networks.insert(network.id.as_str()) {
                return Err(format!("duplicate stress network {:?}", network.id));
            }
            row(
                Resource::Stress(network.id.clone()),
                Row::AtMost(network.capacity),
            )?;
        }
        Ok(networks)
    }

    // A borrowed mixer uses this order's recipe, fuel and network keys.
    // Even an equal, separately loaded order has its own alternatives.
    fn owns(&self, mixer: &Mixer<'_>) -> bool {
        std::ptr::eq(self, mixer.project)
    }

    fn mixers<'a>(
        &'a self,
        networks: &BTreeSet<&str>,
        mut emit: impl FnMut(Mixer<'a>) -> Result<(), String>,
    ) -> Result<Vec<Exclusion<'a>>, String> {
        let recipe = &self.recipe;
        let selected = self.selected_machine.as_ref();
        let mut excluded = Vec::new();
        let mut ids = BTreeSet::new();
        for machine in &self.machines {
            check_cancelled()?;
            let id = &machine.id;
            if !valid_name(id) || !ids.insert(id) {
                return Err(format!("empty or duplicate machine {id:?}"));
            }
            if !networks.contains(machine.network.as_str()) {
                return Err(format!(
                    "machine {id}: unknown stress network {}",
                    machine.network
                ));
            }
            if !nonnegative(machine.cost) || !nonnegative(machine.stress) {
                return Err(format!("machine {id}: invalid cost or stress"));
            }
            machine.footprint.validate(id)?;
            let ticks = f64::from(recipe.ticks.get());
            let crafts = machine.speed * (f64::from(self.ticks_per_second.get()) / ticks);
            let fuel = crafts * (ticks / f64::from(self.fuel.burn_ticks.get()));
            if !crafts.is_finite() || crafts <= 0.0 || !fuel.is_finite() || fuel <= 0.0 {
                return Err(format!("machine {id}: invalid production speed"));
            }
            if let Some(reason) = machine
                .exclusion(recipe)
                .or_else(|| selected.is_some_and(|s| s != id).then_some("not selected"))
            {
                if selected == Some(id) {
                    return Err(format!("machine {id}: {reason}"));
                }
                excluded.push(Exclusion {
                    machine: id,
                    reason,
                });
                continue;
            }
            emit(Mixer {
                project: self,
                machine,
                crafts,
                fuel,
            })?;
        }
        if let Some(id) = selected
            && !ids.contains(id)
        {
            return Err(format!("unknown selected machine {id}"));
        }
        if excluded.len() == self.machines.len() {
            return Err("no eligible machine for the requested heat and ports".into());
        }
        Ok(excluded)
    }

    fn imports(&self, builder: &mut ActivityTable<Resource, Activity>) -> Result<(), String> {
        for supply in &self.supplies {
            check_cancelled()?;
            builder.activity(
                Activity::Import(supply.item.clone()),
                supply.cost_per_unit,
                [(Resource::Material(supply.item.clone()), 1.0)],
            )?;
        }
        Ok(())
    }

    /// Freeze eligible machines and explicit supplies into one activity program.
    pub fn compile(&self) -> Result<Compiled<'_>, String> {
        check_cancelled()?;
        let mut builder = ActivityTable::new();
        let networks = self.declare_rows(|key, bound| builder.row(key, bound))?;
        let excluded = self.mixers(&networks, |mix| {
            let (key, cost, rates) = mix.activity();
            builder.activity(key, cost, rates)
        })?;
        self.imports(&mut builder)?;
        Ok(Compiled {
            project: self,
            program: builder.finish()?,
            excluded,
        })
    }
}

/// A continuous equipment estimate. It makes no placement or tick-level claim.
#[derive(Debug, Serialize)]
pub struct Report<'a> {
    pub version: u32,
    pub ticks_per_second: NonZeroU32,
    pub recipe: &'a Recipe,
    pub fuel: &'a Fuel,
    pub selected_machine: Option<&'a str>,
    pub target_per_second: f64,
    pub solver: LpSolver,
    pub column_generation: bool,
    pub submitted: usize,
    pub pricing_passes: usize,
    pub cost: f64,
    pub max_violation: f64,
    pub equipment: Vec<Equipment<'a>>,
    pub imports: Vec<Import<'a>>,
    pub stress: Vec<Load<'a>>,
    pub excluded: Vec<Exclusion<'a>>,
}

#[derive(Debug, Serialize)]
pub struct Equipment<'a> {
    pub machine: &'a Machine,
    pub equivalents: f64,
    pub exterior_tiles: Vec<[i32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<Layout<'a>>,
}

#[derive(Debug, Serialize)]
pub struct Import<'a> {
    pub supply: &'a Supply,
    pub per_second: f64,
}

#[derive(Debug, Serialize)]
pub struct Load<'a> {
    pub network: &'a Network,
    pub used: f64,
}

/// Tagged tuples keep native IDs separate from variants. Concatenating
/// them with '@' would alias ("ore@a", "b") and ("ore", "a@b").
fn id(parts: &[&str]) -> String {
    serde_json::to_string(parts).expect("string tuples serialize as JSON")
}

impl Project {
    fn model(&self) -> Model {
        let p = self;
        Model {
            id: id(&["foundry", &p.recipe.id]),
            cost_unit: "credits/s".into(),
            fidelity: Fidelity::Approximate,
            assumptions: vec![
                "Continuous steady-state machine counts. No startup or placement constraints."
                    .into(),
                format!(
                    "Fuel use is averaged over {} ticks/s with {} ticks per craft and {} ticks per fuel item.",
                    p.ticks_per_second, p.recipe.ticks, p.fuel.burn_ticks
                ),
                "One installed tool per mixer. Unlimited tool stock and no wear.".into(),
            ],
        }
    }
}

impl NativeProgram for Compiled<'_> {
    type Resource = Resource;
    type Activity = Activity;

    fn program(&self) -> &Program<Resource, Activity> {
        &self.program
    }

    fn model(&self) -> Model {
        self.project.model()
    }

    fn row(&self, row: &Resource) -> (String, String) {
        match row {
            Resource::Material(item) => {
                (id(&["material", &item.id, &item.variant]), "items/s".into())
            }
            Resource::Stress(network) => (id(&["stress", network]), "SU".into()),
        }
    }

    fn activity(&self, activity: &Activity) -> (String, String) {
        match activity {
            Activity::Mix(machine) => (id(&["mix", machine]), "mixers".into()),
            Activity::Import(item) => (id(&["import", &item.id, &item.variant]), "items/s".into()),
        }
    }

    fn export(
        &self,
        plan: &Plan<Resource, Activity>,
        solver: LpSolver,
        cg: bool,
    ) -> Option<NativeExport> {
        if plan.solver != solver || plan.column_generation != cg {
            return Some(NativeExport::Unavailable {
                reason: "导出的求解器或求解方式与实际方案不符".into(),
            });
        }
        Some(self.export_with(plan, &game::equipment))
    }
}

impl<'a> Compiled<'a> {
    /// Export the frozen program for `metatorio-headless activities -`.
    pub fn catalog(&self) -> Result<Catalog, String> {
        Catalog::from_program(
            &self.program,
            self.model(),
            |r| self.row(r),
            |a| self.activity(a),
        )
    }

    /// Read the exact sparse coefficients used for both forms of solving.
    /// Only material consumers need a supplier. Positive stress uses capacity.
    pub fn preview(&self) -> Preview<'_> {
        let mut needed = BTreeSet::new();
        let mut supplied = BTreeSet::new();
        let mut columns = Vec::new();
        for column in self.program.activities() {
            let mut terms = Vec::new();
            for (resource, rate) in column.terms() {
                if let Resource::Material(item) = resource {
                    if rate < 0.0 {
                        needed.insert(item);
                    } else {
                        supplied.insert(item);
                    }
                }
                terms.push((resource, rate));
            }
            columns.push(Column {
                activity: column.key,
                cost: column.cost,
                terms,
            });
        }
        Preview {
            columns,
            excluded: &self.excluded,
            missing_supplies: needed.difference(&supplied).copied().collect(),
        }
    }

    pub fn solve(&self, solver: LpSolver) -> Result<Report<'a>, ResolutionError> {
        let plan = self.program.solve(solver)?;
        Ok(self.project.report(&plan, &self.excluded))
    }

    pub fn solve_generated(&self) -> Result<Report<'a>, ResolutionError> {
        let plan = self.program.solve_generated()?;
        Ok(self.project.report(&plan, &self.excluded))
    }
}

impl Project {
    fn report<'a>(
        &'a self,
        plan: &PlanValues<Resource, Activity>,
        excluded: &[Exclusion<'a>],
    ) -> Report<'a> {
        let mut equipment = Vec::new();
        for machine in &self.machines {
            if let Some(&equivalents) = plan.amounts.get(&Activity::Mix(machine.id.clone())) {
                let (exterior_tiles, layout) = machine.footprint.resolve(&self.recipe);
                equipment.push(Equipment {
                    machine,
                    equivalents,
                    exterior_tiles,
                    layout,
                });
            }
        }
        let mut imports = Vec::new();
        for supply in &self.supplies {
            if let Some(&per_second) = plan.amounts.get(&Activity::Import(supply.item.clone())) {
                imports.push(Import { supply, per_second });
            }
        }
        let stress = self
            .networks
            .iter()
            .map(|network| Load {
                network,
                used: plan.totals[&Resource::Stress(network.id.clone())],
            })
            .collect();
        Report {
            version: self.version,
            ticks_per_second: self.ticks_per_second,
            recipe: &self.recipe,
            fuel: &self.fuel,
            selected_machine: self.selected_machine.as_deref(),
            target_per_second: self.target_per_second,
            solver: plan.solver,
            column_generation: plan.column_generation,
            submitted: plan.submitted,
            pricing_passes: plan.pricing_passes,
            cost: plan.cost,
            max_violation: plan.max_violation,
            equipment,
            imports,
            stress,
            excluded: excluded.to_vec(),
        }
    }
}
