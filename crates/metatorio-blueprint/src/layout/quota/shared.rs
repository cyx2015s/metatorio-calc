//! The counter recurrence acts on each signal independently. Nearby
//! belt readers may share its three combinators if their signals are
//! distinct and both wires can reach. Each reader still belongs to one
//! bank. The lane audit checks for a second path carrying its signal.
use super::*;

const MAX_READERS: usize = 4;

fn signal(key: &str) -> &str {
    key.strip_suffix("@normal").unwrap_or(key)
}

fn accepts(rates: &BTreeMap<&str, f64>, key: &str) -> bool {
    rates.len() < MAX_READERS && rates.keys().all(|k| signal(k) != signal(key))
}

#[derive(Default)]
pub(super) struct Pool<'a> {
    counters: BTreeMap<[u32; 3], BTreeMap<&'a str, f64>>,
}

impl<'a> Pool<'a> {
    pub fn add(&mut self, ids: [u32; 3], key: &'a str, rate: f64) {
        self.counters.insert(ids, BTreeMap::from([(key, rate)]));
    }

    pub fn join(
        &mut self,
        grid: &mut GridBuilder,
        options: &LayoutOptions,
        gate: u32,
        key: &'a str,
        rate: f64,
    ) -> Option<[u32; 3]> {
        let at = |id: u32| &grid.entities[id as usize - 1];
        let reader = at(gate);
        let distance = |id| {
            let p = &at(id).position;
            (p.x - reader.position.x).hypot(p.y - reader.position.y)
        };
        let (&ids, rates) = self
            .counters
            .iter_mut()
            .filter(|&(&[multiply, balance, _], ref rates)| {
                accepts(rates, key)
                    && within(reader, at(multiply), options)
                    && within(reader, at(balance), options)
            })
            .min_by(|(a, _), (b, _)| {
                let cost = |c: &[u32; 3]| distance(c[0]).max(distance(c[1]));
                cost(a).total_cmp(&cost(b))
            })?;
        rates.insert(key, rate);
        let [_, _, constant] = controls(rates);
        grid.entities[ids[2] as usize - 1].control_behavior = Some(constant);
        Some(ids)
    }
}

impl BankQuota {
    fn expected<'a>(
        &'a self,
        plan: &'a FactoryPlan,
        layout: &LayoutReport,
    ) -> Option<(&'a str, f64)> {
        if self.splitter.is_some() {
            let key = self.counter.gates.keys().next()?;
            Some((key, tap_rate(plan, layout, self.branch, key)?))
        } else {
            bank_rate(plan, self.branch)
        }
    }

    // Reconstruct the complete circuit from its owners. Do not infer
    // rates or signal names from the constant combinator being checked.
    pub(super) fn channels<'a>(
        &'a self,
        plan: &'a FactoryPlan,
        layout: &'a LayoutReport,
    ) -> Option<(ExportQuota, BTreeMap<&'a str, f64>)> {
        let mut pooled = self.counter.clone();
        pooled.gates.clear();
        let mut rates = BTreeMap::new();
        for bank in layout
            .bank_quotas
            .iter()
            .filter(|b| b.counter.multiply == pooled.multiply)
        {
            let q = &bank.counter;
            let (key, rate) = bank.expected(plan, layout)?;
            let &reader = q.gates.get(key)?;
            if q.gates.len() != 1
                || !q.diversions.is_empty()
                || !q.supplies.is_empty()
                || q.balance != pooled.balance
                || q.rates != pooled.rates
                || !accepts(&rates, key)
                || pooled.gates.values().any(|&id| reader == id)
            {
                return None;
            }
            pooled.gates.insert(key.to_owned(), reader);
            rates.insert(key, rate);
        }
        Some((pooled, rates))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_need_independent_signals_and_two_reachable_combinators() {
        let mut grid = GridBuilder::new();
        for (x, name) in [
            (0, MULTIPLY),
            (3, BALANCE),
            (4, RATES),
            (5, "gate"),
            (11, "gate"),
        ] {
            grid.place_rect(name, x, 0, 1, 1, None, |_| {}).unwrap();
        }
        let mut pool = Pool::default();
        let ids = [1, 2, 3];
        pool.add(ids, "plate", 5.);
        let mut try_join =
            |gate, key| pool.join(&mut grid, &LayoutOptions::default(), gate, key, 7.);
        assert_eq!(try_join(4, "plate@normal"), None);
        assert_eq!(try_join(5, "wire"), None);
        assert_eq!(try_join(4, "plate@rare"), Some(ids));
        assert_eq!(try_join(4, "plate@rare"), None);
        let rates = BTreeMap::from([("plate", 5.), ("plate@rare", 7.)]);
        assert_eq!(
            grid.entities[2].control_behavior.as_ref(),
            Some(&controls(&rates)[2])
        );
    }
}
