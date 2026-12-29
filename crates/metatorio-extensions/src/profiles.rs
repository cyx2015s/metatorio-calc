//! Offline counterpart of the in-process Factorio context importer.
//! Never bind the result to a live project or replace an existing file.
use metatorio_data::profile;
use serde::Serialize;
use std::{io::Write, path::Path};

mod capture;
mod source;
pub use capture::{Compilers, Lookup, ProfileOption, ProfilePreview, Resolve};
pub use profile::context_id;
pub use source::ProfileSource;

#[derive(Serialize)]
pub struct Description {
    pub context_id: String,
    pub profile: Option<profile::Profile>,
}

pub use metatorio_data::dump::{Parsed, parse, read_rules};

pub fn parse_with(
    raw: &[u8],
    passes: &metatorio_runtime::factorio::CatalogPasses,
) -> Result<Parsed, String> {
    metatorio_data::dump::parse_with(raw, |b| passes.attach(b))
}

pub fn inspect(raw: &[u8]) -> Result<Description, String> {
    let source = metatorio_data::dump::Source::new(raw);
    Ok(Description {
        context_id: source.id().to_owned(),
        profile: source.parse_with(|_| Ok(()))?.profile,
    })
}

pub fn derive_file(raw: &[u8], rules: &str, output: &Path) -> Result<Description, String> {
    let prepared = profile::prepare(raw, rules)?;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    temp.write_all(&prepared.raw)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    temp.persist_noclobber(output)
        .map_err(|e| format!("请指定新的输出文件 {}，{e}", output.display()))?;
    Ok(Description {
        context_id: profile::context_id(&prepared.raw),
        profile: Some(prepared.profile),
    })
}
