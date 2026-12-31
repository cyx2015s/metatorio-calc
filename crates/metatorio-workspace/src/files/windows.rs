//! A checked handle prevents an in-place write, but a different program
//! can still rename that file away. Ask Windows to keep the *actual* file
//! displaced by publication. Never restore it over a possibly newer file.
use std::{
    fs::File,
    io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr,
};
use tempfile::{NamedTempFile, TempPath};
use windows_sys::Win32::{
    Foundation::{ERROR_SHARING_VIOLATION, ERROR_UNABLE_TO_MOVE_REPLACEMENT_2},
    Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileDispositionInfo, FileIdInfo, GetFileInformationByHandleEx, ReplaceFileW,
        SetFileInformationByHandle,
    },
};

/// Request write access without truncating. Two cooperating publishers cannot
/// both take the guard. Sharing DELETE is necessary for ReplaceFileW itself.
pub(super) fn guard(path: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(path)
        .map_err(sharing_conflict)
}

fn sharing_conflict(error: io::Error) -> io::Error {
    if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) {
        io::Error::other("其他程序正在使用文件，未覆盖磁盘内容。请稍后重试或另存到不同文件。")
    } else {
        error
    }
}

#[derive(PartialEq, Eq)]
struct Identity(u64, [u8; 16]);

fn identity(file: &File) -> io::Result<Identity> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: The handle is live and the buffer is exactly FILE_ID_INFO.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        return Err(io::Error::other(format!(
            "无法核对文件身份，请另存到新文件。{error}"
        )));
    }
    Ok(Identity(info.VolumeSerialNumber, info.FileId.Identifier))
}

/// Mark only the inspected file for deletion. Never check an identity and
/// then remove a path that might have been rebound since the check.
fn discard(path: &Path, expected: &Identity) -> io::Result<()> {
    let file = File::options()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)?;
    if identity(&file)? != *expected {
        return Err(io::Error::other("实际替换的文件与核查时不同"));
    }
    let delete = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: The handle has DELETE access. Windows reads a FILE_DISPOSITION_INFO.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const delete).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "文件路径包含空字符",
        ));
    }
    name.push(0);
    Ok(name)
}

pub(super) struct Replacement {
    checked: File,
    original: Identity,
    backup: TempPath,
    placeholder: Identity,
}

impl Replacement {
    /// Reserve a distinct recovery name beside the destination before taking
    /// the editor lock. A retry or a failed edit guard drops the placeholder.
    pub(super) fn reserve(checked: File, target: &Path) -> io::Result<Self> {
        let original = identity(&checked)?;
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let backup = tempfile::Builder::new()
            .prefix(".metatorio-recovery-")
            .suffix(".bak")
            .tempfile_in(parent)?;
        let placeholder = identity(backup.as_file())?;
        Ok(Self {
            checked,
            original,
            backup: backup.into_temp_path(),
            placeholder,
        })
    }

    pub(super) fn publish(mut self, staged: NamedTempFile, target: &Path) -> io::Result<()> {
        if identity(&File::open(target)?)? != self.original {
            return Err(io::Error::other(
                "原文件已被外部替换，未覆盖磁盘内容。请另存到不同文件。",
            ));
        }
        let version = identity(staged.as_file())?;
        if version == self.original
            || version == self.placeholder
            || self.placeholder == self.original
        {
            return Err(io::Error::other(
                "无法区分原文件、备份和暂存工程，请另存到新文件。",
            ));
        }
        let names = (wide(target)?, wide(staged.path())?, wide(&self.backup)?);
        // As in tempfile's Windows persist, clear FILE_ATTRIBUTE_TEMPORARY.
        // ReplaceFileW needs exclusive access to the replacement file.
        let (file, candidate) = staged.keep().map_err(|e| e.error)?;
        drop(file);
        self.backup.disable_cleanup(true);
        #[cfg(feature = "file-test-hook")]
        if let Some(hook) = super::BEFORE_REPLACE.get() {
            hook(target);
        }
        // SAFETY: All three pointers address live NUL-terminated UTF-16 buffers.
        // No flags that ignore ACL or metadata merge errors are requested.
        let ok = unsafe {
            ReplaceFileW(
                names.0.as_ptr(),
                names.1.as_ptr(),
                names.2.as_ptr(),
                0,
                ptr::null(),
                ptr::null(),
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            return Err(self.failed(error, &candidate, &version));
        }
        // Keep the checked file alive until the identity comparison, so even
        // an external unlink cannot recycle its ID. No extra full-file read.
        let result = (|| {
            if identity(&File::open(target)?)? != version {
                return Err(io::Error::other("保存后目标又被外部替换"));
            }
            discard(&self.backup, &self.original)
        })();
        drop(self.checked);
        result.map_err(|error| {
            io::Error::other(format!(
                "文件替换冲突：{error}。请核对当前文件和替换前的备份「{}」，将编辑另存到新文件。",
                self.backup.display()
            ))
        })
    }

    fn failed(&self, error: io::Error, candidate: &Path, version: &Identity) -> io::Error {
        // ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 can leave the destination
        // missing and its streams attached to the candidate. Keep both.
        // On other failures discard only our known empty placeholder and
        // staged file, never an unexpected backup or a rebound pathname.
        if error.raw_os_error() == Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 as i32)
            || discard(&self.backup, &self.placeholder)
                .is_err_and(|e| e.kind() != io::ErrorKind::NotFound)
        {
            return io::Error::other(format!(
                "系统未完成替换：{error}。请核对备份「{}」和暂存工程「{}」，不要覆盖这些文件。",
                self.backup.display(),
                candidate.display()
            ));
        }
        if discard(candidate, version).is_err_and(|e| e.kind() != io::ErrorKind::NotFound) {
            return io::Error::other(format!(
                "系统未完成替换：{error}。请核对暂存工程「{}」。",
                candidate.display()
            ));
        }
        sharing_conflict(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use windows_sys::Win32::Foundation::{
        ERROR_UNABLE_TO_MOVE_REPLACEMENT, ERROR_UNABLE_TO_REMOVE_REPLACED,
    };

    // Exercise the documented on-disk failure states deterministically.
    // No attempt to force a filesystem fault on the development machine.
    #[test]
    fn failed_replace_preserves_an_unexpected_backup_and_a_partly_merged_candidate() {
        for (code, moved) in [
            (ERROR_UNABLE_TO_REMOVE_REPLACED, false),
            (ERROR_UNABLE_TO_MOVE_REPLACEMENT, false),
            (ERROR_UNABLE_TO_MOVE_REPLACEMENT_2, true),
            (ERROR_UNABLE_TO_MOVE_REPLACEMENT, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("original.metatorio");
            let candidate = dir.path().join("candidate.tmp");
            fs::write(&target, "previous version").unwrap();
            fs::write(&candidate, "pending version").unwrap();
            let version = identity(&File::open(&candidate).unwrap()).unwrap();
            let mut checked = Replacement::reserve(guard(&target).unwrap(), &target).unwrap();
            let backup = checked.backup.to_path_buf();
            checked.backup.disable_cleanup(true);
            if moved {
                fs::rename(&target, &backup).unwrap();
            }
            let result = checked.failed(
                io::Error::from_raw_os_error(code as i32),
                &candidate,
                &version,
            );
            drop(checked);
            if moved {
                let message = result.to_string();
                assert!(
                    message.contains("备份") && message.contains("暂存工程"),
                    "{message}"
                );
                assert_eq!(fs::read_to_string(&backup).unwrap(), "previous version");
                assert_eq!(fs::read_to_string(&candidate).unwrap(), "pending version");
                assert!(!target.exists());
            } else {
                assert_eq!(result.raw_os_error(), Some(code as i32));
                assert_eq!(fs::read_to_string(&target).unwrap(), "previous version");
                assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
            }
        }
    }
}
