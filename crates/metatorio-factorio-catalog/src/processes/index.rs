//! A filter describes a subset of the installed operating points. Offsets
//! refer only to this catalog's Processes::modes order, never to saved keys.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
/// 同一工作点必须满足该来源的全部维度。来源版本、键和值均按原文匹配。
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProcessFilter {
    pub provider: String,
    pub revision: u32,
    #[serde(deserialize_with = "process_facets")]
    #[cfg_attr(feature = "specta", specta(type = BTreeMap<String, String>))]
    pub facets: BTreeMap<String, String>,
}

fn process_facets<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    // A repeated key must not silently replace an earlier restriction.
    BTreeMap::deserialize(metatorio_json::unique_value(d)?).map_err(serde::de::Error::custom)
}

use metatorio_core::Processes;
use metatorio_data::store::{AIndexMap, Projection, PrototypeStore};

#[derive(Debug, Default)]
pub struct ProcessCatalog {
    pub sources: Vec<CatalogSource>,
    pub axes: Vec<CatalogAxis>,
}

#[derive(Debug)]
pub struct CatalogSource {
    pub provider: String,
    pub revision: u32,
    /// A saved restriction addresses one provider. A manually assembled
    /// catalog with two versions can be browsed but not restricted by name.
    pub filterable: bool,
    pub rows: Vec<usize>,
}

#[derive(Debug)]
pub struct CatalogAxis {
    /// An author key is scoped to one source, even if it spells "machine".
    /// Unscoped axes are common to all sources.
    pub source: Option<usize>,
    pub key: String,
    pub label: String,
    /// Resolve prototype names against the same installation's locale.
    /// Author labels are literal, never names in a prototype catalog.
    pub catalog: Option<&'static str>,
    pub choices: Vec<CatalogValue>,
    /// For shared axes, keep only the choice offsets that distinguish
    /// rows of each source. The large row lists are never copied.
    pub by_source: Vec<Vec<usize>>,
}

#[derive(Debug)]
pub struct CatalogValue {
    /// No terrain requirement is a real choice. An absent author attribute
    /// instead contributes no row to any choice of that attribute.
    pub value: Option<String>,
    pub text: Option<String>,
    pub rows: Vec<usize>,
}

/// Catalog offsets in installation order. Only the menu is borrowed, so an
/// editor can discard its selection draft before reading a page of results.
#[derive(Debug, Clone)]
pub struct ProcessMatches<'a> {
    positions: std::ops::Range<usize>,
    lists: Vec<(Option<usize>, &'a [usize])>,
}

impl Iterator for ProcessMatches<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        let Some(((_, first), others)) = self.lists.split_first_mut() else {
            return self.positions.next();
        };
        // All memberships use the same ascending offsets. Walk the shortest
        // list and advance the other slices only as far as each row requires.
        'candidate: for i in self.positions.by_ref() {
            let row = first[i];
            for (_, rest) in others.iter_mut() {
                while *rest.first()? < row {
                    *rest = &rest[1..];
                }
                if rest[0] != row {
                    continue 'candidate;
                }
            }
            return Some(row);
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.positions.len();
        (if self.lists.len() > 1 { 0 } else { n }, Some(n))
    }

    fn count(self) -> usize {
        if self.lists.len() <= 1 {
            self.positions.len()
        } else {
            self.fold(0, |n, _| n + 1)
        }
    }
}

// Borrow all vocabulary during construction. Only distinct visible labels
// and values are copied, even for many aliases of the same physical recipe.
struct Axis<'a> {
    label: &'a str,
    catalog: Option<&'static str>,
    choices: AIndexMap<Option<&'a str>, CatalogValue>,
}

impl<'a> Axis<'a> {
    fn new(label: &'a str, catalog: Option<&'static str>) -> Self {
        Self {
            label,
            catalog,
            choices: AIndexMap::default(),
        }
    }

    fn record(&mut self, value: Option<&'a str>, text: Option<&str>, row: usize) {
        self.choices
            .entry(value)
            .or_insert_with(|| CatalogValue {
                value: value.map(str::to_owned),
                text: text.map(str::to_owned),
                rows: Vec::new(),
            })
            .rows
            .push(row);
    }
}

/// One conjunction in a single installation. Keep the distinction between
/// unknown vocabulary (cannot resolve) and a known but empty intersection.
pub struct ResolvedFilter<'a> {
    pub source: usize,
    pub picks: Vec<(usize, usize)>,
    pub rows: ProcessMatches<'a>,
}

impl ProcessCatalog {
    pub fn resolve(&self, rule: &ProcessFilter) -> Result<ResolvedFilter<'_>, String> {
        let failure = || {
            format!(
                "工作点限制 {}@{} 的来源、版本或选项已变化，请重新选择或清除该限制",
                rule.provider, rule.revision
            )
        };
        if rule.facets.is_empty() {
            return Err(failure());
        }
        let source = self
            .sources
            .iter()
            .position(|s| {
                s.filterable && s.provider == rule.provider && s.revision == rule.revision
            })
            .ok_or_else(failure)?;
        let mut picks = Vec::with_capacity(rule.facets.len());
        for (key, value) in &rule.facets {
            let (axis, field) = self
                .axes
                .iter()
                .enumerate()
                .find(|(_, a)| a.source == Some(source) && a.key == *key)
                .ok_or_else(failure)?;
            let choice = field
                .choices
                .iter()
                .position(|c| c.value.as_ref() == Some(value))
                .ok_or_else(failure)?;
            picks.push((axis, choice));
        }
        let rows = self.matches(Some(source), picks.iter().copied())?;
        Ok(ResolvedFilter {
            source,
            picks,
            rows,
        })
    }

    /// Common constants are omitted at construction. Keep constant author
    /// parameters available to saved policies, but hide them in a picker.
    pub fn distinguishes(&self, axis: &CatalogAxis) -> bool {
        axis.source.is_none_or(|i| {
            self.sources
                .get(i)
                .zip(axis.choices.first())
                .is_some_and(|(source, c)| c.rows.len() < source.rows.len())
        })
    }

    /// Intersect (axis, choice) offsets from this menu. Author axes require
    /// their own source unless only one source is installed. Missing facets
    /// never satisfy a choice, even when that choice has only one value.
    pub fn matches(
        &self,
        source: Option<usize>,
        choices: impl IntoIterator<Item = (usize, usize)>,
    ) -> Result<ProcessMatches<'_>, String> {
        let mut group = match source {
            Some(i) => Some(self.sources.get(i).ok_or("工作点来源不存在")?),
            None => None,
        };
        let author = source.or_else(|| (self.sources.len() == 1).then_some(0));
        let mut lists = Vec::new();
        for (index, choice) in choices {
            let axis = self.axes.get(index).ok_or("工作点筛选轴不存在")?;
            if lists.iter().any(|(i, _)| *i == Some(index)) {
                return Err("工作点筛选轴不能重复".into());
            }
            if let Some(owner) = axis.source {
                if author != Some(owner) {
                    return Err("工作点筛选轴与所选来源不符".into());
                }
                // Every row of an author axis already belongs to this source.
                group = None;
            }
            let selected = axis.choices.get(choice).ok_or("工作点筛选值不存在")?;
            lists.push((Some(index), selected.rows.as_slice()));
        }
        if let Some(group) = group {
            lists.push((None, group.rows.as_slice()));
        }
        lists.sort_unstable_by_key(|(_, rows)| rows.len());
        let count = lists.first().map_or_else(
            || self.sources.iter().map(|s| s.rows.len()).sum(),
            |(_, rows)| rows.len(),
        );
        Ok(ProcessMatches {
            positions: 0..count,
            lists,
        })
    }
}

/// A single immutable projection per installation, built only when an
/// editor, a saved rule or another catalog query first needs it.
impl Projection for ProcessCatalog {
    fn build(store: &PrototypeStore) -> Self {
        let modes = Processes::modes(store);
        let count = modes.len();
        let mut groups = AIndexMap::<(&str, u32), Vec<usize>>::default();
        let mut tile = Axis::new("地格", Some("tile"));
        let mut machine = Axis::new("设备", Some("entity"));
        let mut quality = Axis::new("品质", Some("quality"));
        let mut use_case = Axis::new("用途", None);
        let mut authors = AIndexMap::<(usize, &str), Axis<'_>>::default();
        for (row, (key, mode)) in modes.enumerate() {
            let group = groups.entry((&key.provider, key.revision));
            let source = group.index();
            group.or_default().push(row);
            let device = mode.machine();
            let required = mode.required_tile();
            if !mode.needs_tile() {
                tile.record(required, required.is_none().then_some("无地格"), row);
            }
            machine.record(
                device.map(|d| d.id.as_str()),
                device.is_none().then_some("无设备"),
                row,
            );
            quality.record(
                device.map(|d| d.quality.as_str()),
                device.is_none().then_some("无设备品质"),
                row,
            );
            if mode.route().is_some() {
                use_case.record(Some("item-route"), Some("物品运输"), row);
            }
            for facet in mode.facets() {
                authors
                    .entry((source, &facet.key))
                    .or_insert_with(|| Axis::new(&facet.label, facet.catalog.map(|g| g.key())))
                    .record(
                        Some(&facet.value),
                        facet.catalog.is_none().then_some(&facet.text),
                        row,
                    );
            }
        }

        let mut counts = std::collections::HashMap::new();
        for &(provider, _) in groups.keys() {
            *counts.entry(provider).or_insert(0usize) += 1;
        }
        let sources: Vec<_> = groups
            .into_iter()
            .map(|((provider, revision), rows)| CatalogSource {
                provider: provider.to_owned(),
                revision,
                filterable: counts[provider] == 1,
                rows,
            })
            .collect();
        let mut owners = vec![0; count];
        for (source, group) in sources.iter().enumerate() {
            for &row in &group.rows {
                owners[row] = source;
            }
        }
        let common = [
            (None, "tile", tile),
            (None, "machine", machine),
            (None, "quality", quality),
            (None, "purpose", use_case),
        ];
        let authored = authors
            .into_iter()
            .map(|((source, key), axis)| (Some(source), key, axis));
        let axes = common
            .into_iter()
            .chain(authored)
            .filter_map(|(source, key, axis)| {
                // A common constant adds no control. Keep authored keys
                // even if currently constant: a saved planning restriction
                // may still refer to them after a catalog refresh.
                if axis.catalog == Some("tile") && axis.choices.keys().all(Option::is_none) {
                    return None;
                }
                let first = axis.choices.first()?.1;
                if source.is_none() && first.rows.len() == count {
                    return None;
                }
                let mut by_source = Vec::new();
                if source.is_none() && sources.len() > 1 {
                    let mut coverage = vec![0; sources.len()];
                    by_source.resize_with(sources.len(), Vec::new);
                    for (choice, c) in axis.choices.values().enumerate() {
                        for &row in &c.rows {
                            coverage[owners[row]] += 1;
                            let offsets = &mut by_source[owners[row]];
                            if offsets.last() != Some(&choice) {
                                offsets.push(choice);
                            }
                        }
                    }
                    // A single value may still select a subset (some modes
                    // lack that field). Hide it only for a real constant.
                    for (i, offsets) in by_source.iter_mut().enumerate() {
                        if offsets.len() == 1 && coverage[i] == sources[i].rows.len() {
                            offsets.clear();
                        }
                    }
                }
                Some(CatalogAxis {
                    source,
                    key: key.to_owned(),
                    label: axis.label.to_owned(),
                    catalog: axis.catalog,
                    choices: axis.choices.into_values().collect(),
                    by_source,
                })
            })
            .collect();
        Self { sources, axes }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use metatorio_core::{
        DualVar, IdWithQuality, Process,
        process::{Declaration, Facet, Family},
    };
    use serde_json::json;

    fn batches() -> PrototypeStore {
        PrototypeStore::load_with(
            &json!({
                "quality":{"normal":{"level":0,"next":"rare"},"rare":{"level":2}},
                "item":{"plate":{"stack_size":10}},
                "container":{"box":{"inventory_size":1,"collision_box":[[0,0],[1,1]]}}
            }),
            |builder| {
                let mut modes = Processes::default();
                for revision in [3, 4] {
                    let family = Family::compiled("batch", revision, "line", "demo", move |_| {
                        let work = |id: &str, grade: &str, drive: &str, screen: bool| {
                            let mut facets = vec![Facet {
                                catalog: None,
                                key: "quality".into(),
                                label: "品质".into(),
                                value: drive.into(),
                                text: "同名".into(),
                            }];
                            if screen {
                                facets.push(Facet {
                                    catalog: None,
                                    key: "__proto__".into(),
                                    label: "筛网".into(),
                                    value: "fine".into(),
                                    text: "细筛".into(),
                                });
                            }
                            Declaration {
                                id: id.into(),
                                title: "分拣".into(),
                                facets,
                                process: Process {
                                    machine: Some(IdWithQuality::new("box", grade)),
                                    watts: 1.,
                                    ports: vec![(DualVar::item("plate".into()), 1.)],
                                    ..Default::default()
                                },
                            }
                        };
                        Ok(if revision == 3 {
                            vec![
                                work("z", "normal", "fast", false),
                                work("a", "rare", "quiet", true),
                                work("b", "rare", "quiet", true),
                            ]
                        } else {
                            vec![work("z", "rare", "other", true)]
                        })
                    });
                    modes = family.bind(builder.catalog(), modes, || Ok(()))?;
                }
                modes.publish(builder)
            },
        )
        .unwrap()
    }

    #[test]
    fn aliases_are_browsable_but_a_rule_must_name_one_unambiguous_installation() {
        let store = batches();
        let catalog = store.projection::<ProcessCatalog>();
        let modes = Processes::active(&store);
        let rare = catalog
            .axes
            .iter()
            .position(|a| a.source.is_none() && a.key == "quality")
            .unwrap();
        let screen = catalog
            .axes
            .iter()
            .position(|a| a.source == Some(0) && a.key == "__proto__")
            .unwrap();
        let rows = catalog
            .matches(Some(0), [(rare, 1), (screen, 0)])
            .unwrap()
            .map(|row| modes.at(row).unwrap().0.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(rows, ["a", "b"]);
        let request = ProcessFilter {
            provider: "batch".into(),
            revision: 3,
            facets: [("__proto__".into(), "fine".into())].into(),
        };
        assert!(catalog.resolve(&request).is_err());
        assert!(catalog.sources.iter().all(|s| !s.filterable));
    }

    #[test]
    fn sparse_matches_preserve_aliases_and_outlive_the_selection() {
        let store = batches();
        let menu = store.projection::<ProcessCatalog>();
        assert!(
            ProcessCatalog::default()
                .matches(None, [])
                .unwrap()
                .next()
                .is_none()
        );
        assert!(menu.matches(None, []).unwrap().eq(0..4));
        assert!(menu.matches(Some(0), []).unwrap().eq(0..3));
        assert!(menu.matches(None, [(0, 1)]).unwrap().eq([1, 2, 3]));
        assert!(menu.matches(Some(0), [(0, 1)]).unwrap().eq([1, 2]));

        // A single declared screen value distinguishes a row missing that
        // attribute. The same screen is constant in the second revision.
        assert!(menu.distinguishes(&menu.axes[2]));
        assert!(!menu.distinguishes(&menu.axes[4]));
        assert!(menu.matches(Some(1), [(4, 0)]).unwrap().eq([3]));
        assert_eq!(menu.matches(Some(0), [(1, 0), (2, 0)]).unwrap().count(), 0);
        let rows = {
            let draft = [(2, 0), (0, 1), (1, 1)];
            menu.matches(Some(0), draft.iter().copied()).unwrap()
        };
        assert!(rows.eq([1, 2]));
    }

    #[test]
    fn invalid_or_ambiguous_selections_do_not_broaden_a_search() {
        let store = batches();
        let menu = store.projection::<ProcessCatalog>();
        assert!(menu.matches(None, [(1, 0)]).is_err());
        assert!(menu.matches(Some(1), [(1, 1)]).is_err());
        assert!(menu.matches(Some(0), [(1, 0), (3, 0)]).is_err());
        assert!(menu.matches(None, [(0, 1), (0, 0)]).is_err());
        assert!(menu.matches(Some(2), []).is_err());
        assert!(menu.matches(None, [(menu.axes.len(), 0)]).is_err());
        assert!(menu.matches(None, [(0, 2)]).is_err());
    }
}
