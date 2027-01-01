use super::*;

/// 图标来源。
///
/// **不再调用游戏的 `--dump-icon-sprites`**：Steam 版启动时要用户确认，自动导出会被
/// 打断；图标改为在**本进程内**用 dump 里的 `IconData` 定义自己渲染
/// （[`metatorio_icons`]），渲染结果与官方导出的差异由 `examples/compare.rs` 量化。
pub(crate) enum IconSource {
    None,
    /// 外部已经准备好的图标目录 → 拷贝（例如用户自己用游戏导出的贴图目录）。
    Copy(PathBuf),
    /// **自己渲染**：给游戏数据目录（`<游戏>`，内部再找 `data/*`）与可选 mod 目录。
    Render {
        game_root: PathBuf,
        mod_dir: Option<PathBuf>,
    },
}

/// 图标缓存布局版本：口径变化时 +1，让旧缓存重新渲染（见 `register_context_files`）。
/// 1 → 2：从「按原型 `type` 建目录」改成「按归类建目录」（`item/`、`entity/`、
/// `space-location/`），否则物品子类型与实体的图标前端全都取不到。
/// 3：补齐地格图标，重建历史缺图缓存。
pub(crate) const ICON_LAYOUT_VERSION: u32 = 3;

/// 图标缓存目录里的布局版本标记（`.layout`）。
pub(crate) fn read_layout_marker(icon_root: &Path) -> Option<u32> {
    std::fs::read_to_string(icon_root.join(".layout"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub(crate) fn write_layout_marker(icon_root: &Path) -> Result<(), String> {
    std::fs::write(
        icon_root.join(".layout"),
        format!("{ICON_LAYOUT_VERSION}\n"),
    )
    .map_err(|error| format!("写布局标记失败: {error}"))
}

/// Parse once on a blocking worker. Cache and renderer both use this exact
/// store; an invalid file cannot publish a manifest or replace the default.
pub(super) fn register_context_files(
    state: &FactorioEditor,
    name: String,
    game_version: Option<String>,
    mods: Vec<ModEntry>,
    raw: &[u8],
    locale_raw: Option<&[u8]>,
    icon: &IconSource,
) -> Result<(ContextInfo, bool), String> {
    let source = metatorio_data::dump::Source::new(raw);
    let id = source.id().to_owned();
    let job = cache::Registration::begin(state, id.clone())?;
    let passes = state.catalog_passes();
    let metatorio_extensions::profiles::Parsed {
        dump,
        store,
        profile,
    } = source.parse_with(|b| passes.attach(b))?;
    let meta = ContextMeta {
        id,
        name,
        game_version,
        mods,
        created_at: now_secs(),
        profile: profile.map(ProfileSummary::from),
    };
    let stage = job.prepare(&meta, raw, locale_raw, icon, |dest| {
        let IconSource::Render { game_root, mod_dir } = icon else { return Ok(false) };
        let (report, utility) = render_store_icons(
            &dump, &store, dest, game_root, mod_dir.as_deref(),
        )?;
        eprintln!(
            "图标渲染完成，生成 {} 张原型图标、{} 张界面图标，缺文件 {}、解码失败 {}、推导失败 {}、形态不支持 {}",
            report.written, utility.written, report.missing_source + utility.missing_source,
            report.decode_failed + utility.decode_failed, report.derived_missing, utility.unsupported,
        );
        for sample in report.samples.iter().chain(&utility.samples) {
            eprintln!("图标未生成: {sample}");
        }
        Ok(report.written + utility.written > 0)
    })?;
    let refreshed = stage.refresh;
    drop(dump);
    job.publish(state, &meta, raw, icon, stage)?;
    let info = job.install(state, store, meta.profile.is_none())?;
    Ok((info, refreshed))
}

#[cfg(test)]
pub(super) fn render_icons_into(
    raw: &[u8],
    icon_root: &Path,
    game_root: &Path,
    mod_dir: Option<&Path>,
) -> Result<
    (
        metatorio_icons::RenderReport,
        metatorio_icons::UtilityReport,
    ),
    String,
> {
    let source = metatorio_extensions::profiles::parse(raw)?;
    render_store_icons(&source.dump, &source.store, icon_root, game_root, mod_dir)
}

pub(super) fn render_store_icons(
    dump: &serde_json::Value,
    store: &PrototypeStore,
    icon_root: &Path,
    game_root: &Path,
    mod_dir: Option<&Path>,
) -> Result<
    (
        metatorio_icons::RenderReport,
        metatorio_icons::UtilityReport,
    ),
    String,
> {
    let sources = metatorio_icons::IconSources::from_game_root(game_root, mod_dir)?;
    let icons = metatorio_icons::render_all_icons(
        store,
        &sources,
        icon_root,
        metatorio_icons::RenderOptions::default(),
    )?;
    // 非原型图标：`utility-sprites` 里的 GUI 素材（空槽背景、燃料图标 …）。
    let parsed = metatorio_icons::parse_utility_sprites(dump);
    let utility = metatorio_icons::render_utility_icons(
        &sources,
        &parsed.sprites,
        parsed.skipped.len(),
        icon_root,
    )?;
    // 缺素材/解码失败是可恢复的：保留已经生成的图标，下次重新导入时重试。
    // 无定义和不支持的 GUI 形态不参与此标记，避免永久不支持的原型反复重建。
    let incomplete = icon_root.join(".incomplete");
    if icons.missing_source
        + icons.decode_failed
        + icons.derived_missing
        + utility.missing_source
        + utility.decode_failed
        > 0
    {
        std::fs::create_dir_all(icon_root).map_err(|error| error.to_string())?;
        std::fs::write(&incomplete, b"retry\n").map_err(|error| error.to_string())?;
    } else if incomplete.exists() {
        std::fs::remove_file(&incomplete).map_err(|error| error.to_string())?;
    }
    // 记下布局版本：下次布局口径变了就能认出这份缓存是旧的（见 `register_context_files`）。
    if icons.written > 0 || utility.written > 0 {
        write_layout_marker(icon_root)?;
    }
    Ok((icons, utility))
}

pub(super) fn catalog(
    contexts: &Mutex<ContextRegistry>,
    id: &str,
) -> Option<metatorio_games::Assets> {
    let root = {
        let registry = contexts.lock().ok()?;
        registry.meta.get(id)?;
        registry.icon_root(id)
    };
    Some(metatorio_games::Assets::new(move |key| {
        Ok(png(&root, &key.kind, &key.id))
    }))
}

fn png(cache_root: &Path, ty: &str, name: &str) -> Option<Vec<u8>> {
    if !metatorio_icons::valid_icon_key(ty) || !metatorio_icons::valid_icon_key(name) {
        return None;
    }
    if !cache::regular(cache_root, true) {
        return None;
    }
    let candidates: Vec<String> = if ty == "quality" {
        // 品质图标只有 quality/ 目录；回退到 item/entity 会显示错误的物品图标。
        vec![format!("quality/{name}.png")]
    } else if ty == "planet" {
        // Factorio 的 --dump-icon-sprites 把星球图标导出到 space-location/
        // 目录（星球原型属于 space-location 类型），而不是 planet/。
        vec![
            format!("space-location/{name}.png"),
            format!("planet/{name}.png"),
            format!("item/{name}.png"),
            format!("entity/{name}.png"),
        ]
    } else {
        vec![
            format!("{ty}/{name}.png"),
            format!("item/{name}.png"),
            format!("entity/{name}.png"),
        ]
    };
    for candidate in candidates {
        let path = cache_root.join(candidate);
        if path.parent().is_some_and(|p| cache::regular(p, true))
            && cache::regular(&path, false)
            && let Ok(bytes) = std::fs::read(path)
        {
            return Some(bytes);
        }
    }
    None
}
