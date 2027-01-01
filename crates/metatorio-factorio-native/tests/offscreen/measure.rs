//! Opt-in desktop path. Unlike editor_benchmark this includes background
//! command scheduling, concurrent solving, filtering and a real GPU readback.
//! No OS window, OS input method, compositor, VSync or display is timed.
use super::*;
use metatorio_factorio_host::app::load_store_from_dump;
use metatorio_factorio_project::AppMessage;
use std::collections::BTreeMap;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 800;

fn frame(session: &mut Session, ctx: &Context) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(
            Default::default(),
            vec2(WIDTH as f32, HEIGHT as f32),
        )),
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        assert!(crate::support::render(session, ctx).is_none())
    })
}

fn until_rendered(
    session: &mut Session,
    gpu: &RenderState,
    ctx: &Context,
    action: AppMessage,
    changed: bool,
    capture: &str,
) -> [f64; 2] {
    let revision = session.revision() + u64::from(changed);
    let mut committed = None;
    let mut pending = FullOutput::default();
    let start = Instant::now();
    session.send(action);
    loop {
        pending.append(frame(session, ctx));
        let solved = session.pending() == 0 && session.preview_ready();
        if session.revision() == revision && (committed.is_none() || solved) {
            let output = std::mem::take(&mut pending);
            let at = draw(
                gpu,
                ctx,
                output,
                if solved { capture } else { "" },
                WIDTH,
                HEIGHT,
            );
            let elapsed = (at - start).as_secs_f64() * 1000.;
            let first = *committed.get_or_insert(elapsed);
            if solved {
                assert!(session.editor.cost().is_some(), "no current solution");
                return [first, elapsed];
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "no frame at revision {revision}"
        );
        // Allow scheduler progress while synthetic input is idle. The wait
        // contributes to the measurements just like the GPU buffer copy.
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "release benchmark, requires a working wgpu adapter and HiGHS"]
fn editing_while_solving_and_filtering() {
    let (workers, gpu) = renderer();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/data-raw-dump.json");
    let store = load_store_from_dump(&path).unwrap();
    for n in [32, 10_000] {
        let mut r = Runtime::from_document(scenario::document(n)).unwrap();
        r.install_context("game".into(), store.clone()).unwrap();
        r.set_active_context(Some("game".into()));
        let ctx = Context::default();
        metatorio_game_native::configure(&ctx);
        let mut session = Session::new(r, &ctx, workers.handle().clone()).unwrap();
        let scope = Scope::new(ProjectId(1), FactoryId(2));
        session.editor.select(scope);
        session.editor.search("iron-plate".into());
        let cold = until_rendered(&mut session, &gpu, &ctx, scope.solve(), false, "");
        println!("{n} warmup command to frame and solved {cold:.3?} ms");
        let mut times = BTreeMap::<&str, Vec<[f64; 2]>>::new();
        for round in 0..24 {
            for (label, command) in scenario::cycle(n, round) {
                let result = until_rendered(&mut session, &gpu, &ctx, command, true, "");
                assert_eq!(session.editor.match_count(), n - 1);
                assert!(session.editor.visible_range().len() < 24);
                assert!(!session.editor.has_draft());
                if round >= 4 {
                    times.entry(label).or_default().push(result);
                }
            }
        }
        assert_eq!(session.revision(), 120);
        for (label, mut values) in times {
            print!("{n} {label:12} first | solved (median/p95 ms):");
            for i in 0..2 {
                values.sort_by(|a, b| a[i].total_cmp(&b[i]));
                print!(" {:.3}/{:.3}", values[9][i], values[18][i]);
            }
            println!();
        }
    }
}

#[test]
#[ignore = "set METATORIO_NATIVE_PROJECT and METATORIO_NATIVE_DUMP to a pinned project and its matching game"]
fn render_saved_factory() {
    let (workers, gpu) = renderer();
    let ctx = Context::default();
    metatorio_game_native::configure(&ctx);
    let mut runtime = Runtime::new();
    let project = std::env::var_os("METATORIO_NATIVE_PROJECT").expect("project path");
    let dump = std::env::var_os("METATORIO_NATIVE_DUMP").expect("data-raw-dump.json path");
    let start = Instant::now();
    runtime.load_document_file(project).unwrap();
    let p = runtime.state().project_rows().next().expect("project");
    let id = p.context_id().expect("pinned context").to_owned();
    let store = load_store_from_dump(Path::new(&dump)).unwrap();
    runtime.install_context(id.clone(), store).unwrap();
    runtime.set_active_context(Some(id));
    let mut session = Session::new(runtime, &ctx, workers.handle().clone()).unwrap();
    let scope = session.first_scope().expect("non-empty project");
    session.editor.select(scope);
    println!("load project and game {:?}", start.elapsed());
    let times = until_rendered(&mut session, &gpu, &ctx, scope.solve(), false, "saved");
    let cost = session.editor.cost().unwrap();
    println!(
        "rows {} cost {cost:.12} first and solved {times:.3?} ms",
        session.editor.match_count()
    );
    let total = session.editor.match_count();
    for (label, query) in [("search", "iron"), ("clear", "")] {
        let start = Instant::now();
        session.editor.search(query.to_owned());
        let output = frame(&mut session, &ctx);
        let ready = draw(&gpu, &ctx, output, "", WIDTH, HEIGHT);
        println!(
            "{label} rows {} {:?}",
            session.editor.match_count(),
            ready - start
        );
        assert_eq!(session.editor.cost(), Some(cost));
    }
    let last = total.saturating_sub(1);
    session.editor.scroll_to(last);
    for _ in 0..2 {
        draw(&gpu, &ctx, frame(&mut session, &ctx), "", WIDTH, HEIGHT);
    }
    assert!(session.editor.visible_range().contains(&last));
    assert!(
        session
            .documents()
            .tabs()
            .unwrap()
            .tabs
            .iter()
            .all(|t| !t.modified),
        "viewing a detached copy must not write changes"
    );
}
