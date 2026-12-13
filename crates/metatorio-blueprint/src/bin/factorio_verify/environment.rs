//! One private config, write-data tree and copy of the enabled mods per run.
//! Never pass the player's mod directory to a game process.
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(super) struct Environment {
    exe: PathBuf,
    pub dir: PathBuf,
}
impl Environment {
    pub fn new(exe: &Path, out: &Path, mods: Option<&Path>) -> Result<Self> {
        let exe = std::path::absolute(exe)?;
        let read_data = exe
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .ok_or("cannot locate game data relative to --factorio-exe")?
            .join("data");
        let dir = super::fresh_environment(out)?;
        let write_data = dir.join("write-data");
        fs::create_dir(&write_data)?;
        if let Some(source) = mods {
            copy_mods(source, &dir.join("mods"), &read_data)?;
        }
        fs::write(
            dir.join("config.ini"),
            format!(
                "[path]\nread-data={}\nwrite-data={}\n",
                read_data.display(),
                write_data.display()
            ),
        )?;
        println!("[Factorio] Working directory: {}", dir.display());
        Ok(Self { exe, dir })
    }
    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.exe);
        cmd.arg("--config")
            .arg(self.dir.join("config.ini"))
            .arg("--mod-directory")
            .arg(self.dir.join("mods"));
        cmd
    }
    pub fn dump(&self) -> Result<PathBuf> {
        let output = self.command().arg("--dump-data").output()?;
        let path = self.dir.join("write-data/script-output/data-raw-dump.json");
        if !output.status.success() || !path.is_file() {
            return Err(format!(
                "factorio --dump-data failed: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        println!("[Factorio] Prototype dump: {}", path.display());
        Ok(path)
    }
}

pub fn read_json(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(serde_json::from_str(text.trim_start_matches('\u{feff}'))?)
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(from)?;
    #[cfg(windows)]
    let link = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
    #[cfg(not(windows))]
    let link = meta.is_symlink();
    if link || (!meta.is_file() && !meta.is_dir()) {
        return Err(format!("cannot snapshot linked or special file {}", from.display()).into());
    }
    if meta.is_dir() {
        fs::create_dir(to)?;
        for child in fs::read_dir(from)? {
            let child = child?;
            copy_tree(&child.path(), &to.join(child.file_name()))?;
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

pub fn check_output(source: &Path, dest: &Path) -> Result<()> {
    let source = source.canonicalize()?;
    let existing = dest
        .ancestors()
        .find(|p| p.exists())
        .ok_or("cannot resolve --out-dir")?;
    if existing.canonicalize()?.starts_with(&source) {
        return Err("--out-dir must be outside the source mod directory".into());
    }
    Ok(())
}

fn copy_mods(source: &Path, dest: &Path, data: &Path) -> Result<()> {
    let list = read_json(&source.join("mod-list.json"))?;
    let mut missing = BTreeSet::new();
    for entry in list["mods"].as_array().ok_or("invalid mod-list.json")? {
        let name = entry["name"].as_str().ok_or("missing mod name")?;
        if name == "metatorio-verify" {
            return Err("source already contains metatorio-verify".into());
        }
        if entry["enabled"] == true && !data.join(name).join("info.json").is_file() {
            missing.insert(name.to_owned());
        }
    }
    fs::create_dir(dest)?;
    let enabled = missing.clone();
    for item in fs::read_dir(source)? {
        let item = item?;
        let file = item.file_name();
        let name = file.to_string_lossy();
        // Keep all installed versions of enabled mods. Factorio resolves
        // version pins, dependencies and game-version compatibility itself.
        let stem = name.strip_suffix(".zip").unwrap_or(&name);
        let id = stem
            .rsplit_once('_')
            .filter(|(_, suffix)| {
                suffix.split('.').count() == 3
                    && suffix.split('.').all(|p| p.parse::<u32>().is_ok())
            })
            .map_or(stem, |(id, _)| id);
        if !enabled.contains(id)
            || (!name.ends_with(".zip") && !item.path().join("info.json").is_file())
        {
            continue;
        }
        copy_tree(&item.path(), &dest.join(&file))?;
        missing.remove(id);
    }
    if !missing.is_empty() {
        return Err(format!(
            "enabled mods missing from {}: {missing:?}",
            source.display()
        )
        .into());
    }
    fs::write(
        dest.join("mod-list.json"),
        serde_json::to_vec_pretty(&list)?,
    )?;
    let settings = source.join("mod-settings.dat");
    if settings.try_exists()? {
        copy_tree(&settings, &dest.join("mod-settings.dat"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_excludes_disabled_mods_and_preserves_settings_and_versions() {
        let root = super::super::fresh_environment(&std::env::temp_dir()).unwrap();
        let src = root.join("source");
        let dest = root.join("snapshot");
        fs::create_dir_all(src.join("abc")).unwrap();
        fs::write(src.join("abc/info.json"), "{}").unwrap();
        for file in [
            "abc_1.0.0.zip",
            "abc_1.0.3.zip",
            "abc_old_1.0.0.zip",
            "mod-settings.dat",
        ] {
            fs::write(src.join(file), file).unwrap();
        }
        fs::write(
            src.join("mod-list.json"),
            r#"{"mods":[{"name":"abc","enabled":true},{"name":"abc_old","enabled":false}]}"#,
        )
        .unwrap();
        copy_mods(&src, &dest, &root).unwrap();
        assert!(dest.join("abc/info.json").exists());
        assert!(dest.join("abc_1.0.0.zip").exists());
        assert!(dest.join("abc_1.0.3.zip").exists());
        assert!(!dest.join("abc_old_1.0.0.zip").exists());
        fs::write(dest.join("mod-settings.dat"), "changed").unwrap();
        assert_eq!(
            fs::read_to_string(src.join("mod-settings.dat")).unwrap(),
            "mod-settings.dat"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
