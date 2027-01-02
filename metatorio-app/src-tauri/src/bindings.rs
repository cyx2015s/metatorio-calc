//! Generate each adapter's own TypeScript contract from its Rust registry.
#[cfg(test)]
mod tests {
    use std::{fs, io::Write, path::Path};
    use tauri_specta::Builder;

    fn directory() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/runtime")
    }

    fn render(builder: Builder<tauri::Wry>) -> String {
        let path =
            std::env::temp_dir().join(format!("metatorio-bindings-{}.ts", std::process::id()));
        builder
            .export(specta_typescript::Typescript::default(), &path)
            .expect("render IPC bindings");
        let generated = fs::read_to_string(&path).expect("read generated bindings");
        fs::remove_file(path).expect("remove temporary bindings");
        // Specta separates union variants with " | ", even when the
        // next variant starts with a newline and documentation.
        let mut output = String::with_capacity(generated.len());
        for line in generated.trim_end().lines() {
            output.push_str(line.trim_end());
            output.push('\n');
        }
        output
    }

    // Plugin payloads are local types. Keep them in their own modules so
    // that adding a panel cannot change unrelated generated IPC types.
    fn modules() -> impl Iterator<Item = (String, Builder<tauri::Wry>)> {
        crate::interfaces()
            .into_iter()
            .map(|api| (api.file.to_owned(), api.bindings()))
            .chain(metatorio_bundle::NATIVE.iter().map(|p| {
                (
                    format!("{}-bindings.ts", p.id),
                    Builder::new()
                        .dangerously_cast_bigints_to_number()
                        .types(&(p.types)()),
                )
            }))
    }

    #[test]
    #[ignore = "explicitly regenerate checked-in frontend bindings"]
    fn export_frontend_bindings() {
        let generated = modules()
            .map(|(name, builder)| (directory().join(name), render(builder)))
            .collect::<Vec<_>>();
        for (path, source) in generated {
            if fs::read(&path).ok().as_deref() == Some(source.as_bytes()) {
                continue;
            }
            // Readers can memory-map a checked-in file even during a build.
            // Replace it atomically instead of truncating it in place.
            let mut next =
                tempfile::NamedTempFile::new_in(directory()).expect("stage IPC bindings");
            next.write_all(source.as_bytes()).unwrap();
            next.persist(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        }
    }

    #[test]
    fn bindings_are_current() {
        for (name, builder) in modules() {
            let checked_in =
                fs::read_to_string(directory().join(&name)).expect("read checked-in bindings");
            assert_eq!(
                checked_in.replace("\r\n", "\n"),
                render(builder),
                "{name} changed; run pnpm bindings in metatorio-app and commit the result"
            );
        }
    }
}
