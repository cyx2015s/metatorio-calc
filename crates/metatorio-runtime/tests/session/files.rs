use metatorio_factorio_model::ProjectId;
use metatorio_runtime::Runtime;
use std::fs;
const JS_MAX: u64 = (1 << 53) - 1;
#[test]
fn high_project_ids_remain_distinct_across_close_undo_redo_and_reimport() {
    let dir = tempfile::tempdir().unwrap();
    let mut runtime = Runtime::new();
    let path = |name: &str, id: u64| {
        let file = dir.path().join(format!("{name}.metatorio"));
        fs::write(
            &file,
            serde_json::json!({
                "schema_version":{"game":"factorio","requires":[]}, "projects":[{"id":id,"name":name}]
            })
            .to_string(),
        )
        .unwrap();
        file
    };
    let a_path = path("a", JS_MAX);
    let b_path = path("b", JS_MAX);
    runtime.load_document_file(&a_path).unwrap();
    runtime.close_project(ProjectId(JS_MAX)).unwrap();
    runtime.load_document_file(&b_path).unwrap();
    let b = runtime.state().project_rows().next().unwrap().id();
    assert_ne!(b.0, JS_MAX);
    runtime.undo().unwrap();
    runtime.undo().unwrap();
    assert_eq!(
        runtime.state().project_rows().next().unwrap().id().0,
        JS_MAX
    );
    runtime
        .save_document_file(ProjectId(JS_MAX), &a_path)
        .unwrap();
    runtime.redo().unwrap();
    runtime.redo().unwrap();
    assert_eq!(runtime.state().project_rows().next().unwrap().id(), b);
    runtime.save_document_file(b, &b_path).unwrap();
    runtime.undo().unwrap();
    let c_path = path("c", b.0);
    runtime.load_document_file(&c_path).unwrap();
    let c = runtime.state().project_rows().next().unwrap().id();
    assert_ne!(c, b);
    assert_ne!(c.0, JS_MAX);
    assert!(runtime.state().history_status().workspace.redo.is_none());
    runtime.save_document_file(c, &c_path).unwrap();
    let mut fresh = Runtime::new();
    for (file, id, name) in [
        (a_path, ProjectId(JS_MAX), "a"),
        (b_path, b, "b"),
        (c_path, c, "c"),
    ] {
        fresh.load_document_file(file).unwrap();
        assert_eq!(fresh.state().read_project(id).unwrap().name(), name);
    }
}
