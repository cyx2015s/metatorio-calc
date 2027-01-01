//! Common bounds and response metadata for tools that page several collections.
use schemars::JsonSchema;
use serde_json::{Value, json};

/// 分页参数：所有返回集合的工具共用（`limit` 默认 50、上限 1000）。
#[derive(Debug, Clone, Copy, Default, serde::Deserialize, JsonSchema)]
pub struct PageParams {
    /// 每个集合最多返回多少条（默认 50，上限 1000）。
    #[serde(default)]
    pub limit: Option<usize>,
    /// 从第几条开始返回（配合 `limit` 翻页）。
    #[serde(default)]
    pub offset: Option<usize>,
}

impl PageParams {
    pub const DEFAULT_LIMIT: usize = 50;
    pub const MAX_LIMIT: usize = 1000;

    pub fn resolve(&self) -> Page {
        Page {
            offset: self.offset.unwrap_or(0),
            limit: self
                .limit
                .unwrap_or(Self::DEFAULT_LIMIT)
                .clamp(1, Self::MAX_LIMIT),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub offset: usize,
    pub limit: usize,
}

impl Page {
    pub fn window(self, total: usize) -> std::ops::Range<usize> {
        let start = self.offset.min(total);
        start..start.saturating_add(self.limit).min(total)
    }

    /// 按页切一个数组，返回 `(页内元素, 截断前总数)`。
    pub fn slice<T: Clone>(&self, items: &[T]) -> (Vec<T>, usize) {
        (items[self.window(items.len())].to_vec(), items.len())
    }

    /// Owned rows can discard the tail before shifting at most one page.
    pub fn retain_page<T>(self, rows: &mut Vec<T>) -> usize {
        let total = rows.len();
        let range = self.window(total);
        rows.truncate(range.end);
        rows.drain(..range.start);
        total
    }
}

/// 分页记账：把每个被截断集合的「截断前总数」与「是否被截断」汇总进 `page` 元信息。
#[derive(Debug, Default)]
pub struct PageReport {
    pub totals: serde_json::Map<String, serde_json::Value>,
    pub truncated: Vec<String>,
}

/// 被截断时的收窄提示（扁平列表与嵌套集合共用同一措辞）。
pub fn truncation_hint(total: usize, returned: usize) -> String {
    format!("已截断：共 {total} 条，本页 {returned} 条。用 offset/limit 翻页，或收窄查询")
}

impl PageReport {
    pub fn field_map(&mut self, value: &mut serde_json::Value, path: &str, page: Page) {
        let Some(fields) = value.as_object_mut() else {
            return;
        };
        let total = fields.len();
        let mut i = 0;
        fields.retain(|_, _| {
            let keep = (page.offset..page.offset.saturating_add(page.limit)).contains(&i);
            i += 1;
            keep
        });
        self.record(path, total, fields.len());
    }

    pub fn trim<T>(&mut self, rows: &mut Vec<T>, path: &str, page: Page) {
        let total = page.retain_page(rows);
        self.record(path, total, rows.len());
    }

    pub fn record(&mut self, path: &str, total: usize, returned: usize) {
        self.totals
            .insert(path.to_string(), serde_json::json!(total));
        if returned < total {
            self.truncated.push(path.to_string());
        }
    }

    /// 对 JSON 对象里的某个数组键分页（键不存在或不是数组时跳过）。
    pub fn page_key(
        &mut self,
        object: &mut serde_json::Map<String, serde_json::Value>,
        key: &str,
        path: &str,
        page: Page,
    ) {
        let Some(items) = object.get_mut(key).and_then(|v| v.as_array_mut()) else {
            return;
        };
        let total = page.retain_page(items);
        self.record_key(object, key, path, total);
    }

    /// For rows paged before serialization, retain the same totals and hints
    /// as arrays trimmed in the JSON response.
    pub fn record_key(
        &mut self,
        object: &mut serde_json::Map<String, serde_json::Value>,
        key: &str,
        path: &str,
        total: usize,
    ) {
        let Some(kept) = object.get(key).and_then(|v| v.as_array()).map(Vec::len) else {
            return;
        };
        if kept < total {
            object.insert(
                format!("{key}_hint"),
                serde_json::json!(truncation_hint(total, kept)),
            );
        }
        self.record(path, total, kept);
    }

    pub fn value(&self, page: Page) -> serde_json::Value {
        serde_json::json!({
            "offset": page.offset,
            "limit": page.limit,
            "totals": self.totals,
            "truncated": self.truncated,
        })
    }
}

impl PageReport {
    pub fn index<T>(
        &mut self,
        name: &str,
        page: Page,
        rows: impl ExactSizeIterator<Item = T>,
        summary: impl FnMut(T) -> Value,
    ) -> Value {
        let total = rows.len();
        let items: Vec<_> = rows
            .skip(page.offset)
            .take(page.limit)
            .map(summary)
            .collect();
        self.record(name, total, items.len());
        Value::Array(items)
    }
}

pub struct Pages {
    page: Page,
    report: PageReport,
    omitted: serde_json::Map<String, Value>,
}

impl Pages {
    pub fn new(params: PageParams) -> Self {
        Self {
            page: params.resolve(),
            report: PageReport::default(),
            omitted: Default::default(),
        }
    }

    pub fn trim<T>(&mut self, name: &str, entries: &mut Vec<T>) {
        let total = entries.len();
        self.report.trim(entries, name, self.page);
        self.omitted
            .insert(name.into(), json!(total - entries.len()));
    }

    pub fn finish(self) -> Value {
        let mut value = self.report.value(self.page);
        value["omitted"] = Value::Object(self.omitted);
        if !self.report.truncated.is_empty() {
            value["hint"] = json!(
                "各集合独立分页，omitted 是本页未展示的条数。调整 offset / limit 翻页。编辑和求解会重新执行，请沿用相同文档与参数，换用新的 run_id。"
            );
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 分页参数：默认 50、下限 1、上限 1000；offset 原样传递。
    #[test]
    fn page_params_are_defaulted_and_clamped() {
        assert_eq!(PageParams::default().resolve().limit, 50);
        assert_eq!(PageParams::default().resolve().offset, 0);
        assert_eq!(
            PageParams {
                limit: Some(0),
                offset: None
            }
            .resolve()
            .limit,
            1
        );
        assert_eq!(
            PageParams {
                limit: Some(9_999),
                offset: None
            }
            .resolve()
            .limit,
            1000
        );
        let paged = PageParams {
            limit: Some(10),
            offset: Some(7),
        }
        .resolve();
        assert_eq!((paged.limit, paged.offset), (10, 7));
        // 切片语义：起始位置超出总数时返回空页，而不是 panic 或倒回开头。
        assert!(paged.slice(&[1, 2, 3]).0.is_empty());
    }
}
