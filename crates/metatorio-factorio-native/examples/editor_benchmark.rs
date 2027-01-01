//! Compare CPU work on the same inputs and edits as document_replay.
//! Does not include a native swapchain, event-loop delay, or any solve.
use egui::{Context, RawInput, Rect, Vec2};
use metatorio_factorio_host::app::load_store_from_dump;
use metatorio_factorio_native::{editor::Editor, project::View, scenario};
use metatorio_game_native::configure;
use metatorio_runtime::Runtime;
use std::{collections::BTreeMap, error::Error, hint::black_box, path::Path, time::Instant};

fn frame(ctx: &Context, editor: &mut Editor, view: &View) -> (usize, usize) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(
            Default::default(),
            Vec2::new(1416., 911.),
        )),
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        assert!(editor.show(ctx, view).is_none());
    });
    let shapes = output.shapes.len();
    let primitives = black_box(ctx.tessellate(output.shapes, output.pixels_per_point));
    assert!(!primitives.is_empty());
    (shapes, primitives.len())
}

fn main() -> Result<(), Box<dyn Error>> {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let start = Instant::now();
    let store = load_store_from_dump(&assets.join("data-raw-dump.json"))?;
    println!("prototype load {:?}", start.elapsed());
    for n in [32, 10_000] {
        let mut document = scenario::document(n);
        document.projects[0].context_id = Some("test".into());
        let mut runtime = Runtime::from_document(document)?;
        runtime
            .install_context("test".into(), store.clone())
            .unwrap();
        let ctx = Context::default();
        let mut editor = Editor::default();
        let start = Instant::now();
        configure(&ctx);
        let mut view = View::capture(&runtime);
        let counts = frame(&ctx, &mut editor, &view);
        println!(
            "{n} first {:?} shapes/primitives {counts:?} visible {:?}",
            start.elapsed(),
            editor.visible_range()
        );
        let mut times: BTreeMap<&str, Vec<[f64; 4]>> = BTreeMap::new();
        for round in 0..24 {
            let mut sample = |label: &'static str,
                              action: Option<metatorio_factorio_project::AppMessage>|
             -> Result<(), Box<dyn Error>> {
                let start = Instant::now();
                if let Some(action) = action {
                    assert!(runtime.dispatch(action)?.changed, "{label}");
                }
                let committed = Instant::now();
                if view.version != runtime.input_version() {
                    view = View::capture(&runtime);
                }
                let ready = Instant::now();
                frame(&ctx, &mut editor, &view);
                let drawn = Instant::now();
                assert_eq!(view.version, runtime.input_version());
                assert!(editor.visible_range().len() <= 22);
                if round >= 4 {
                    times.entry(label).or_default().push(
                        [
                            committed - start,
                            ready - committed,
                            drawn - ready,
                            drawn - start,
                        ]
                        .map(|d| d.as_secs_f64() * 1000.),
                    );
                }
                Ok(())
            };
            for (name, message) in scenario::cycle(n, round) {
                sample(name, Some(message))?;
            }
            sample("unchanged", None)?;
        }
        for round in 0..24 {
            editor.search(if round % 2 == 0 {
                "iron-plate".into()
            } else {
                "iron".into()
            });
            let start = Instant::now();
            frame(&ctx, &mut editor, &view);
            let search = start.elapsed().as_secs_f64() * 1000.;
            assert_eq!(editor.match_count(), n - 1);
            editor.scroll_to(n - 12);
            let start = Instant::now();
            frame(&ctx, &mut editor, &view);
            let scroll = start.elapsed().as_secs_f64() * 1000.;
            assert!(
                editor.visible_range().end >= n - 2,
                "{:?}",
                editor.visible_range()
            );
            if round >= 4 {
                for (name, t) in [("search", search), ("scroll", scroll)] {
                    times.entry(name).or_default().push([0., 0., t, t]);
                }
            }
            editor.scroll_to(0);
            frame(&ctx, &mut editor, &view);
        }
        println!("{n} median/p95 ms: reducer | snapshot | egui+tessellate | total");
        for (name, mut samples) in times {
            print!("{name:12}");
            for column in 0..4 {
                samples.sort_by(|a, b| a[column].total_cmp(&b[column]));
                print!("  {:.3}/{:.3}", samples[9][column], samples[18][column]);
            }
            println!();
        }
    }
    Ok(())
}
