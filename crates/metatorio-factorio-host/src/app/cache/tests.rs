use super::*;

const RAW: &[u8] = br#"{"item":{"ore":{}}}"#;
fn setup() -> (TempDir, FactorioEditor, ContextMeta) {
    let root = tempfile::tempdir().unwrap();
    let state = FactorioEditor::default();
    state.contexts.lock().unwrap().dir = root.path().join("contexts");
    let meta = ContextMeta {
        id: context_id_of(RAW),
        name: "fresh".into(),
        created_at: 0,
        mods: vec![],
        profile: None,
        game_version: None,
    };
    (root, state, meta)
}

#[test]
fn an_import_parent_can_contain_sessions_and_the_cache_itself() {
    let (tmp, state, meta) = setup();
    let root = tmp.path();
    for dir in [
        "item",
        "utility",
        "quality",
        "tile",
        "space-location",
        "item/private",
        "personal",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("a.png"), dir.as_bytes()).unwrap();
    }
    fs::write(root.join("document.metatorio"), b"other data").unwrap();
    fs::write(root.join("item/notes.json"), b"private").unwrap();
    fs::write(root.join("dump.json"), RAW).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("personal"), root.join("entity")).unwrap();
        std::os::unix::fs::symlink(root.join("dump.json"), root.join("item/other.png")).unwrap();
    }
    let src = IconSource::Copy(root.to_owned());
    let info = profiles::import(&state, meta.name, RAW, None, &src).unwrap();
    let dst = root.join("contexts").join(&info.id).join("icons");
    for dir in ["item", "utility", "quality", "tile", "space-location"] {
        assert_eq!(
            fs::read(dst.join(dir).join("a.png")).unwrap(),
            dir.as_bytes()
        );
    }
    for rel in [
        "contexts",
        "item/private",
        "personal",
        "item/notes.json",
        "entity",
        "item/other.png",
        "document.metatorio",
        "dump.json",
    ] {
        assert!(!dst.join(rel).exists(), "{rel}");
    }
    fs::write(dst.join(".incomplete"), b"retry").unwrap();
    let src = IconSource::Copy(dst.clone());
    profiles::import(&state, "again".into(), RAW, None, &src).unwrap();
    assert_eq!(fs::read(dst.join("item/a.png")).unwrap(), b"item");
    assert!(dst.join(".incomplete").exists());
    for (kind, name, catalog) in [
        ("item", "../quality/a", info.id.clone()),
        ("item/..", "a", info.id.clone()),
        ("quality", "a", format!("./{}", info.id)),
    ] {
        assert!(
            state
                .documents()
                .asset(
                    metatorio_factorio_catalog::ID,
                    &catalog,
                    &metatorio_games::AssetKey::new(kind, name)
                )
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn a_deleted_or_replaced_publication_rejects_both_a_delayed_writer_and_activation() {
    for replace in [false, true] {
        let (tmp, state, meta) = setup();
        let first = Registration::begin(&state, meta.id.clone()).unwrap();
        let initial = first
            .prepare(&meta, RAW, None, &IconSource::None, |_| unreachable!())
            .unwrap();
        first
            .publish(&state, &meta, RAW, &IconSource::None, initial)
            .unwrap();
        let old = Registration::begin(&state, meta.id.clone()).unwrap();
        let src = IconSource::Render {
            game_root: tmp.path().to_owned(),
            mod_dir: None,
        };
        let staged = old
            .prepare(&meta, RAW, Some(b"old locale"), &src, |dest| {
                // Deterministic interleaving in the middle of rendering.
                state.contexts.lock().unwrap().remove(&meta.id).unwrap();
                if replace {
                    profiles::import(&state, "second".into(), RAW, None, &IconSource::None)
                        .unwrap();
                    state.runtime.lock().unwrap().set_active_context(None);
                }
                fs::create_dir_all(dest.join("item")).unwrap();
                fs::write(dest.join("item/old.png"), b"old").unwrap();
                Ok(true)
            })
            .unwrap();
        let path = tmp.path().join("contexts").join(&meta.id);
        assert!(old.publish(&state, &meta, RAW, &src, staged).is_err());
        let store = metatorio_extensions::profiles::parse(RAW).unwrap().store;
        assert!(first.install(&state, store, true).is_err());
        assert_eq!(path.exists(), replace);
        assert!(!path.join("icons").exists());
        assert!(!path.join("locale.json").exists());
        assert_eq!(state.runtime.lock().unwrap().active_context(), None);
        let info = profiles::import(&state, "next".into(), RAW, None, &IconSource::None).unwrap();
        assert_eq!(info.name, if replace { "second" } else { "next" });
    }
}

#[test]
fn failed_render_never_replaces_an_existing_cache_or_leaves_a_placeholder() {
    let (_tmp, state, meta) = setup();
    let icon = IconSource::Render {
        game_root: PathBuf::new(),
        mod_dir: None,
    };
    let job = Registration::begin(&state, meta.id.clone()).unwrap();
    let root = state.contexts.lock().unwrap().icon_root(&meta.id);
    for existing in [false, true] {
        if existing {
            fs::create_dir_all(root.join("item")).unwrap();
            fs::write(root.join("item/old.png"), b"old").unwrap();
            fs::write(root.join(".layout"), "1").unwrap();
        }
        let stage = job
            .prepare(&meta, RAW, None, &icon, |dest| {
                fs::create_dir_all(dest).unwrap();
                fs::write(dest.join("unused.png"), b"partial").unwrap();
                Err("fixture failure".into())
            })
            .unwrap();
        assert!(stage.refresh);
        job.publish(&state, &meta, RAW, &icon, stage).unwrap();
        assert_eq!(root.is_dir(), existing);
        assert!(!root.join("unused.png").exists());
        if existing {
            assert_eq!(fs::read(root.join("item/old.png")).unwrap(), b"old");
        }
    }
}
