use super::*;

/// 解析单个 `{category}-locale.json`（游戏导出格式，见 metatorio-egui 的
/// `LOCALE_CATEGORIES`）：顶层是 `{"names": {name: label}, "descriptions": …}`。
/// 容忍顶层直接就是 `{name: label}` 的扁平形式。产出 `"{category}/{name}" → label`。
pub(crate) fn parse_locale_category(raw: &[u8], category: &str) -> HashMap<String, String> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return HashMap::new();
    };
    let names = value.get("names").unwrap_or(&value);
    let Some(object) = names.as_object() else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for (name, label) in object {
        if let Some(label) = label.as_str() {
            map.entry(format!("{category}/{name}"))
                .or_insert_with(|| label.to_string());
        }
    }
    map
}

/// 解析合并格式的 locale.json（本应用缓存：顶层即 `"{category}/{name}" → label`）。
pub(super) fn parse_flat_locale_map(raw: &[u8]) -> Option<HashMap<String, String>> {
    let serde_json::Value::Object(object) = serde_json::from_slice(raw).ok()? else {
        return None;
    };
    Some(
        object
            .into_iter()
            .filter_map(|(key, label)| match label {
                serde_json::Value::String(text) => Some((key, text)),
                _ => None,
            })
            .collect(),
    )
}

/// 扫描目录合并翻译：逐类读取 `*-locale.json`（游戏导出格式），也接受
/// 单独的 `locale.json`（本应用已合并的缓存格式）。
pub(crate) fn collect_locale_map(dir: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        if file_name == "locale.json" {
            let merged = parse_flat_locale_map(&raw).unwrap_or_default();
            for (key, label) in merged {
                map.entry(key).or_insert(label);
            }
        } else if let Some(category) = file_name.strip_suffix("-locale.json") {
            let category_map = parse_locale_category(&raw, category);
            for (key, label) in category_map {
                map.entry(key).or_insert(label);
            }
        }
    }
    map
}

// ── Game export (executable) ──────────────────────────────────────

pub(super) fn game_export_dir(host: &Arc<dyn FactorioHost>) -> Result<tempfile::TempDir, String> {
    let dir = host.app_data_dir().join("game-export");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    // One directory for both invocations. Never mix another load's data
    // with this one's locale, version and mod list, even on a failed export.
    tempfile::Builder::new()
        .prefix("export-")
        .tempdir_in(dir)
        .map_err(|error| error.to_string())
}

pub(crate) fn run_game(
    exe: &Path,
    config: &Path,
    args: &[&str],
    extra: &[String],
) -> Result<(), String> {
    let mut command = std::process::Command::new(exe);
    command.args(args).arg("--config").arg(config);
    if !extra.is_empty() {
        command.args(extra);
    }
    let status = command
        .status()
        .map_err(|error| format!("启动游戏失败: {error}"))?;
    if !status.success() {
        return Err("游戏导出命令失败".to_string());
    }
    Ok(())
}

/// 跑游戏导出并读回产物（纯 IO + 子进程，**不碰 runtime / registry 锁**）。
///
/// 返回 `(name, source, dump 原始字节, locale 字节, 图标源目录)`；图标源为
/// `None` 表示本次没导出贴图（无头/无图形环境），上下文照常可用、只是没图标。
/// 一次游戏导出的产物：dump 字节、翻译、图标来源，以及**要记进上下文元数据**的
/// 游戏版本与启用 mod（路径不进元数据）。
pub(crate) struct GameExport {
    pub(super) name: String,
    pub(super) game_version: Option<String>,
    pub(super) mods: Vec<ModEntry>,
    pub(super) raw: Vec<u8>,
    pub(super) locale_raw: Option<Vec<u8>>,
    pub(super) icon: IconSource,
}

/// 从可执行文件路径推断游戏的 **data 目录**（`read-data` 要指向它本身，
/// 与 Factorio 默认的 `__PATH__executable__/../../data` 一致）。
///
/// 覆盖常见布局：`<root>/bin/x64/factorio(.exe)`、`<root>/bin/factorio`、
/// `<root>/factorio`。找不到 `data/` 目录时返回 `None`（不写 `read-data`，
/// 让游戏按自己的默认逻辑找数据）。
pub(crate) fn factorio_data_dir(exe: &Path) -> Option<PathBuf> {
    let mut dir = exe.parent()?;
    if dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("x64"))
    {
        dir = dir.parent()?;
    }
    if dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
    {
        dir = dir.parent()?;
    }
    let data = dir.join("data");
    data.is_dir().then_some(data)
}

pub(crate) fn export_game_context(
    host: &Arc<dyn FactorioHost>,
    executable_path: &str,
    mod_dir: Option<&str>,
) -> Result<GameExport, String> {
    let exe = PathBuf::from(executable_path);
    if !exe.is_file() {
        return Err(format!("游戏可执行文件不存在: {executable_path}"));
    }
    let staging = game_export_dir(host)?;
    let export = staging.path();
    let config = export.join("config.ini");
    // `read-data` 指向游戏的 data 目录本身（与 Factorio 默认的
    // `__PATH__executable__/../../data` 一致）；否则游戏会去默认路径
    // （Linux 下常见 `/usr/share/factorio`）找数据包而失败。找不到就省略。
    let mut config_text = format!("[path]\nwrite-data={}\n", export.to_string_lossy());
    if let Some(data) = factorio_data_dir(&exe) {
        config_text.push_str(&format!("read-data={}\n", data.to_string_lossy()));
    }
    config_text.push_str("[general]\nlocale=zh-CN\n");
    std::fs::write(&config, config_text).map_err(|error| error.to_string())?;

    // mod 目录：**用户不给就表示不加载 mod**（我们给游戏写了自己的 `config.ini`，游戏不会
    // 去它的用户数据目录找 mod，只会读原版 + DLC 内容）——所以这里**不推导、不猜**
    // `<游戏>/mods`。给了就显式传给游戏，保证「dump 里加载的 mod」与「我们解析图标、记
    // 元数据用的目录」是同一个。
    let mod_dir: Option<PathBuf> = mod_dir.map(PathBuf::from);
    if let Some(dir) = &mod_dir {
        eprintln!("本次导出使用 mod 目录：{}", dir.display());
    }
    let extra: Vec<String> = match &mod_dir {
        Some(dir) => vec![
            "--mod-directory".to_string(),
            dir.to_string_lossy().to_string(),
        ],
        None => Vec::new(),
    };

    run_game(&exe, &config, &["--dump-data"], &extra)?;
    run_game(&exe, &config, &["--dump-prototype-locale"], &extra)?;
    // **不再调用 `--dump-icon-sprites`**：Steam 版那一步会弹「是否启动游戏」的确认，
    // 自动流程会被打断。图标改为在注册阶段用 dump 里的 IconData 自己渲染
    // （见 `render_icons_into` / `metatorio-icons`）。
    // 图标是 best-effort：渲染失败照常注册上下文，只是没有图标。

    let script_output = export.join("script-output");
    let dump_path = script_output.join("data-raw-dump.json");
    if !dump_path.exists() {
        return Err(format!(
            "未找到导出数据: {}（请确认游戏已正确执行导出）",
            dump_path.display()
        ));
    }
    let raw = std::fs::read(&dump_path).map_err(|error| error.to_string())?;
    let name = mod_dir
        .as_ref()
        .and_then(|dir| dir.file_name())
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| "vanilla".to_string());
    // 元数据只记「游戏版本 + 导出时启用的 mod（名字 + 版本）」：**路径不记**
    // ——它只在导出这一刻有用（图标当场就渲染好了），存下来换机器/换目录只会误导。
    let game_version = game_version_of(&exe);
    let mods = enabled_mods(mod_dir.as_deref());
    // 图标来源：从可执行文件路径推出游戏根目录（`<游戏>/bin/x64/factorio.exe` →
    // `<游戏>`，里面找 `data/base`），mod 目录用上面定下来的那个。
    // 推不出游戏根目录就老实说「这个上下文没有图标」。
    let icon = match metatorio_icons::sources::game_root_from_exe(&exe) {
        Some(game_root) => IconSource::Render {
            game_root,
            mod_dir: mod_dir.clone(),
        },
        None => {
            eprintln!("无法从 {} 推断游戏根目录，本次不渲染图标", exe.display());
            IconSource::None
        }
    };
    // 翻译：`--dump-prototype-locale` 在 script-output 下写出多个
    // `{category}-locale.json`（item/recipe/entity/…），逐类合并。
    let locale_raw = {
        let map = collect_locale_map(&script_output);
        if map.is_empty() {
            None
        } else {
            serde_json::to_vec(&map).ok()
        }
    };
    Ok(GameExport {
        name,
        game_version,
        mods,
        raw,
        locale_raw,
        icon,
    })
}

/// 跑一次 `factorio --version` 拿版本号（`Version: 2.1.17 (build …)` 的第一行）。
///
/// 拿不到就返回 `None`——**不猜**（不写进上下文，UI 显示「版本未知」）。
pub(crate) fn game_version_of(exe: &Path) -> Option<String> {
    let output = std::process::Command::new(exe)
        .arg("--version")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?.trim();
    let version = line
        .strip_prefix("Version:")
        .map(str::trim)
        .and_then(|rest| rest.split_whitespace().next())?;
    (!version.is_empty()).then(|| version.to_string())
}

/// 导出时**启用**的 mod（名字 + 版本，不含 `base`）。
///
/// 启用名单读 `<mod 目录>/mod-list.json`；版本取**游戏实际会加载的那份文件**的版本
/// （`loaded_mods` 已经按 Factorio 的约定挑过：目录名必须是 id 且 `info.json` 直接在里面、
/// zip 文件名必须带版本号、同名多版本取 mod-list 锁定的那个、否则取最新）。
/// `mod_dir = None` 表示**这次导出不加载 mod**（原版 + DLC）→ 空表，**不去猜** `<游戏>/mods`。
/// `mod-list.json` 读不到 → 也空表（不知道哪些启用，不猜）。
pub(crate) fn enabled_mods(mod_dir: Option<&Path>) -> Vec<ModEntry> {
    let Some(dir) = mod_dir else {
        return Vec::new();
    };
    let enabled: std::collections::HashSet<String> = metatorio_icons::read_mod_list(dir)
        .into_iter()
        .filter(|entry| entry.enabled)
        .map(|entry| entry.name)
        .collect();
    if enabled.is_empty() {
        return Vec::new();
    }
    let Ok(mods) = metatorio_icons::loaded_mods(dir) else {
        return Vec::new();
    };
    mods.into_iter()
        .filter(|file| file.name != "base" && enabled.contains(&file.name))
        .map(|file| ModEntry {
            version: file.version.unwrap_or_default(),
            name: file.name,
        })
        .collect()
}
