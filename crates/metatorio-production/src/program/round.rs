//! One pricing pass over native alternatives. The game owns the search.
//! Membership, the quote and the final check use production's coordinates.
use super::{AIndexMap, Error, IndexKey, Phase, Row};
use metatorio_tasks::check_cancelled;

/// Keys are positions in this solve's candidate domain. A domain can be an
/// already frozen program or borrowed game records with deferred expansion.
pub struct PriceRound<'a, I, K> {
    pub(super) phase: Phase,
    pub(super) limit: usize,
    pub(super) len: usize,
    pub(super) rows: &'a AIndexMap<I, Row>,
    pub(super) prices: &'a [f64],
    pub(super) available: &'a dyn Fn(usize) -> Option<&'a K>,
    pub(super) quote: &'a dyn Fn(usize) -> Result<f64, Error>,
}

impl<I: IndexKey, K> PriceRound<'_, I, K> {
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn limit(&self) -> usize {
        self.limit
    }
    pub fn omitted(&self) -> impl Iterator<Item = (usize, &K)> {
        (0..self.len).filter_map(|i| (self.available)(i).map(|key| (i, key)))
    }

    /// Native row units, even when the backend used a different equality basis.
    /// Use `reduced_cost` for admission: conditioned quotes avoid cancellation.
    pub fn price(&self, row: &I) -> Result<f64, Error> {
        let i = self
            .rows
            .get_index_of(row)
            .ok_or(Error::Other("unknown production row"))?;
        let price = self.prices[i];
        if !price.is_finite() {
            return Err(Error::Other("non-finite native row price"));
        }
        Ok(price)
    }

    pub fn reduced_cost(&self, key: usize) -> Result<f64, Error> {
        self.check_key(key)?;
        (self.quote)(key)
    }

    /// Rank improving alternatives by an application-specific score, lowest
    /// first. Ties follow declaration order. Scratch space is bounded by the
    /// batch size even if every alternative improves the current master.
    pub fn best_by(&self, mut score: impl FnMut(&K, f64) -> f64) -> Result<Vec<usize>, Error> {
        let mut batch = Vec::new();
        rank(&mut batch, self.len, self.limit, |i| {
            let Some(key) = (self.available)(i) else {
                return Ok(None);
            };
            let cost = (self.quote)(i)?;
            Ok((cost < 0.).then(|| score(key, cost)))
        })?;
        Ok(batch.into_iter().map(|(_, i)| i).collect())
    }

    fn check_key(&self, key: usize) -> Result<(), Error> {
        if key >= self.len || (self.available)(key).is_none() {
            return Err(Error::Other("pricing key outside the omitted activities"));
        }
        Ok(())
    }

    pub(super) fn select(&self, search: &mut Search<'_, I, K>) -> Result<Vec<usize>, Error> {
        let mut keys = search(self)?;
        check_cancelled().map_err(Error::Str)?;
        if keys.len() > self.limit {
            return Err(Error::Other("activity pricing batch exceeds limit"));
        }
        if keys.is_empty() {
            // A false certificate in phase I would turn a missed alternative
            // into a spurious infeasibility. Recheck both phases exactly.
            for i in 0..self.len {
                if i.is_multiple_of(4096) {
                    check_cancelled().map_err(Error::Str)?;
                }
                if (self.available)(i).is_some() && (self.quote)(i)? < 0. {
                    return Err(Error::Other("activity pricer missed an improving column"));
                }
            }
        }
        keys.sort_unstable();
        let mut previous = None;
        for &key in &keys {
            self.check_key(key)?;
            if previous == Some(key) {
                return Err(Error::Other("duplicate activity pricing key"));
            }
            previous = Some(key);
        }
        Ok(keys)
    }
}

pub(super) type Search<'a, I, K> =
    dyn FnMut(&PriceRound<'_, I, K>) -> Result<Vec<usize>, Error> + 'a;

/// Call on the actual net column being submitted, including when a game
/// builds its coefficients only after selecting the key.
pub(super) fn require_improvement(rc: f64) -> Result<(), Error> {
    if rc >= 0. {
        return Err(Error::Other("activity pricing key is not improving"));
    }
    Ok(())
}

/// Keep the frozen scan monomorphic: no per-candidate plugin calls.
pub(super) fn rank(
    batch: &mut Vec<(f64, usize)>,
    count: usize,
    limit: usize,
    mut score: impl FnMut(usize) -> Result<Option<f64>, Error>,
) -> Result<(), Error> {
    let order = |a: &(f64, usize), b: &(f64, usize)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
    batch.clear();
    for i in 0..count {
        if i.is_multiple_of(4096) {
            check_cancelled().map_err(Error::Str)?;
        }
        if let Some(value) = score(i)? {
            batch.push((value, i));
            if batch.len() == limit.saturating_mul(2) {
                batch.select_nth_unstable_by(limit, order);
                batch.truncate(limit);
            }
        }
    }
    if batch.len() > limit {
        batch.select_nth_unstable_by(limit, order);
        batch.truncate(limit);
    }
    Ok(())
}
