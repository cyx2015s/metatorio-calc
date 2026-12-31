//! One installation per reader. Combine native declarations with optional
//! host passes before ordering them, and bind the settings before importing
//! the first project. A loader never accepts a caller-supplied context ID.
use super::{CatalogPass, CatalogPasses, Project, Selection};
use crate::{ProjectImport, settings::InspectionRegistry};
use ecs_app::Slots;
use metatorio_games::Games;

pub struct ProjectLoader {
    games: Games,
    passes: CatalogPasses,
    settings: InspectionRegistry,
}

impl ProjectLoader {
    /// A single-document write must not destroy an unopened collection.
    /// Inspect only the envelope so unknown requirements and old formats
    /// remain protected even when this build cannot import their contents.
    pub(super) fn check_replacement(input: &mut dyn std::io::Read) -> std::io::Result<()> {
        use serde::{Deserialize, de::IgnoredAny};
        use std::io::{self, BufRead, BufReader};

        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Version {
            Declared(metatorio_games::FileContract),
            Other(IgnoredAny),
        }

        #[derive(Deserialize)]
        struct Envelope {
            // Field order also covers the positional JSON accepted by serde.
            #[serde(default)]
            schema_version: Option<Version>,
            // IgnoredAny is zero-sized, even for a very large collection.
            projects: Vec<IgnoredAny>,
        }

        let mut input = BufReader::new(input);
        // A short read may split the UTF-8 BOM.
        if input.fill_buf()?.first() == Some(&0xef) {
            for byte in b"\xef\xbb\xbf" {
                if input.fill_buf()?.first() != Some(byte) {
                    return Ok(());
                }
                input.consume(1);
            }
        }
        let envelope = match serde_json::from_reader::<_, Envelope>(input) {
            Ok(envelope) => envelope,
            Err(e) if e.is_io() => return Err(e.into()),
            Err(_) => return Ok(()),
        };
        if let Some(Version::Declared(header)) = envelope.schema_version
            && header.game != super::ID
            && metatorio_games::validate_id(&header.game).is_ok()
        {
            return Ok(());
        }
        if envelope.projects.len() > 1 {
            return Err(io::Error::other(
                "目标是多项目工程合集，另存单个项目会丢失其他项目。请另选文件。",
            ));
        }
        Ok(())
    }

    /// Capture a prepared workspace. Replaying prepare would reconstruct
    /// private host imports and give catalog passes different identities.
    pub fn installed(runtime: &crate::Runtime) -> Self {
        Self {
            games: runtime.games().clone(),
            passes: runtime.catalog_passes().clone(),
            settings: runtime.state().inspection_registry().as_ref().clone(),
        }
    }

    /// A standalone runtime has no additional host passes or fields.
    pub fn for_games(games: &Games) -> Result<Self, String> {
        let mut loader = None;
        games.prepare::<Project>(|slots| {
            loader = Some(Self::assemble(games, slots)?);
            Ok(())
        })?;
        loader.ok_or_else(|| "当前宿主没有安装 Factorio 工程读取器".into())
    }

    /// Assemble an embedded workspace once. Only slots understood by the
    /// native reader are forwarded. In particular a provider cannot claim
    /// the host's tools or inject another inspector through an import hook.
    pub fn for_workspace(
        games: &Games,
        host: &mut Slots<'_>,
        add_fields: impl FnOnce(&mut InspectionRegistry) -> Result<(), String>,
    ) -> Result<Self, String> {
        games.prepare::<Project>(|imports| {
            for pass in imports.take::<dyn CatalogPass>() {
                host.provide::<dyn CatalogPass>(pass)?;
            }
            for producer in imports.take::<super::processes::Registration>() {
                host.provide::<super::processes::Registration>(producer)?;
            }
            for field in imports.take::<InspectionRegistry>() {
                host.provide::<InspectionRegistry>(field)?;
            }
            Ok(())
        })?;
        // Standalone inspectors can operate with no reader. Never bind an
        // unrelated game's algorithms to an unprepared Factorio runtime.
        let empty = Games::default();
        let mut loader = Self::assemble(
            if games.contains_document::<Project>() {
                games
            } else {
                &empty
            },
            host,
        )?;
        add_fields(&mut loader.settings)?;
        Ok(loader)
    }

    pub(super) fn assemble(games: &Games, imports: &mut Slots<'_>) -> Result<Self, String> {
        let passes = CatalogPasses::assemble(games, imports)?;
        let mut settings = InspectionRegistry::default();
        for register in imports.take::<InspectionRegistry>() {
            register(&mut settings).map_err(|e| e.to_string())?;
        }
        Ok(Self {
            games: games.clone(),
            passes,
            settings,
        })
    }

    pub fn games(&self) -> &Games {
        &self.games
    }

    pub fn catalog_passes(&self) -> &CatalogPasses {
        &self.passes
    }

    pub fn settings(&self) -> &InspectionRegistry {
        &self.settings
    }

    /// Offline tools use the same migration and context checks as an open
    /// session. Hash and compile the exact same bytes with the pinned passes.
    pub fn open(
        &self,
        file: ProjectImport,
        raw: &[u8],
        selection: Selection,
    ) -> Result<Project, String> {
        if !self.games.contains_document::<Project>() {
            return Err("当前宿主没有安装 Factorio 工程读取器".into());
        }
        let source = metatorio_data::dump::Source::new(raw);
        let id = source.id().to_owned();
        let store = source.parse_with(|b| self.passes.attach(b))?.store;
        Project::from_import(self, file, id, store, selection)
    }
}

#[test]
fn a_partial_read_cannot_authorize_overwriting_a_document() {
    use std::io::{self, Read};
    struct Fault;
    impl Read for Fault {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }

    let check = <Project as metatorio_games::Document>::REPLACEMENT_CHECK.unwrap();
    let mut file = b"\xef"
        .as_slice()
        .chain(b"\xbb\xbf{\"projects\":[{},".as_slice())
        .chain(Fault);
    assert_eq!(
        check(&mut file).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
}
