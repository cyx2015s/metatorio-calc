//! Run a separate Windows process after the last content and identity checks.
//! No sleeps, live project paths or guesses about the serialization duration.
use super::*;
use std::{fs::File, io, process::Command};

const CHILD: &str = "METATORIO_PROJECT_IO_WRITER_TEST";
static INTERLEAVE: Mutex<Option<(PathBuf, &'static str)>> = Mutex::new(None);

pub(crate) fn before_windows_replace(target: &Path) {
    let job = INTERLEAVE
        .lock()
        .unwrap()
        .take_if(|(path, _)| path == target);
    let Some((path, kind)) = job else {
        return;
    };
    let module = module_path!().split_once("::").unwrap().1;
    let output = Command::new(std::env::current_exe().unwrap())
        .current_dir(path.parent().unwrap())
        .env(CHILD, kind)
        .args([
            "--exact",
            &format!("{module}::windows_file_races"),
            "--nocapture",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("writer finished"),
        "{stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn child(mode: &str) {
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    use windows_sys::w;
    // All input and output names belong to the parent's fresh tempdir.
    assert!(
        std::env::current_dir()
            .unwrap()
            .canonicalize()
            .unwrap()
            .starts_with(std::env::temp_dir().canonicalize().unwrap())
    );
    let outside = fs::read("incoming.metatorio").unwrap();
    match mode {
        "write" => {
            let error = fs::write("project.metatorio", outside).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(32));
        }
        "replace" => {
            // SAFETY: The names are static, NUL-terminated UTF-16 strings.
            let result = unsafe {
                ReplaceFileW(
                    w!("project.metatorio"),
                    w!("incoming.metatorio"),
                    w!("previous.metatorio"),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                )
            };
            assert_ne!(result, 0, "{}", io::Error::last_os_error());
        }
        "recreate" => {
            fs::rename("project.metatorio", "previous.metatorio").unwrap();
            fs::write("project.metatorio", outside).unwrap();
        }
        _ => panic!("unknown external operation"),
    }
    println!("writer finished");
}

#[tokio::test]
async fn windows_file_races() {
    if let Ok(mode) = std::env::var(CHILD) {
        return child(&mode);
    }
    let _ = metatorio_workspace::files::BEFORE_REPLACE.set(before_windows_replace);
    for (operation, another_destination) in [
        ("write", false),
        ("replace", false),
        ("recreate", false),
        ("replace", true),
    ] {
        let (host, file, project) = fixture();
        let path = file.dir.path().join("project.metatorio");
        let base = if another_destination {
            file.dir.path().join("source.metatorio")
        } else {
            path.clone()
        };
        persist_project(&host, project, save_as(&base))
            .await
            .unwrap();
        let binding = project_save_path(&file.state, project).unwrap();
        if another_destination {
            fs::copy(&base, &path).unwrap();
        }
        let original = fs::read_to_string(&path).unwrap();
        let outside = original.replacen("original", "external", 1);
        assert_ne!(original, outside);
        assert_eq!(original.len(), outside.len());
        fs::write(file.dir.path().join("incoming.metatorio"), &outside).unwrap();
        rename(&file.state, project, "my edits");
        let request = if another_destination {
            ApplicationAction::SaveProjectAs {
                project,
                path: path.to_str().unwrap().to_owned(),
            }
        } else {
            ApplicationAction::CloseProject {
                project,
                decision: CloseDecision::Save,
            }
        };
        *INTERLEAVE.lock().unwrap() = Some((path.clone(), operation));
        let outcome = dispatch(&host, AppMessage::Application(request)).await;
        assert!(INTERLEAVE.lock().unwrap().is_none());
        let backups: Vec<_> = fs::read_dir(file.dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "bak"))
            .collect();
        assert_eq!(disk_name(&path), "my edits");
        if operation == "write" {
            outcome.unwrap();
            assert!(project_save_path(&file.state, project).is_none());
            assert!(backups.is_empty());
            assert!(file.errors.lock().unwrap().is_empty());
            continue;
        }
        let [backup] = backups.as_slice() else {
            panic!("unexpected backups {backups:?}");
        };
        assert_eq!(fs::read_to_string(backup).unwrap(), outside);
        assert_eq!(
            fs::read_to_string(file.dir.path().join("previous.metatorio")).unwrap(),
            original
        );
        assert_eq!(
            project_save_path(&file.state, project).as_deref(),
            Some(binding.as_str())
        );
        assert!(dirty(&file.state, project));
        let errors = file.errors.lock().unwrap().clone();
        // Explicit Save As returns its diagnostic to the caller. The
        // close command reports it to the host and keeps the project open.
        let error = if another_destination {
            assert!(errors.is_empty());
            outcome.unwrap_err().message
        } else {
            outcome.unwrap();
            assert_eq!(errors.len(), 1);
            errors[0].to_string()
        };
        assert!(
            error.contains("文件替换冲突")
                && error.contains(backup.file_name().unwrap().to_str().unwrap()),
            "{error}"
        );
        if another_destination {
            assert_eq!(disk_name(&base), "original");
            persist_project(&host, project, SaveTo::Automatic)
                .await
                .unwrap();
            assert_eq!(disk_name(&base), "my edits");
        } else {
            assert!(
                persist_project(&host, project, SaveTo::Automatic)
                    .await
                    .is_err()
            );
        }
        let copy = file.dir.path().join("recovered.metatorio");
        persist_project(&host, project, save_as(&copy))
            .await
            .unwrap();
        assert_eq!(disk_name(&copy), "my edits");
        assert_eq!(fs::read_to_string(backup).unwrap(), outside);
    }
}

#[tokio::test]
async fn windows_sharing_conflicts_leave_the_old_file_bound_and_retryable() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let (host, file, project) = fixture();
    let path = file.dir.path().join("正在使用的工程.metatorio");
    persist_project(&host, project, save_as(&path))
        .await
        .unwrap();
    let binding = project_save_path(&file.state, project).unwrap();
    for write in [true, false] {
        // A writer prevents the guard. A reader denying DELETE allows the
        // guard but makes ReplaceFileW itself report a sharing violation.
        let handle = File::options()
            .read(true)
            .write(write)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .unwrap();
        file.metadata.lock().unwrap().clear();
        let error = persist_project(&host, project, SaveTo::BeforeClose)
            .await
            .unwrap_err();
        assert!(
            error.contains("其他程序") && error.contains("另存"),
            "{error}"
        );
        assert_eq!(
            project_save_path(&file.state, project).as_deref(),
            Some(binding.as_str())
        );
        assert!(dirty(&file.state, project));
        assert_eq!(*file.metadata.lock().unwrap(), [true]);
        assert_eq!(disk_name(&path), "original");
        assert_eq!(fs::read_dir(file.dir.path()).unwrap().count(), 1);
        drop(handle);
        persist_project(&host, project, SaveTo::Current)
            .await
            .unwrap();
        assert!(!dirty(&file.state, project));
        assert_eq!(fs::read_dir(file.dir.path()).unwrap().count(), 1);
    }
}
