use super::{AIndexMap, AIndexSet, Arc, Error, IndexKey, Program, Row, Sparse, Sum};

/// Ordered native keys and a compressed sparse column for each activity.
/// Explicit rows carry a bound. Resource ledgers infer row policy from all
/// ports together and therefore only intern identities during expansion.
#[derive(Debug, Clone)]
pub struct ActivityTable<I, A, B = Row> {
    pub(super) rows: AIndexMap<I, B>,
    fixed: Sparse<usize>,
    pub(super) keys: AIndexSet<A>,
    pub(super) costs: Vec<f64>,
    pub(super) columns: Columns,
    scratch: AIndexMap<usize, Sum>,
}

impl<I, A, B> Default for ActivityTable<I, A, B> {
    fn default() -> Self {
        Self {
            fixed: Sparse::default(),
            rows: AIndexMap::default(),
            keys: AIndexSet::default(),
            columns: Columns::empty(),
            costs: Vec::new(),
            scratch: AIndexMap::default(),
        }
    }
}

impl<I: IndexKey, A: IndexKey> ActivityTable<I, A> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn row(&mut self, key: I, bound: Row) -> Result<(), String> {
        if !bound.rhs().is_finite() {
            return Err(format!("non-finite bound for row {key:?}"));
        }
        if self.rows.contains_key(&key) {
            return Err(format!("duplicate row {key:?}"));
        }
        self.rows.insert(key, bound);
        Ok(())
    }

    /// Repeated contributions to one row are added in input order. Only
    /// exact zeros are removed. No per-column hash table survives compilation.
    pub fn activity(
        &mut self,
        key: A,
        cost: f64,
        terms: impl IntoIterator<Item = (I, f64)>,
    ) -> Result<(), String> {
        if !cost.is_finite() {
            return Err(format!("non-finite cost for activity {key:?}"));
        }
        if self.keys.contains(&key) {
            return Err(format!("duplicate activity {key:?}"));
        }
        let net = net_terms(&self.rows, &mut self.scratch, &key, terms)?;
        self.keys.insert(key);
        self.costs.push(cost);
        self.columns.push(net);
        Ok(())
    }

    pub fn finish(self) -> Result<Program<I, A>, String> {
        metatorio_tasks::check_cancelled()?;
        if self.rows.is_empty() || self.keys.is_empty() {
            return Err("an activity program needs rows and activities".into());
        }
        let mut program = Program {
            snapshot: Arc::new(()),
            rows: self.rows,
            keys: self.keys,
            costs: self.costs,
            columns: Arc::new(self.columns),
            reduced: None,
            row_scale: Vec::new(),
            column_scale: Vec::new(),
            cost_scale: 1.,
            float_warning: None,
            quantity_scale: 1.,
        };
        program.reduced = program.reduce_parallel_rows()?;
        program.choose_units()?;
        Ok(program)
    }
}

/// Merge all appearances of a row before multiplication by its price.
/// A quote must use exactly the net rate that admission will submit.
pub(super) fn net_terms<'s, I: IndexKey, A: IndexKey, T: IntoIterator<Item = (I, f64)>>(
    rows: &AIndexMap<I, Row>,
    scratch: &'s mut AIndexMap<usize, Sum>,
    key: &A,
    terms: T,
) -> Result<impl Iterator<Item = (usize, f64)> + use<'s, I, A, T>, String> {
    scratch.clear();
    for (row, rate) in terms {
        let Some(index) = rows.get_index_of(&row) else {
            return Err(format!("undeclared row {row:?} in activity {key:?}"));
        };
        let total = scratch.entry(index).or_default();
        total.add(rate);
        if !total.value().is_finite() {
            return Err(format!("non-finite coefficient for {row:?} in {key:?}"));
        }
    }
    Ok(scratch
        .iter()
        .filter_map(|(&i, sum)| (sum.value() != 0.).then_some((i, sum.value()))))
}

#[derive(Debug, Clone)]
pub(super) struct Columns {
    pub(super) offsets: Vec<usize>,
    pub(super) terms: Vec<(usize, f64)>,
}

impl Columns {
    fn empty() -> Self {
        Self {
            offsets: vec![0],
            terms: Vec::new(),
        }
    }
    fn push(&mut self, terms: impl IntoIterator<Item = (usize, f64)>) {
        self.terms.extend(terms);
        self.offsets.push(self.terms.len());
    }

    pub(super) fn terms(&self, i: usize) -> &[(usize, f64)] {
        &self.terms[self.offsets[i]..self.offsets[i + 1]]
    }
}

/// Borrowed preview. Coefficients are signed **net** rates, including capacity
/// usage. Interpret their signs using the declared kind of the corresponding row.
pub struct Activity<'a, I, A, B = Row> {
    pub key: &'a A,
    pub cost: f64,
    pub fixed: Option<f64>,
    pub(super) rows: &'a AIndexMap<I, B>,
    pub(super) terms: &'a [(usize, f64)],
}

impl<'a, I: IndexKey, A, B> Activity<'a, I, A, B> {
    /// Sparse net terms in the insertion order of Program::rows. The index
    /// is local to this immutable program. This avoids hashing native keys a
    /// second time when streaming a complete preview or checking its version.
    pub fn indexed_terms(&self) -> &'a [(usize, f64)] {
        self.terms
    }

    pub fn terms(
        &self,
    ) -> impl ExactSizeIterator<Item = (&'a I, f64)> + Clone + 'a + use<'a, I, A, B> {
        let rows = self.rows;
        self.terms
            .iter()
            .map(move |&(i, v)| (rows.get_index(i).unwrap().0, v))
    }
}

/// The signs present at one resource across the declared net coefficients.
/// Zeros declare a port, without making it a supplier or consumer.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Incidence {
    pub input: bool,
    pub output: bool,
}
impl Incidence {
    pub(crate) fn observe(&mut self, coefficient: f64) {
        self.input |= coefficient < 0.;
        self.output |= coefficient > 0.;
    }
}

impl<I: IndexKey, A: IndexKey, B> ActivityTable<I, A, B> {
    pub fn len(&self) -> usize {
        self.keys.len()
    }
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
    pub fn reserve(&mut self, additional: usize) {
        self.keys.reserve(additional);
        self.costs.reserve(additional);
        self.columns.offsets.reserve(additional);
    }

    pub fn keys(&self) -> impl ExactSizeIterator<Item = &A> {
        self.keys.iter()
    }
    pub fn index(&self, key: &A) -> Option<usize> {
        self.keys.get_index_of(key)
    }
    pub fn get(&self, key: &A) -> Option<Activity<'_, I, A, B>> {
        self.index(key).map(|i| self.at(i))
    }
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = Activity<'_, I, A, B>> + DoubleEndedIterator {
        (0..self.len()).map(|i| self.at(i))
    }
    pub(crate) fn at(&self, i: usize) -> Activity<'_, I, A, B> {
        let key = &self.keys[i];
        Activity {
            key,
            cost: self.costs[i],
            fixed: self.fixed.get(&i).copied(),
            rows: &self.rows,
            terms: self.columns.terms(i),
        }
    }
    /// Interned resource identities in index order. Rewriting or removing
    /// activities keeps these IDs stable. Use `ports` for current incidences.
    pub fn resources(&self) -> impl ExactSizeIterator<Item = &I> {
        self.rows.keys()
    }
    pub(crate) fn into_keys(self) -> impl ExactSizeIterator<Item = A> {
        self.keys.into_iter()
    }

    /// Count each used resource once, including declarations on fixed
    /// activities. Retained and rewritten tables can have unused row IDs.
    pub fn ports(&self) -> impl Iterator<Item = (&I, Incidence)> {
        let mut used = vec![None::<Incidence>; self.rows.len()];
        for &(i, rate) in &self.columns.terms {
            used[i].get_or_insert_default().observe(rate);
        }
        self.rows
            .keys()
            .zip(used)
            .filter_map(|(key, usage)| Some((key, usage?)))
    }
}

impl<I: IndexKey, A: IndexKey> ActivityTable<I, A, ()> {
    /// Sparse input already has one coefficient per physical identity.
    /// Preserve explicit zero ports in the readout, without declaring supply.
    pub fn activity(&mut self, key: A, cost: f64, terms: Sparse<I>) -> Result<(), Error> {
        if self.keys.contains(&key) {
            return Err(Error::Str(format!("duplicate activity {key:?}")));
        }
        self.keys.insert(key);
        self.costs.push(cost);
        self.columns.push(
            terms
                .into_iter()
                .map(|(k, v)| (self.rows.insert_full(k, ()).0, v)),
        );
        Ok(())
    }

    pub fn fix(&mut self, key: &A, value: Option<f64>) -> Result<(), Error> {
        let Some(index) = self.index(key) else {
            return Err(Error::Str(format!("unknown activity {key:?}")));
        };
        if let Some(value) = value {
            self.fixed.insert(index, value);
        } else {
            self.fixed.swap_remove(&index);
        }
        Ok(())
    }

    /// Edit selected columns after the other ports are known. Unaffected
    /// terms are copied in dense order, with no key reconstruction.
    pub fn revise(&mut self, mut edit: impl FnMut(Activity<'_, I, A, ()>) -> Option<Sparse<I>>) {
        let mut next = Columns::empty();
        next.offsets.reserve(self.len());
        next.terms.reserve(self.columns.terms.len());
        for i in 0..self.len() {
            if let Some(terms) = edit(self.at(i)) {
                next.push(
                    terms
                        .into_iter()
                        .map(|(k, v)| (self.rows.insert_full(k, ()).0, v)),
                );
            } else {
                next.push(self.columns.terms(i).iter().copied());
            }
        }
        self.columns = next;
    }

    /// Change the activity namespace without expanding the physical catalogue.
    pub fn map_keys<C: IndexKey>(
        self,
        label: impl FnMut(A) -> C,
    ) -> Result<ActivityTable<I, C, ()>, Error> {
        let len = self.keys.len();
        let keys: AIndexSet<C> = self.keys.into_iter().map(label).collect();
        if keys.len() != len {
            return Err(Error::Other("colliding activity labels"));
        }
        Ok(ActivityTable {
            rows: self.rows,
            keys,
            columns: self.columns,
            costs: self.costs,
            fixed: self.fixed,
            scratch: self.scratch,
        })
    }
}

impl<I: IndexKey, A: IndexKey, B> ActivityTable<I, A, B> {
    pub fn retain(&mut self, keep: impl FnMut(&A) -> bool) {
        let mask: Vec<_> = self.keys.iter().map(keep).collect();
        self.project(&mask);
    }
    pub(super) fn project(&mut self, keep: &[bool]) {
        let mut mask = keep.iter();
        self.keys.retain(|_| *mask.next().unwrap());
        if !self.fixed.is_empty() {
            let mut old = std::mem::take(&mut self.fixed);
            for (new, (i, _)) in keep.iter().enumerate().filter(|(_, b)| **b).enumerate() {
                if let Some(v) = old.swap_remove(&i) {
                    self.fixed.insert(new, v);
                }
                if old.is_empty() {
                    break;
                }
            }
        }
        let mut mask = keep.iter();
        self.costs.retain(|_| *mask.next().unwrap());
        self.columns.project(keep);
    }
}
