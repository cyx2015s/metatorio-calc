use super::*;

#[cfg(any(feature = "mcp", test))]
pub(super) fn catalog_label_map<'a>(
    entries: impl IntoIterator<Item = &'a IndexEntry>,
) -> HashMap<(&'a str, &'a str), &'a str> {
    entries
        .into_iter()
        .map(|entry| {
            (
                (entry.kind.as_str(), entry.name.as_str()),
                entry.localized_name.as_str(),
            )
        })
        .collect()
}

#[cfg(any(feature = "mcp", test))]
pub(super) fn normalized_catalog_label(
    value: &str,
    labels: &HashMap<(&str, &str), &str>,
) -> String {
    normalize_for_match(&rich_text::plain_text_with(value, |kind, name| {
        let kind = if kind == "space-location" {
            "planet"
        } else {
            kind
        };
        labels
            .get(&(kind, name))
            .filter(|label| !label.is_empty())
            .map(|label| rich_text::plain_text(label))
    }))
}

/// typo 桶的 kind 优先级：口述一个名字时最可能指的是**物品/插件**，其次是流体，
/// 再是配方，最后才是机器/科技/星球这类概念。
///
/// 只用于给错拼候选排序：同一个名字跨多个原型组时，让 `typo_suggestion` 落在最
/// 可能的那个组上（否则可能给出 `kind: technology` 这种突兀的默认），调用方仍可
/// 用 `kind` 参数或从 `typo` 列表里自选。
#[cfg(any(feature = "mcp", test))]
pub(crate) fn typo_kind_rank(kind: &str) -> u8 {
    match kind {
        "item" | "module" => 0,
        "fluid" => 1,
        "recipe" => 2,
        _ => 3,
    }
}

/// 打字错误的编辑距离（OSA：相邻字符换位算 1 步——这是最常见的手误，
/// 纯 Levenshtein 会把它算成 2，从而漏掉 `chemcial` 这类错拼）。
#[cfg(any(feature = "mcp", test))]
pub(crate) fn typo_distance(left: &[char], right: &[char]) -> usize {
    if left.is_empty() {
        return right.len();
    }
    if right.is_empty() {
        return left.len();
    }
    let mut prev2 = vec![0usize; right.len() + 1];
    let mut prev: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0usize; right.len() + 1];
    for i in 1..=left.len() {
        current[0] = i;
        for j in 1..=right.len() {
            let cost = usize::from(left[i - 1] != right[j - 1]);
            let mut best = (prev[j] + 1)
                .min(current[j - 1] + 1)
                .min(prev[j - 1] + cost);
            if i > 1 && j > 1 && left[i - 1] == right[j - 2] && left[i - 2] == right[j - 1] {
                best = best.min(prev2[j - 2] + 1);
            }
            current[j] = best;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut current);
    }
    prev[right.len()]
}

/// 一次名字查询的结果：精确命中 + 截断到 `limit` 的模糊命中 + 打字错误候选。
///
/// `partial_matched` 是模糊命中的**总数**（截断前），因此
/// `partial_matched > partial.len()` 即表示结果被截断。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct ResolvedQuery {
    pub exact: Vec<ResolvedName>,
    pub partial: Vec<ResolvedName>,
    pub partial_matched: usize,
    /// 打字错误候选（**仅在精确与模糊都为空时才计算**）：按编辑距离升序，
    /// 每条带 `distance`。
    pub typo: Vec<ResolvedName>,
    /// typo 命中的总数（截断前）。
    pub typo_matched: usize,
    /// 最佳（最小）编辑距离；没有 typo 命中时为 `None`。
    pub typo_best_distance: Option<usize>,
    /// 最佳距离上有多少**不同名字**。`1` = 名字唯一——即使同名跨 item/recipe
    /// 等多个原型组也不算歧义（与 `exact` 桶的约定一致：名字是确定的，kind 由
    /// 调用方按上下文选）；`> 1` = 有几个同样接近的名字，必须人工确认。
    pub typo_best_name_count: usize,
    /// 「高置信度结果」：**仅当最佳距离上只有一个不同名字时**给出该候选，否则 `None`。
    ///
    /// 这是刻意的：错拼命中一旦被当成确定答案，就会把错误原型名写进计划
    /// （校验能过、计划是错的），所以平局时宁可交回 `None` 让调用方问人。
    pub typo_suggestion: Option<ResolvedName>,
}

/// 解析一个「名字查询」：既接受原型 id（`iron-gear-wheel`），也接受玩家口述的
/// 本地化名（`铁齿轮`）。
///
/// - **精确命中**：归一化（小写 + 去掉 `-`/`_`/空白）后与原型名或本地化名完全
///   相同——`processing unit` / `processing_unit` / `PROCESSING-UNIT` 都等于
///   `processing-unit`。同一个名字在不同原型组里可能是多条（`speed-module`
///   同时是 item/recipe/technology），因此返回全部、不去重；
/// - **模糊命中**：按「本地化名前缀 → 原型名前缀 → 本地化名子串 → 原型名子串」
///   排序后取前 `limit` 条，用 `matched_by` 标注命中方式——口述名往往只记得
///   一半（「铁板」可能同时是 `铁板`/`铁棒`/`铁板条`）；
/// - **打字错误**：精确与模糊都为空时，才按编辑距离找近似候选（阈值随查询长度
///   收紧），并给出 `typo_best_distance` / `typo_margin` 作为置信证据。
///
/// 抽成纯函数是为了可单测：MCP 工具只负责取索引与序列化。求解结果里的 id 换成
/// 中文名（向群里汇报）与「口述名 → id」共用这一套匹配口径。
///
/// 打字错误的置信规则：只有「最佳编辑距离上只有一个候选」时才给
/// [`ResolvedQuery::typo_suggestion`]；平局时它是 `None`（宁可让人确认，也不能
/// 猜一个原型名——错误的名字能通过校验，却会让计划悄悄跑偏）。
#[cfg(any(feature = "mcp", test))]
pub(crate) fn resolve_index_entry(
    entries: &[IndexEntry],
    query: &str,
    limit: usize,
) -> ResolvedQuery {
    name_resolver(entries.iter(), limit)(query)
}

/// Build the rich-text lookup once per filtered batch, independent of the query count.
#[cfg(any(feature = "mcp", test))]
pub(crate) fn name_resolver<'a>(
    entries: impl Iterator<Item = &'a IndexEntry> + Clone + 'a,
    limit: usize,
) -> impl Fn(&str) -> ResolvedQuery + 'a {
    let labels = catalog_label_map(entries.clone());
    move |query| resolve_name(entries.clone(), &labels, query, limit)
}

#[cfg(any(feature = "mcp", test))]
pub(super) fn resolve_name<'a>(
    entries: impl Iterator<Item = &'a IndexEntry> + Clone,
    labels: &HashMap<(&str, &str), &str>,
    query: &str,
    limit: usize,
) -> ResolvedQuery {
    let needle = normalize_for_match(query);
    if needle.is_empty() {
        return ResolvedQuery::default();
    }
    let needle_chars: Vec<char> = needle.chars().collect();
    let resolved =
        |entry: &IndexEntry, matched_by: &'static str, distance: Option<usize>| ResolvedName {
            kind: entry.kind.clone(),
            name: entry.name.clone(),
            localized_name: entry.localized_name.clone(),
            group: entry.group.clone(),
            matched_by,
            distance,
        };

    let mut exact = Vec::new();
    // (排序键, 本地化名长度, 名字)——后两者只为让结果稳定、可读。
    let mut partial: Vec<(u8, usize, ResolvedName)> = Vec::new();
    for entry in entries.clone() {
        let name = normalize_for_match(&entry.name);
        let localized = normalized_catalog_label(&entry.localized_name, labels);
        if name == needle {
            exact.push(resolved(entry, "name-exact", None));
            continue;
        }
        if !localized.is_empty() && localized == needle {
            exact.push(resolved(entry, "localized-exact", None));
            continue;
        }
        let (rank, matched_by) = if !localized.is_empty() && localized.starts_with(&needle) {
            (0, "localized-prefix")
        } else if name.starts_with(&needle) {
            (1, "name-prefix")
        } else if !localized.is_empty() && localized.contains(&needle) {
            (2, "localized-contains")
        } else if name.contains(&needle) {
            (3, "name-contains")
        } else if normalize_for_match(&entry.localized_name).contains(&needle) {
            (2, "localized-contains") // Embedded prototype IDs remain searchable aliases.
        } else {
            continue;
        };
        partial.push((
            rank,
            localized.chars().count(),
            resolved(entry, matched_by, None),
        ));
    }
    partial.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then(left.1.cmp(&right.1))
            .then(left.2.name.cmp(&right.2.name))
    });
    let partial_matched = partial.len();
    let partial: Vec<ResolvedName> = partial
        .into_iter()
        .take(limit)
        .map(|(_, _, resolved)| resolved)
        .collect();

    // 打字错误只在「什么都没有」时才算：正常查询不会被近似结果干扰，扫描成本也
    // 只在真正可能用到时付出（外加长度预筛，避免对两万条原型逐个算距离）。
    // 排序键 = (编辑距离, kind 优先级, 本地化名长度) + 命中。
    let mut typo: Vec<((usize, u8, usize), ResolvedName)> = Vec::new();
    if exact.is_empty() && partial_matched == 0 {
        // 长度门槛按**字符**算，并且对非 ASCII（中日韩）放宽一格：`铁板` 只有两个
        // 字，却是一个完整的词，打错一个字（`铁版`）就该给候选。原来「3 个字符起」
        // 是拉丁中心口径——中文名永远拿不到错拼候选。
        let non_ascii = needle_chars.iter().any(|character| !character.is_ascii());
        let max_distance = match needle_chars.len() {
            0..=1 => 0, // 太短：任何两个名字都「差不多」，没有意义
            2 if non_ascii => 1,
            2 => 0, // ASCII 两个字母同样太短（`zz` 不该匹配一堆东西）
            3..=4 => 1,
            _ => 2,
        };
        if max_distance > 0 {
            for entry in entries {
                let name = normalize_for_match(&entry.name);
                let localized = normalized_catalog_label(&entry.localized_name, labels);
                let mut best: Option<usize> = None;
                for candidate in [&name, &localized] {
                    // **按字符**比较长度，不能拿 `str::len()`（UTF-8 字节数）去比
                    // 字符数：`铁齿轮` 是 9 字节 / 3 字符，旧写法算出差距 6 > 阈值，
                    // 于是所有中文名在这里就被预筛掉了——错拼匹配对中文完全失效。
                    let chars = candidate.chars().count();
                    if candidate.is_empty() || chars.abs_diff(needle_chars.len()) > max_distance {
                        continue;
                    }
                    let chars: Vec<char> = candidate.chars().collect();
                    let distance = typo_distance(&needle_chars, &chars);
                    best = Some(best.map_or(distance, |current: usize| current.min(distance)));
                }
                if let Some(distance) = best
                    && distance <= max_distance
                {
                    typo.push((
                        (
                            distance,
                            typo_kind_rank(&entry.kind),
                            localized.chars().count(),
                        ),
                        resolved(entry, "typo", Some(distance)),
                    ));
                }
            }
            // 排序键 = (编辑距离, kind 优先级, 本地化名长度)，同键按名字稳定收尾。
            typo.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.name.cmp(&right.1.name)));
        }
    }
    let typo_matched = typo.len();
    let typo_best_distance = typo.first().map(|((distance, _, _), _)| *distance);
    // 并列判定按**名字**去重：同一个名字出现在多个原型组（item/recipe/…）不算歧义
    // ——名字是确定的，调用方只需再按上下文选一个 kind（与 `exact` 桶一致）。
    let typo_best_name_count = typo_best_distance.map_or(0, |best| {
        let mut names: Vec<&str> = typo
            .iter()
            .filter(|((distance, _, _), _)| *distance == best)
            .map(|(_, resolved)| resolved.name.as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        names.len()
    });
    // 名字唯一才给高置信度建议；多个同样接近的名字（processing-unit-2 与 -3）返回 None。
    let typo_suggestion = if typo_best_name_count == 1 {
        typo.first().map(|(_, resolved)| resolved.clone())
    } else {
        None
    };
    let typo: Vec<ResolvedName> = typo
        .into_iter()
        .take(limit)
        .map(|(_, resolved)| resolved)
        .collect();

    ResolvedQuery {
        exact,
        partial,
        partial_matched,
        typo,
        typo_matched,
        typo_best_distance,
        typo_best_name_count,
        typo_suggestion,
    }
}

/// 过滤目录索引条目：`kind` 精确匹配（大小写不敏感），`name_contains` 与
/// `name`/`localized_name` 做子串比较——**同样走 [`normalize_for_match`]**，
/// 因此 `processing unit` 也能筛出 `processing-unit`。归一化在这里做，调用方
/// 直接传原始输入。供 MCP 的 `list_prototypes` 工具与测试共用。
#[cfg(any(feature = "mcp", test))]
pub(crate) fn filter_index_entries<'a>(
    entries: &'a [IndexEntry],
    kind: Option<&str>,
    needle: Option<&str>,
) -> Vec<&'a IndexEntry> {
    if needle.is_some_and(|value| !value.trim().is_empty() && normalize_for_match(value).is_empty())
    {
        return Vec::new();
    }
    let kind = kind
        .map(|kind| kind.trim().to_lowercase())
        .filter(|kind| !kind.is_empty());
    let needle = needle
        .map(normalize_for_match)
        .filter(|needle| !needle.is_empty());
    if needle.is_none() {
        return entries
            .iter()
            .filter(|entry| kind.as_deref().is_none_or(|kind| entry.kind == kind))
            .collect();
    }
    let labels = catalog_label_map(entries);
    entries
        .iter()
        .filter(|entry| kind.as_deref().is_none_or(|kind| entry.kind == kind))
        .filter(|entry| match &needle {
            Some(needle) => {
                normalize_for_match(&entry.name).contains(needle)
                    || normalize_for_match(&entry.localized_name).contains(needle)
                    || normalized_catalog_label(&entry.localized_name, &labels).contains(needle)
            }
            None => true,
        })
        .collect()
}

/// 解析「查询用的上下文 id」：显式给出优先，否则用当前激活上下文。
///
/// MCP 的只读工具（list_prototypes / suggest）因此不必让 agent 先 list_contexts
/// 再回填 id——省略参数就查它正在操作的那个上下文。
#[cfg(feature = "mcp")]
pub(crate) fn resolve_context_id(
    state: &FactorioEditor,
    requested: Option<&str>,
) -> Result<String, String> {
    if let Some(id) = requested.map(str::trim).filter(|id| !id.is_empty()) {
        return Ok(id.to_string());
    }
    with_runtime(state, |runtime| {
        runtime.active_context().map(str::to_string).ok_or_else(|| {
            "没有激活的游戏上下文：先在返回值里指定 context_id，或用 dispatch 的 set-active-context 选中一个"
                .to_string()
        })
    })
}

/// 非目录条目的显示名称。严格保留 section，不能套用 entity/item 跨组回退。
pub(crate) fn auxiliary_names(
    locale: &HashMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    locale
        .iter()
        .filter(|(key, value)| {
            !value.is_empty()
                && key.split_once('/').is_some_and(|(section, _)| {
                    matches!(
                        section,
                        "item-group"
                            | "item-subgroup"
                            | "fuel-category"
                            | "module-category"
                            | "recipe-category"
                            | "resource-category"
                            | "surface-property"
                            | "airborne-pollutant"
                            | "space-location"
                            | "virtual-signal"
                    )
                })
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}
