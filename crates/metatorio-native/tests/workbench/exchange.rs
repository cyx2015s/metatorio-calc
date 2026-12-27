use super::*;
use metatorio_native::session::Dialog;
use metatorio_shell::extensions::Extensions;

#[test]
fn an_installed_activity_can_supply_a_live_factory_without_publishing_machine_rows() {
    if !LpSolver::default().is_available() {
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../example/extensions/line-exchange");
    let extensions = Extensions::with_lua([root.join("adapter.json")]).unwrap();
    let mut runtime = Runtime::new();
    let (id, store) = app::load_context_dump(&root.join("dump.json"), None).unwrap();
    runtime.install_context(id.clone(), store);
    runtime.set_active_context(Some(id));
    runtime
        .load_document_file(root.join("factory.metatorio"))
        .unwrap();
    let before = runtime.state.read_snapshot();
    let ctx = Context::default();
    metatorio_native::configure(&ctx);
    let workers = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut session =
        Session::with_extensions(runtime, &ctx, workers.handle().clone(), extensions).unwrap();
    let revision = session.revision();
    let mut dialogs = 0;
    let mut frame = |events| {
        ctx.run(input(events), |ctx| {
            if let Some(dialog) = session.frame(ctx) {
                assert!(matches!(dialog, Dialog::ExchangePorts));
                dialogs += 1;
                session.complete_dialog(dialog, root.join("ports.json"));
            }
        })
    };
    let wait = |frame: &mut dyn FnMut(Vec<Event>) -> FullOutput, key: &str| {
        let started = Instant::now();
        loop {
            let out = frame(vec![]);
            if text(&out, key).is_some() {
                break;
            }
            if started.elapsed() > Duration::from_secs(12) {
                let labels = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        Shape::Text(t) => Some(t.galley.text()),
                        _ => None,
                    })
                    .take(40)
                    .collect::<Vec<_>>();
                panic!("did not see {key} among {labels:?}");
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    };
    frame(vec![]);
    click(&mut frame, "扩展试算台");
    wait(&mut frame, "载入模型");
    click(&mut frame, "载入模型");
    click(&mut frame, "应力上限 12 SU");
    click(&mut frame, "校验并载入");
    wait(&mut frame, "工厂联合试算");
    click(&mut frame, "工厂联合试算");
    wait(&mut frame, "选择端口文件…");
    click(&mut frame, "选择端口文件…");
    wait(&mut frame, "power ← 工厂 · 电力");
    click(&mut frame, "联合求解");
    wait(&mut frame, "总成本 58.000000");
    let result = frame(vec![]);
    for field in [
        "roll  ×  6.000000 machine",
        "原厂 #3  ×  4.000000",
        "power ← 工厂 · 电力   48.00000 W",
    ] {
        assert!(text(&result, field).is_some(), "{field}");
    }
    click(&mut frame, "返回生产工程");
    frame(vec![]);
    assert_eq!(dialogs, 1);
    assert!(!session.show_processes);
    assert_eq!(session.revision(), revision);
    assert_eq!(
        &workers
            .block_on(app::get_document(&session.host()))
            .unwrap(),
        &before.export_document()
    );
}
