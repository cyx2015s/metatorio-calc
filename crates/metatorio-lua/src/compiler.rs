use crate::bridge::{Bridge, Exporter, charge};
use crate::vm::{Args, environment, state};
use metatorio_activity_io::{Activity, Catalog, Constraint, Fidelity, Model, Term};
use metatorio_solver::activities::Row;
use metatorio_tasks::check_cancelled;
use mlua::{Error, MultiValue, Result, Value, chunk::ChunkMode};
use std::cell::RefCell;

/// Use ordered arguments rather than a Lua map of terms. A second
/// contribution to the same row must add to the first.
struct Declarations<'a> {
    id: &'a str,
    model: Option<Model>,
    rows: Vec<Constraint>,
    activities: Vec<Activity>,
    left: usize,
}

impl Declarations<'_> {
    fn add(&mut self, name: &str, mut args: Args) -> Result<()> {
        check_cancelled().map_err(Error::runtime)?;
        let left = &mut self.left;
        charge(left, 128)?;
        match name {
            "model" => {
                if self.model.is_some() {
                    return Err(Error::runtime("模型只能声明一次"));
                }
                let cost_unit = args.text(left)?;
                let fidelity = match args.text(left)?.as_str() {
                    "exact" => Fidelity::Exact,
                    "approximate" => Fidelity::Approximate,
                    "unsupported" => Fidelity::Unsupported,
                    _ => return Err(Error::runtime("需要声明 exact、approximate 或 unsupported")),
                };
                let mut assumptions = Vec::new();
                while !args.0.is_empty() {
                    charge(left, 32)?;
                    assumptions.push(args.text(left)?);
                }
                self.model = Some(Model {
                    id: self.id.to_owned(),
                    cost_unit,
                    fidelity,
                    assumptions,
                });
            }
            "row" => {
                let id = args.text(left)?;
                let unit = args.text(left)?;
                let op = args.text(left)?;
                let rhs = args.number()?;
                let bound = match op.as_str() {
                    "=" => Row::Equal(rhs),
                    ">=" => Row::AtLeast(rhs),
                    "<=" => Row::AtMost(rhs),
                    _ => return Err(Error::runtime("约束关系应为 =、>= 或 <=")),
                };
                if !args.0.is_empty() {
                    return Err(Error::runtime("row 只接受四个参数"));
                }
                self.rows.push(Constraint { id, unit, bound });
            }
            "activity" => {
                let id = args.text(left)?;
                let unit = args.text(left)?;
                let cost = args.number()?;
                let mut terms = Vec::with_capacity(args.0.len() / 2);
                while !args.0.is_empty() {
                    charge(left, 48)?;
                    terms.push(Term {
                        row: args.text(left)?,
                        rate: args.number()?,
                    });
                }
                self.activities.push(Activity {
                    id,
                    unit,
                    cost,
                    terms,
                });
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

pub(super) fn compile(
    id: &str,
    source: &str,
    document: serde_json::Value,
) -> Result<(Catalog, Option<Exporter>)> {
    let lua = state()?;
    let env = environment(&lua)?;
    let api = lua.create_table()?;
    let bridge = Bridge::install(&lua, &api)?;
    let project = bridge.input(&lua, document)?;
    let declarations = RefCell::new(Declarations {
        id,
        model: None,
        rows: Vec::new(),
        activities: Vec::new(),
        left: 128 << 20,
    });
    let mut result = lua.scope(|scope| {
        let declarations = &declarations;
        for name in ["model", "row", "activity"] {
            api.raw_set(
                name,
                scope.create_function(move |_, args| {
                    declarations.borrow_mut().add(name, Args(args))
                })?,
            )?;
        }
        lua.load(source)
            .set_name("adapter")
            .set_mode(ChunkMode::Text)
            .set_environment(env)
            .call::<MultiValue>((project, api))
    })?;
    // Scoped callbacks have expired. Even an exporter closing over api
    // cannot add a column after authorization or alter a solved problem.
    let exporter = match result.pop_front() {
        Some(Value::Function(function)) if result.is_empty() => Some(Exporter {
            lua,
            bridge,
            function,
        }),
        None | Some(Value::Nil) if result.is_empty() => None,
        _ => return Err(Error::runtime("加载脚本只能返回一个可选的导出函数")),
    };
    let declarations = declarations.into_inner();
    let model = declarations
        .model
        .ok_or_else(|| Error::runtime("脚本没有声明模型及精度"))?;
    Ok((
        Catalog::new(model, declarations.rows, declarations.activities),
        exporter,
    ))
}
