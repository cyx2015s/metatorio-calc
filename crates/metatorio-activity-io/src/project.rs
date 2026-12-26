//! A portable activity project retains two different things: the native
//! document exactly as supplied, and the complete compiled model for replay.
//! Inspecting a file never selects or invokes an executable adapter.
use crate::{
    Evaluation, Failure, Mode, check_cancelled,
    loaders::{Loaders, valid_id},
};
use serde::Serialize;
use serde_json::value::RawValue;
use xxhash_rust::xxh3::Xxh3;

#[cfg(test)]
mod tests;

const FORMAT: &str = "metatorio-activity-project";

crate::json_record! {
    struct File {
        format: String,
        version: u32,
        loader: String,
        adapter_revision: Option<String>,
        source: String,
        revision: String,
        checksum: String,
        catalog: Box<RawValue>,
    }
}

/// An accidental-change detector, not a signature or a trust mechanism.
/// Length prefixes prevent ambiguous concatenation across part boundaries.
pub(crate) fn stamp(domain: &str, parts: &[&str]) -> String {
    let mut digest = Xxh3::new();
    digest.update(b"metatorio/");
    digest.update(domain.as_bytes());
    for part in parts {
        digest.update(&(part.len() as u64).to_le_bytes());
        digest.update(part.as_bytes());
    }
    format!("{:032x}", digest.digest128())
}

impl File {
    fn checksum(&self) -> String {
        // The canonical mathematical digest of catalog is independently
        // recomputed on read. Preserve the exact native source, even when
        // a change to whitespace or metadata would produce the same LP.
        stamp(
            "project/v1",
            &[
                &self.loader,
                self.adapter_revision.as_deref().unwrap_or(""),
                &self.source,
                &self.revision,
            ],
        )
    }
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActivityCompatibility {
    /// Identity matched. Recompile with expected_revision before adopting.
    Matching,
    Missing,
    Changed,
    Unpinned,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Serialize)]
pub struct ActivityRecovery {
    pub loader: String,
    pub adapter_revision: Option<String>,
    pub revision: String,
    pub source: String,
    pub catalog: String,
    pub state: ActivityCompatibility,
}

/// Both output forms are serialized in Rust. A roundtrip through an
/// editor's JSON number type can change a signed zero in the revision.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActivityFile {
    Catalog,
    Project,
}

/// Make a snapshot of all candidates, never a solution, and never serialize
/// consent, paths, code, exports, drafts or the Factorio project's history.
/// An author may package an approximation without authorizing a solve.
pub fn pack(
    loaders: &Loaders,
    loader: &str,
    source: &str,
    expected_revision: Option<&str>,
) -> Result<String, Failure> {
    prepare(
        loaders,
        loader,
        source,
        expected_revision,
        ActivityFile::Project,
    )
}

/// Recompile the native text on the worker and fail closed if the user's
/// preview is stale. The result is ready to save without reparsing.
pub fn prepare(
    loaders: &Loaders,
    loader: &str,
    source: &str,
    expected_revision: Option<&str>,
    output: ActivityFile,
) -> Result<String, Failure> {
    let report = loaders.run(
        loader,
        source.to_owned(),
        Evaluation::new(Mode::Preview).expect_revision(expected_revision),
    )?;
    let catalog = report
        .frozen_catalog()
        .ok_or_else(|| Failure::new("preview-required", "保存生产模型工程需要完整的候选预览"))?;
    let catalog = serde_json::value::to_raw_value(&catalog).map_err(encoding)?;
    let revision = report.revision().to_owned();
    drop(report);
    check_cancelled()?;
    if output == ActivityFile::Catalog {
        return Ok(Box::<str>::from(catalog).into_string());
    }
    let adapter_revision = loaders.adapter_revision(loader)?.map(str::to_owned);
    let mut file = File {
        format: FORMAT.into(),
        version: 1,
        loader: loader.into(),
        adapter_revision,
        source: source.into(),
        revision,
        catalog,
        checksum: String::new(),
    };
    file.checksum = file.checksum();
    let encoded = serde_json::to_string(&file).map_err(encoding)?;
    check_cancelled()?;
    Ok(encoded)
}

fn encoding(err: serde_json::Error) -> Failure {
    Failure::new("invalid-project", format!("生产模型工程格式错误，{err}"))
}

/// Decode with the built-in catalog format only. The optional registry is
/// queried for ID and version, never for code. A missing adapter does not
/// prevent exact native text recovery or a separate portable replay.
/// Matching still requires explicit activation, recompilation and review.
pub fn read(text: &str, loaders: Option<&Loaders>) -> Result<ActivityRecovery, Failure> {
    check_cancelled()?;
    let file: File =
        serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text)).map_err(encoding)?;
    if file.format != FORMAT || file.version != 1 {
        return Err(Failure::new(
            "unsupported-version",
            "需要版本 1 的生产模型工程",
        ));
    }
    let valid_digest = |s: &str| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid_id(&file.loader)
        || !valid_digest(&file.revision)
        || file
            .adapter_revision
            .as_deref()
            .is_some_and(|s| !valid_digest(s))
        || file.checksum != file.checksum()
    {
        return Err(Failure::new(
            "invalid-project",
            "加载器、原文或活动版本与工程校验值不符",
        ));
    }
    crate::presentation::verify_frozen(file.catalog.get(), &file.revision)?;
    check_cancelled()?;
    let installed = loaders.and_then(|registry| registry.adapter_revision(&file.loader).ok());
    let state = match (installed, file.adapter_revision.as_deref()) {
        (None, _) => ActivityCompatibility::Missing,
        (Some(None), _) | (_, None) => ActivityCompatibility::Unpinned,
        (Some(Some(a)), Some(b)) if a == b => ActivityCompatibility::Matching,
        _ => ActivityCompatibility::Changed,
    };
    Ok(ActivityRecovery {
        loader: file.loader,
        adapter_revision: file.adapter_revision,
        revision: file.revision,
        source: file.source,
        catalog: file.catalog.get().to_owned(),
        state,
    })
}
