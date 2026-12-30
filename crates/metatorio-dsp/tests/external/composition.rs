use super::*;
use metatorio_dsp::{Document, mechanism::Candidate};
// Registered first. Use the second provider's work in the opposite order.
struct ReverseJets;
impl Mechanism for ReverseJets {
    type Choice = Machine;
    type Settings = Air;

    fn generate(&self, ctx: Context<'_>, _: Option<Air>) -> Result<Vec<Machine>, String> {
        let mut choices = ctx.basis::<Machine>("a")?.choices()?;
        choices.reverse();
        Ok(choices)
    }
    fn expand(&self, ctx: Context<'_>, m: &Machine) -> Result<Process, String> {
        ctx.basis::<Machine>("a")?.expand(m)
    }
}

fn check_candidates(candidates: &[Candidate]) {
    let order: Vec<_> = candidates
        .iter()
        .map(|c| (c.line.kind.as_str(), c.process.machine))
        .collect();
    assert_eq!(order, [("z", 4), ("z", 3), ("a", 3), ("a", 4)]);
}

#[test]
fn a_later_basis_is_generated_once_and_keeps_its_declared_position() {
    let mut app = App::new().add(metatorio_dsp::contracts);
    let base = Jet::default();
    let generations = base.generations.clone();
    app.provide::<Provider>(mechanism::provider(
        "z",
        "Reversed",
        "Jet options",
        ReverseJets,
    ));
    app.provide::<Provider>(mechanism::provider("a", "Basis", "Jet options", base));
    #[cfg(feature = "highs")]
    let priced = Arc::new(AtomicUsize::new(0));
    #[cfg(feature = "highs")]
    {
        let calls = priced.clone();
        app.provide::<Provider>(Provider::new::<metatorio_dsp::pricing::Pricing>(
            "first",
            "First",
            "Take the first improving column",
            Arc::new(move |candidates, round| {
                check_candidates(candidates);
                calls.fetch_add(1, Ordering::Relaxed);
                for (index, _) in round.omitted() {
                    if round.reduced_cost(index)? < 0. {
                        return Ok(vec![index]);
                    }
                }
                Ok(vec![])
            }),
        ));
    }
    let games = app.try_finish(Games::assemble).unwrap();
    let contributors = games.contributors::<mechanism::Mechanisms>().unwrap();
    assert_eq!(
        contributors.iter().map(|p| p.id()).collect::<Vec<_>>(),
        ["z", "a"]
    );
    let mut order = project();
    order["lines"] = json!([]);
    order["rules"]["parameters"] = json!({"a":{"air":3}});
    let session = open(&games, order).unwrap();
    let doc = session.read::<Document>().unwrap();
    assert_eq!(
        doc.mechanisms()
            .iter()
            .map(|m| m.kind.as_str())
            .collect::<Vec<_>>(),
        ["z", "a"]
    );
    check_candidates(&doc.candidates(true).unwrap().candidates);
    assert_eq!(generations.load(Ordering::Relaxed), 1);

    #[cfg(feature = "highs")]
    {
        let answer = session
            .run(
                None,
                None,
                r#"{"automatic":true,"method":"columns","pricing":"first"}"#,
            )
            .unwrap()
            .result;
        assert!(priced.load(Ordering::Relaxed) > 0);
        assert_eq!(answer["objective"], 9.5);
        assert_eq!(answer["capacities"][0]["used"], 3.);
    }
}
