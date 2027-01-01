//! One FIFO for all readers of local documents and all writers in a
//! workspace. Acquire it before the editor, release the editor while doing
//! expensive I/O. Save As keeps the old binding until publication succeeds.
//!
//! A path is owned by a live binding, not by a name in a UI or a game file.
//! The queue only holds weak reservations. Undoable collections may keep
//! theirs while a project is hidden. The host never hands a path to a game.
use crate::{DocumentFile, Editor};
use metatorio_games::ReplacementCheck;
use std::{
    fs::{self, File},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};
use tempfile::NamedTempFile;
use tokio::sync::{Mutex, OwnedMutexGuard};
use xxhash_rust::xxh3::{Xxh3Default, xxh3_128};

mod sources;
#[cfg(windows)]
mod windows;
pub use sources::Sources;
#[cfg(all(windows, feature = "file-test-hook"))]
#[doc(hidden)]
pub static BEFORE_REPLACE: std::sync::OnceLock<fn(&Path)> = std::sync::OnceLock::new();

#[derive(Default)]
pub struct FileQueue(Arc<Mutex<Directory>>);

impl FileQueue {
    pub(crate) fn with_checks(checks: Arc<[ReplacementCheck]>) -> Self {
        Self(Arc::new(Mutex::new(Directory {
            checks,
            ..Default::default()
        })))
    }

    pub async fn lock(&self) -> OwnedMutexGuard<Directory> {
        self.0.clone().lock_owned().await
    }

    pub fn try_lock(&self) -> Result<OwnedMutexGuard<Directory>, tokio::sync::TryLockError> {
        self.0.clone().try_lock_owned()
    }
}

/// A newly reserved path has a unique lifetime. Association checks and
/// confirmation stamps never compare display names or disclose paths.
struct Claim {
    id: crate::Publication,
    path: PathBuf,
}

#[derive(Default)]
pub struct Directory {
    #[cfg(feature = "file-test-hook")]
    #[doc(hidden)]
    pub before_stage: crate::Signal<()>,
    paths: Vec<Weak<Claim>>,
    checks: Arc<[ReplacementCheck]>,
}

/// Opaque authority to bind the name. An independent open cannot claim
/// another editor's file, including via a canonical alias.
pub struct Reservation {
    claim: Arc<Claim>,
    checks: Arc<[ReplacementCheck]>,
}

impl Directory {
    /// Call with a canonical location. An editor may renew its own claim.
    pub fn reserve(
        &mut self,
        path: &Path,
        current: Option<&Binding>,
    ) -> Result<Reservation, String> {
        self.paths.retain(|owner| owner.strong_count() != 0);
        for owner in self.paths.iter().filter_map(Weak::upgrade) {
            if owner.path == path {
                if current.is_some_and(|binding| binding.claim.id == owner.id) {
                    return Ok(Reservation {
                        claim: owner,
                        checks: self.checks.clone(),
                    });
                }
                return Err(format!(
                    "「{}」已在另一份文档中打开。请切回原文档，或另选文件。",
                    path.display()
                ));
            }
        }
        let claim = Arc::new(Claim {
            id: crate::Publication::issue()?,
            path: path.to_owned(),
        });
        self.paths.push(Arc::downgrade(&claim));
        Ok(Reservation {
            claim,
            checks: self.checks.clone(),
        })
    }
}

/// Keep the original bytes' stamp even if importing remapped IDs or
/// normalized the document. No write authority is derived from serialization.
pub struct Binding {
    claim: Arc<Claim>,
    version: DiskVersion,
    protected: bool,
    selection: Option<String>,
    error: Option<String>,
}

impl Binding {
    fn new(claim: Arc<Claim>, version: DiskVersion) -> Self {
        Self {
            claim,
            version,
            protected: false,
            selection: None,
            error: None,
        }
    }

    pub fn info(&self) -> DocumentFile {
        DocumentFile {
            binding: self.claim.id.wire(),
            name: self
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            protected: self.protected,
            selection: self.selection.clone(),
            error: self.error.clone(),
        }
    }

    pub fn linked(&self) -> bool {
        !self.protected
    }

    pub(super) fn protect(&mut self, protected: bool) {
        self.protected = protected;
    }

    pub(super) fn selection(&mut self, selection: String) {
        self.selection = Some(selection);
    }

    pub(super) fn failed(&mut self, error: String) {
        self.error = Some(error);
    }

    /// Always use the bytes read (or last written) by this editor.
    pub fn target(&self) -> Option<SaveTarget> {
        self.linked().then(|| SaveTarget {
            path: self.claim.path.clone(),
            bound: Some(self.version),
        })
    }

    pub fn path(&self) -> &Path {
        &self.claim.path
    }
    pub fn version(&self) -> DiskVersion {
        self.version
    }
}

impl Reservation {
    pub fn bind(self, version: DiskVersion) -> Binding {
        Binding::new(self.claim, version)
    }
}

/// A picker authorizes replacing a selected version. An in-place save
/// instead requires the original binding, even when the file is absent.
pub struct SaveTarget {
    path: PathBuf,
    bound: Option<DiskVersion>,
}

impl SaveTarget {
    pub fn selected(path: PathBuf) -> Self {
        Self { path, bound: None }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_bound(&self) -> bool {
        self.bound.is_some()
    }

    /// Resolve the picker and reserve the canonical name before exporting.
    /// The callback holds the editor lock only for ownership and capture.
    pub fn prepare<T>(
        &self,
        capture: impl FnOnce(&Path) -> Result<(Reservation, T), String>,
    ) -> Result<(WritePlan, T), String> {
        let origin = canonical_destination(&self.path).map_err(|e| e.to_string())?;
        let (reservation, snapshot) = capture(&origin)?;
        if reservation.claim.path != origin {
            return Err("保存目标与预留位置不一致".into());
        }
        let expected = match self.bound {
            Some(version) => Destination::Bound(version),
            None => Destination::selected(&self.path).map_err(|e| e.to_string())?,
        };
        Ok((
            WritePlan {
                target: self.path.clone(),
                origin: reservation.claim,
                expected,
                checks: reservation.checks,
            },
            snapshot,
        ))
    }
}

pub struct WritePlan {
    target: PathBuf,
    origin: Arc<Claim>,
    expected: Destination,
    checks: Arc<[ReplacementCheck]>,
}

/// A finished temporary file next to its destination. The stamp describes
/// the bytes that will be published, never a different serialization.
pub struct Staged {
    file: NamedTempFile,
    version: DiskVersion,
}

impl Staged {
    pub fn written(mut file: NamedTempFile) -> io::Result<Self> {
        let version = DiskVersion::read(file.as_file_mut())?;
        Ok(Self { file, version })
    }

    pub fn text(target: &Path, text: &str) -> io::Result<Self> {
        use std::io::Write;
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::Builder::new()
            .prefix(".metatorio-")
            .suffix(".tmp")
            .tempfile_in(parent)?;
        let bytes = text.as_bytes();
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        Ok(Self {
            file,
            version: DiskVersion::of(bytes),
        })
    }
}

#[cfg(windows)]
type Existing = windows::Replacement;
#[cfg(not(windows))]
type Existing = File;

impl WritePlan {
    /// Stage next to the canonical destination, even for a picker alias.
    pub fn path(&self) -> &Path {
        &self.origin.path
    }

    pub fn unchanged(&self) -> bool {
        matches!(self.existing(), Ok(Some(_)))
    }

    /// A busy editor invalidates the disk proof. Recheck off-lock, then
    /// let the editor validate its live owner, publish and update history
    /// in one critical section. No serialization, hashing or flush there.
    pub fn commit<T, R>(
        &self,
        editor: &Editor<T>,
        staged: Staged,
        commit: impl FnOnce(&mut T, Pending<'_>) -> Result<R, String>,
    ) -> Result<R, String> {
        editor.commit_after_check(
            || self.check(),
            |live, replace| {
                commit(
                    live,
                    Pending {
                        origin: &self.origin,
                        replace,
                        staged,
                    },
                )
            },
        )
    }

    fn check(&self) -> io::Result<Option<Existing>> {
        let replace = self.existing()?;
        #[cfg(windows)]
        let replace = replace
            .map(|f| windows::Replacement::reserve(f, self.path()))
            .transpose()?;
        Ok(replace)
    }

    fn existing(&self) -> io::Result<Option<File>> {
        existing_destination(&self.target, self.path(), self.expected, &self.checks)
    }
}

/// One-shot publication, available only inside a checked editor transaction.
pub struct Pending<'a> {
    origin: &'a Arc<Claim>,
    replace: io::Result<Option<Existing>>,
    staged: Staged,
}

impl Pending<'_> {
    pub fn publish(self) -> io::Result<Binding> {
        let Staged {
            file: staged,
            version,
        } = self.staged;
        // If the picker reached a file through a link, replace the verified
        // target, not the link. The caller already checked this association.
        let target = self.origin.path.as_path();
        match self.replace? {
            None => {
                staged.persist_noclobber(target).map_err(|e| e.error)?;
            }
            #[cfg(windows)]
            Some(checked) => checked.publish(staged, target)?,
            #[cfg(not(windows))]
            Some(_) => {
                staged.persist(target).map_err(|e| e.error)?;
            }
        }
        if dunce::canonicalize(target)? != target {
            return Err(io::Error::other("保存后目标位置发生改变，请重新核对文件"));
        }
        Ok(Binding::new(self.origin.clone(), version))
    }
}

/// Detect accidental edits, including equal-length files with restored
/// timestamps. Track the actual bytes, never a re-serialization of remapped
/// project IDs. This is a change detector, not authentication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskVersion {
    len: u64,
    hash: u128,
}

impl DiskVersion {
    /// A round-trip tag for a picker, distinct from the file handle.
    pub(crate) fn tag(self) -> String {
        format!("{:x}-{:032x}", self.len, self.hash)
    }

    pub fn of(raw: &[u8]) -> Self {
        Self {
            len: raw.len() as u64,
            hash: xxh3_128(raw),
        }
    }

    pub fn read(file: &mut File) -> io::Result<Self> {
        file.rewind()?;
        let mut block = [0; 32 * 1024];
        let mut hash = Xxh3Default::new();
        let mut len = 0;
        loop {
            let count = match file.read(&mut block) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            hash.update(&block[..count]);
            len += count as u64;
        }
        Ok(Self {
            len,
            hash: hash.digest128(),
        })
    }
}

#[derive(Clone, Copy)]
enum Destination {
    New,
    Bound(DiskVersion),
    // Only an explicit Save As to a file that already existed when the
    // save began may replace an unrelated document.
    Selected(DiskVersion),
}

impl Destination {
    // Freeze the bytes *before* exporting the World, including for explicit
    // Save As. Selecting an existing file does not authorize replacing a
    // newer version which arrived while this save was being staged.
    fn selected(target: &Path) -> io::Result<Self> {
        // Reject directories, devices and pipes before trying to consume
        // an unbounded stream while holding the project's file queue.
        match fs::metadata(target) {
            Ok(meta) if !meta.is_file() => Err(io::Error::other("另存目标不是普通文件")),
            Ok(_) => DiskVersion::read(&mut File::open(target)?).map(Self::Selected),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::New),
            Err(e) => Err(e),
        }
    }
}

/// Verify the destination after the slow serialization and flush. A missing
/// file can be recreated, but a new arrival may not be overwritten. Existing
/// files return the same handle used to check their content. On Windows
/// its share mode guards against in-place writes through publication.
/// Other platforms still use an optimistic content check and atomic rename.
fn existing_destination(
    target: &Path,
    origin: &Path,
    expected: Destination,
    checks: &[ReplacementCheck],
) -> io::Result<Option<File>> {
    let conflict =
        || io::Error::other("原文件已被外部修改或替换，未覆盖磁盘内容。请另存到不同文件。");
    if matches!(expected, Destination::Bound(_)) && target != origin {
        return Err(conflict());
    }
    let before = match fs::metadata(target) {
        Ok(info) if info.is_file() => info,
        Ok(_) => return Err(conflict()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if canonical_destination(target)? != origin {
                return Err(conflict());
            }
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let version = match expected {
        Destination::New => return Err(conflict()),
        Destination::Bound(version) | Destination::Selected(version) => version,
    };
    #[cfg(windows)]
    let mut file = windows::guard(target)?;
    #[cfg(not(windows))]
    let mut file = File::open(target)?;
    // The file format check and digest must describe the same handle.
    if matches!(expected, Destination::Selected(_)) {
        for check in checks {
            file.rewind()?;
            check(&mut file)?;
        }
    }
    if before.len() != version.len || DiskVersion::read(&mut file)? != version {
        return Err(conflict());
    }
    let after = fs::metadata(target)?;
    if before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || before.created().ok() != after.created().ok()
        || canonical_destination(target)? != origin
    {
        return Err(conflict());
    }
    Ok(Some(file))
}

/// For a not-yet-created file, canonicalize its parent so a relative Save As
/// cannot bypass another project's remembered destination after external deletion.
pub fn canonical_destination(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = match dunce::canonicalize(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let name = path.file_name().ok_or(e)?;
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            dunce::canonicalize(parent)?.join(name)
        }
        Err(e) => return Err(e),
    };
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selecting_a_non_file_rejects_it_before_reading() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Destination::selected(dir.path()).is_err());
        #[cfg(unix)]
        assert!(Destination::selected(Path::new("/dev/null")).is_err());
    }

    #[test]
    fn bound_file_versions_match_the_parser_input_across_reader_boundaries() {
        use std::io::Write;
        let mut file = tempfile::tempfile().unwrap();
        let bytes: Vec<u8> = (0..(2 * 65536 + 17)).map(|i| (i % 211) as u8).collect();
        file.write_all(&bytes).unwrap();
        for len in [bytes.len(), 65537, 65536, 65535, 241, 240, 17, 0] {
            file.set_len(len as u64).unwrap();
            assert_eq!(
                DiskVersion::read(&mut file).unwrap(),
                DiskVersion::of(&bytes[..len])
            );
        }
    }
}
