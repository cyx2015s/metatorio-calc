//! Independent analysis of the same shop as the quote and replay tests.
use super::*;
use metatorio_dsp::{
    Document,
    mechanism::Material,
    model::{Activity, AnalysisOptions, Resource},
};

// Same equipment, title and choice as the air jets, but a different process.
// The pilot's throughput is estimated. The second die makes an unordered part.
struct DryJet;

impl Mechanism for DryJet {
    type Choice = Machine;
    type Settings = metatorio_games::Empty;

    fn generate(
        &self,
        ctx: Context<'_>,
        _: Option<Self::Settings>,
    ) -> Result<Vec<Machine>, String> {
        ctx.basis::<Machine>("jet")?.choices()
    }

    fn expand(&self, ctx: Context<'_>, machine: &Machine) -> Result<Process, String> {
        let mut process = ctx.basis::<Machine>("jet")?.expand(machine)?;
        process.draws.clear();
        if machine.device == 3 {
            process.approximation = Some("Pilot cycle time".into());
        } else {
            let product = process
                .ports
                .iter_mut()
                .find(|p| p.direction == Direction::Product)
                .unwrap();
            product.material = Material::raw(4);
        }
        Ok(process)
    }
}

fn shop() -> App {
    let mut app = application(Jet::default());
    app.provide::<Provider>(mechanism::provider(
        "dry",
        "Dry jet",
        "Airless tooling",
        DryJet,
    ));
    app
}

const EXACT: AnalysisOptions = AnalysisOptions {
    automatic: true,
    allow_approximate: false,
};
const TRIAL: AnalysisOptions = AnalysisOptions {
    allow_approximate: true,
    ..EXACT
};

#[test]
fn a_backend_free_inspection_keeps_unordered_work_and_gross_returns() {
    let games = shop().try_finish(Games::assemble).unwrap();
    let session = open(&games, project()).unwrap();
    let doc = session.read::<Document>().unwrap();
    let model = doc.analysis_model(EXACT).unwrap();
    let [excluded] = model.bindings.excluded.as_slice() else {
        panic!()
    };
    assert_eq!(excluded.kind, "dry");
    assert_eq!(excluded.reason, "Pilot cycle time");
    assert_eq!(excluded.count, 1);
    let mut lines = Vec::new();
    for column in model.program.activities() {
        let Activity::Run(i) = *column.key else {
            continue;
        };
        let c = &model.bindings.choices.candidates[i];
        assert!(
            c.process
                .ports
                .contains(&Port::plain(1, Direction::Return, 2.))
        );
        let rate = |key: Resource| column.terms().find(|(row, _)| **row == key).map(|(_, n)| n);
        assert_eq!(rate(Resource::Material(Material::raw(1))), Some(-1.));
        assert_eq!(rate(Resource::LineLimit(i)), c.configured.then_some(0.5));
        let dry = c.line.kind == "dry";
        let air = column.terms().find_map(|(key, rate)| match key {
            Resource::Capacity(id) if id.key == "compressed" => Some(rate),
            _ => None,
        });
        assert_eq!(air, (!dry).then_some(1.));
        let product = if dry { 4 } else { 2 };
        assert_eq!(rate(Resource::Material(Material::raw(product))), Some(1.));
        lines.push((c.line.kind.as_str(), c.process.machine, c.configured));
    }
    lines.sort_unstable();
    assert_eq!(
        lines,
        [("dry", 4, false), ("jet", 3, true), ("jet", 4, false)]
    );
}

#[test]
fn an_explicit_pilot_cannot_be_silently_filtered_out() {
    let app = shop();
    #[cfg(feature = "editors")]
    let app = app.add(metatorio_dsp::tools::worksheet::install);
    let games = app.try_finish(Games::assemble).unwrap();
    let mut order = project();
    order["lines"][0] = json!({"kind":"dry","choice":{"device":3}});
    let session = open(&games, order).unwrap();
    let doc = session.read::<Document>().unwrap();
    assert!(doc.analysis_model(EXACT).is_err());
    let trial = doc.analysis_model(TRIAL).unwrap();
    assert!(trial.bindings.excluded.is_empty());
    assert!(
        trial
            .bindings
            .choices
            .candidates
            .iter()
            .any(|c| c.configured && c.process.approximation.is_some())
    );

    #[cfg(all(feature = "editors", any(feature = "highs", feature = "microlp")))]
    {
        let sheet = |s: &Session| {
            s.query(Some("worksheet"), None, "{}")
                .unwrap()
                .worksheet
                .unwrap()
        };
        let saved = session.save().unwrap();
        let reopened = open(&games, serde_json::from_str(&saved.document).unwrap()).unwrap();
        let controls = sheet(&reopened);
        assert_eq!(controls.presets.len(), 2);
        for (preset, automatic) in controls.presets.iter().zip([true, false]) {
            assert!(preset.consent.as_ref().is_some_and(|s| !s.is_empty()));
            let result = reopened.run(None, None, &preset.input).unwrap().result;
            assert_eq!(result["automatic"], automatic);
            assert_eq!(result["objective"], 6.);
        }

        // Removing the pilot leaves it available as an optional candidate.
        // The refreshed worksheet must not grant consent to generate it.
        let lines = controls.groups.iter().find(|g| g.id == "lines").unwrap();
        let remove = json!([{"kind":"remove","group":lines.id,"row":lines.rows[0].id}]);
        let exact = reopened
            .edited("worksheet", None, &remove.to_string())
            .unwrap()
            .unwrap();
        let defaults = &sheet(&exact).presets;
        assert!(defaults.iter().all(|p| p.consent.is_none()));
        let result = exact.run(None, None, &defaults[0].input).unwrap().result;
        assert_eq!(result["excluded_approximations"][0]["count"], 1);
    }
}

#[cfg(feature = "highs")]
#[test]
fn an_estimate_can_change_feasibility_and_the_solver_explanation() {
    use metatorio_dsp::model::Solve;
    use metatorio_solver::{Error, LpSolver};

    let games = shop().try_finish(Games::assemble).unwrap();
    let mut order = project();
    // Four shots are needed but compressed air permits only three.
    order["supplies"]
        .as_array_mut()
        .unwrap()
        .retain(|s| s["item"] != 2);
    let session = open(&games, order).unwrap();
    let doc = session.read::<Document>().unwrap();
    let model = doc.analysis_model(EXACT).unwrap();
    let error = model.program.solve(LpSolver::default()).unwrap_err();
    assert!(matches!(error, Error::Infeasible));
    let declined = doc
        .evaluate(Solve {
            automatic: true,
            ..Default::default()
        })
        .unwrap_err();
    // The author knows why that process needs consent; the host must
    // not erase the reason when explaining an otherwise infeasible order.
    let reason = &model.bindings.excluded[0].reason;
    assert!(model.bindings.describe(error).contains(reason));
    assert!(declined.contains(reason));
    assert!(
        declined.contains("4 L/s") && declined.contains("3 L/s"),
        "{declined}"
    );
    let trial = doc.analysis_model(TRIAL).unwrap();
    let admitted = doc
        .evaluate(Solve {
            automatic: true,
            allow_approximate: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(admitted.objective, 6.);
    assert_eq!(
        trial.program.solve(LpSolver::default()).unwrap().cost,
        admitted.objective
    );
    assert!(
        admitted
            .lines
            .iter()
            .any(|run| run.candidate.line.kind == "dry" && run.activity_per_second >= 3.)
    );
    assert_eq!(&admitted.approximation, std::slice::from_ref(reason));

    // Pause the first line and allow buying half a finished part. Without
    // airless tooling, 3.5 L/s is mandatory. With it, only feed is missing.
    let mut blocked = project();
    blocked["lines"][0]["max_machines"] = json!(0);
    blocked["supplies"] = json!([{"item":2, "cost":5, "max_per_second":0.5}]);
    let blocked = open(&games, blocked).unwrap();
    let failure = |pilot| {
        let input = json!({"automatic":true,"allow_approximate":pilot});
        blocked.run(None, None, &input.to_string()).unwrap_err()
    };
    let exact = failure(false);
    assert!(exact.contains("3.5 L/s"), "{exact}");
    let pilot = failure(true);
    assert!(
        pilot.contains("Part 1") && !pilot.contains("L/s"),
        "{pilot}"
    );
}

#[cfg(all(feature = "marginals", any(feature = "microlp", feature = "highs")))]
#[test]
fn an_independent_provider_prices_only_installed_limits_in_machine_units() {
    use metatorio_dsp::tools::prices::{Marginals, Options, PriceReport};
    use metatorio_games::Service;
    use metatorio_insights::{Constraint, Decision};

    fn tooling(doc: &Document, input: Options) -> Result<PriceReport, String> {
        let model = input.prepare(doc)?;
        let source = model.bindings;
        let (study, keys) = model
            .program
            .into_study(input.solver)
            .map_err(|e| source.describe(e))?;
        let point = study.sensitivity().map_err(|e| source.describe(e))?;
        let solution = point.solution();
        let mut report = PriceReport {
            solver: input.solver,
            model: input,
            objective: solution.cost,
            dual_objective: point.dual_cost(),
            constraints: vec![],
            decisions: vec![],
            notes: vec![],
        };
        for (i, c) in source.choices.candidates.iter().enumerate() {
            let Some(cap) = c.line.max_machines else {
                continue;
            };
            let limit = Resource::LineLimit(i);
            let run = Activity::Run(i);
            let row = keys.row(&limit).unwrap();
            let column = keys.column(&run).unwrap();
            report.constraints.push(Constraint {
                resource: source.resource(limit)?,
                lower: None,
                upper: Some(cap),
                net: study.net(row, solution).unwrap(),
                price: point.price(row).unwrap(),
            });
            report.decisions.push(Decision {
                activity: source.activity(run)?,
                amount: solution.get(column).unwrap(),
                reduced_cost: point.reduced(column).unwrap(),
            });
        }
        report.notes = source.into_notes();
        Ok(report)
    }

    // This is the only provider installed for the DSP marginal report.
    let mut app = shop();
    app.provide::<Service>(Marginals::service());
    app.provide::<Provider>(Provider::new::<Marginals>(
        "tooling",
        "Tooling",
        "Installed die limits",
        Arc::new(tooling),
    ));
    let games = app.try_finish(Games::assemble).unwrap();
    let mut order = project();
    // Both backends must price an idle output with zero demand. On the
    // portable backend supply those lines explicitly. HiGHS discovers them.
    let input = if cfg!(feature = "highs") {
        r#"{"automatic":true}"#
    } else {
        order["lines"]
            .as_array_mut()
            .unwrap()
            .extend(["jet", "dry"].map(|kind| json!({"kind":kind,"choice":{"device":4}})));
        "{}"
    };
    let result = open(&games, order.clone())
        .unwrap()
        .run(Some("marginals"), Some("tooling"), input)
        .unwrap()
        .result;
    let [limit] = result["constraints"].as_array().unwrap().as_slice() else {
        panic!()
    };
    let [run] = result["decisions"].as_array().unwrap().as_slice() else {
        panic!()
    };
    let line = run["key"]["run"]["index"].as_u64().unwrap();
    assert_eq!(limit["key"]["line_limit"], line);
    assert_eq!(run["key"]["run"]["line"]["kind"], "jet");
    assert_eq!(run["key"]["run"]["line"]["choice"]["device"], 3);
    assert_eq!(run["unit"], "shot/秒");
    assert_eq!(run["amount"], 1.);
    assert_eq!(limit["unit"], "台");
    assert_eq!(limit["net"], 0.5);
    assert_eq!(limit["price"], -1.);
    order["lines"][0]["max_machines"] = json!(0.75);
    let next = open(&games, order)
        .unwrap()
        .run(None, None, input)
        .unwrap()
        .result;
    assert_eq!(
        next["objective"],
        result["objective"].as_f64().unwrap() + 0.25 * limit["price"].as_f64().unwrap()
    );
}
