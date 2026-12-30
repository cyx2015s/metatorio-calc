//! A filter describes a subset of the installed operating points. Offsets
//! refer only to this catalog's Processes::modes order, never to saved keys.
use metatorio_core::Processes;
use metatorio_data::store::{AIndexMap, Projection, PrototypeStore};
use serde::Serialize;

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Default, Serialize)]
pub struct ProcessMenu {
    pub sources: Vec<ProcessMenuSource>,
    pub axes: Vec<ProcessMenuAxis>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessMenuSource {
    pub provider: String,
    pub revision: u32,
    pub rows: Vec<usize>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessMenuAxis {
    /// An author key is scoped to one source, even if it spells "machine".
    /// Unscoped axes are common to all sources.
    pub source: Option<usize>,
    pub key: String,
    pub label: String,
    /// Resolve prototype names against the same installation's locale.
    /// Author labels are literal, never names in a prototype catalog.
    pub catalog: Option<&'static str>,
    pub choices: Vec<ProcessMenuChoice>,
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Serialize)]
pub struct ProcessMenuChoice {
    /// No terrain requirement is a real choice. An absent author attribute
    /// instead contributes no row to any choice of that attribute.
    pub value: Option<String>,
    pub text: Option<String>,
    pub rows: Vec<usize>,
}

/// Catalog offsets in installation order. Only the menu is borrowed, so an
/// editor can discard its selection draft before reading a page of results.
#[derive(Debug)]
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
    choices: AIndexMap<Option<&'a str>, ProcessMenuChoice>,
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
            .or_insert_with(|| ProcessMenuChoice {
                value: value.map(str::to_owned),
                text: text.map(str::to_owned),
                rows: Vec::new(),
            })
            .rows
            .push(row);
    }
}

impl ProcessMenu {
    /// Common constants are omitted at construction. Keep constant author
    /// parameters available to saved policies, but hide them in a picker.
    pub fn distinguishes(&self, axis: &ProcessMenuAxis) -> bool {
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

    /// Build directly for a detached desktop response. A native host can
    /// borrow the same projection lazily with store.projection::<ProcessMenu>().
    pub fn build(store: &PrototypeStore) -> Self {
        let modes = Processes::modes(store);
        let count = modes.len();
        let mut groups = AIndexMap::<(&str, u32), Vec<usize>>::default();
        let mut tile = Axis::new("地格", Some("tile"));
        let mut machine = Axis::new("设备", Some("entity"));
        let mut quality = Axis::new("品质", Some("quality"));
        let mut authors = AIndexMap::<(usize, &str), Axis<'_>>::default();
        for (row, (key, mode)) in modes.enumerate() {
            let group = groups.entry((&key.provider, key.revision));
            let source = group.index();
            group.or_default().push(row);
            let device = mode.machine();
            let required = mode.required_tile();
            tile.record(required, required.is_none().then_some("无地格"), row);
            machine.record(Some(&device.id), None, row);
            quality.record(Some(&device.quality), None, row);
            for facet in mode.facets() {
                authors
                    .entry((source, &facet.key))
                    .or_insert_with(|| Axis::new(&facet.label, None))
                    .record(Some(&facet.value), Some(&facet.text), row);
            }
        }

        let sources: Vec<_> = groups
            .into_iter()
            .map(|((provider, revision), rows)| ProcessMenuSource {
                provider: provider.to_owned(),
                revision,
                rows,
            })
            .collect();
        let common = [
            (None, "tile", tile),
            (None, "machine", machine),
            (None, "quality", quality),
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
                let first = axis.choices.first()?.1;
                (source.is_some() || first.rows.len() < count).then(|| ProcessMenuAxis {
                    source,
                    key: key.to_owned(),
                    label: axis.label.to_owned(),
                    catalog: axis.catalog,
                    choices: axis.choices.into_values().collect(),
                })
            })
            .collect();
        Self { sources, axes }
    }
}

impl Projection for ProcessMenu {
    fn build(store: &PrototypeStore) -> Self {
        ProcessMenu::build(store)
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
                                key: "quality".into(),
                                label: "品质".into(),
                                value: drive.into(),
                                text: "同名".into(),
                            }];
                            if screen {
                                facets.push(Facet {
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
                                    machine: IdWithQuality::new("box", grade),
                                    required_tile: None,
                                    watts: 1.,
                                    ports: vec![(DualVar::Item("plate".into()), 1.)],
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
    fn positions_follow_installed_order_and_optional_parameters_do_not_gain_defaults() {
        let store = batches();
        let menu = store.projection::<ProcessMenu>();
        assert!(std::ptr::eq(menu, store.projection::<ProcessMenu>()));
        assert_eq!(
            Processes::options(&store)
                .map(|o| o.process.id)
                .collect::<Vec<_>>(),
            ["z", "a", "b", "z"]
        );
        assert_eq!(
            serde_json::to_value(menu).unwrap(),
            json!({
                "sources": [
                    {"provider":"batch","revision":3,"rows":[0,1,2]},
                    {"provider":"batch","revision":4,"rows":[3]}
                ],
                "axes": [
                    {"source":null,"key":"quality","label":"品质","catalog":"quality","choices":[
                        {"value":"normal","text":null,"rows":[0]},
                        {"value":"rare","text":null,"rows":[1,2,3]}
                    ]},
                    {"source":0,"key":"quality","label":"品质","catalog":null,"choices":[
                        {"value":"fast","text":"同名","rows":[0]},
                        {"value":"quiet","text":"同名","rows":[1,2]}
                    ]},
                    {"source":0,"key":"__proto__","label":"筛网","catalog":null,"choices":[
                        {"value":"fine","text":"细筛","rows":[1,2]}
                    ]},
                    {"source":1,"key":"quality","label":"品质","catalog":null,"choices":[
                        {"value":"other","text":"同名","rows":[3]}
                    ]},
                    {"source":1,"key":"__proto__","label":"筛网","catalog":null,"choices":[
                        {"value":"fine","text":"细筛","rows":[3]}
                    ]}
                ]
            })
        );
    }

    #[test]
    fn sparse_matches_preserve_aliases_and_outlive_the_selection() {
        let store = batches();
        let menu = store.projection::<ProcessMenu>();
        assert!(
            ProcessMenu::default()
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
        let menu = store.projection::<ProcessMenu>();
        assert!(menu.matches(None, [(1, 0)]).is_err());
        assert!(menu.matches(Some(1), [(1, 1)]).is_err());
        assert!(menu.matches(Some(0), [(1, 0), (3, 0)]).is_err());
        assert!(menu.matches(None, [(0, 1), (0, 0)]).is_err());
        assert!(menu.matches(Some(2), []).is_err());
        assert!(menu.matches(None, [(menu.axes.len(), 0)]).is_err());
        assert!(menu.matches(None, [(0, 2)]).is_err());
    }
}
