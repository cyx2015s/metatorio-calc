use ecs_app::App;
use metatorio_games::{DataRoot, DirectoryImport, Document, Empty, Game, Games, Slots, Source};
use std::io::Read;

fn sample(root: &DataRoot) -> Result<Vec<u8>, String> {
    for name in [
        "../Cargo.toml",
        "src",
        "/Cargo.toml",
        "D:/root/file.ext",
        "file:stream",
    ] {
        if root.open(name).is_ok() {
            return Err(format!("unexpected path {name}"));
        }
    }
    let mut bytes = Vec::new();
    root.open("Cargo.toml")
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}
struct SourceFile<const DATA: bool>;
impl<const DATA: bool> Document for SourceFile<DATA> {
    const GAME: &'static str = "source";
    const DATA: Option<&'static str> = if DATA { Some("project manifest") } else { None };
    const DIRECTORY: Option<DirectoryImport> =
        Some(DirectoryImport::new("project directory", sample));
    const EXAMPLE: Option<&'static str> = Some("{}");
    type Selection = Empty;
    type Solve = Empty;
    fn open(_: &Games, _: &mut Slots<'_>, s: Source<'_>, _: Empty) -> Result<Self, String> {
        if s.data != Some(include_bytes!("../Cargo.toml").as_slice()) {
            return Err("expected bytes".into());
        }
        Ok(Self)
    }
    fn solve(&self, _: Empty) -> Result<impl metatorio_games::Response, String> {
        Ok(true)
    }
}

fn game<const DATA: bool>() -> Result<Games, String> {
    let mut app = App::new();
    app.provide::<Game>(Game::document::<SourceFile<DATA>>(
        "Source",
        "Manifest reader",
    ));
    app.try_finish(Games::assemble)
}

#[test]
fn imports_only_via_a_local_choice_and_exports_no_paths() {
    let games = game::<true>().unwrap();
    let desc = games.descriptors().remove(0).document.unwrap();
    assert_eq!(desc.data_directory.as_deref(), Some("project directory"));
    assert!(desc.has_example);
    assert!(games.example("source", "[]").is_err());
    let import = games.directory_import("source").unwrap().unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(import.import(&root.join("Cargo.toml")).is_err());
    let bytes = import.import(root).unwrap();
    let text = games.example("source", "{}").unwrap();
    assert_eq!(text, SourceFile::<true>::EXAMPLE.unwrap());
    let run = |data| {
        games.open(
            "source",
            Source {
                document: &text,
                data: Some(data),
            },
            "{}",
        )
    };
    assert!(run(root.to_str().unwrap().as_bytes()).is_err());
    run(&bytes).unwrap();
    let session = games.open_directory("source", &text, root, "{}").unwrap();
    assert_eq!(session.run(None, None, "{}").unwrap().result, true);
    assert!(
        games
            .open_directory("source", &text, &root.join("Cargo.toml"), "{}")
            .is_err()
    );
    assert!(game::<false>().is_err());
}
