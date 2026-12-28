//! Closed-model constraints on observable values and the paid objective.
use super::{Error, Metric, Row, Study};

/// Intervals are in the units of the original metric. A one-sided
/// deviation is charged separately for each soft endpoint.
pub enum Limit {
    Linear {
        metric: Metric,
        min: Option<f64>,
        max: Option<f64>,
        penalty: Option<f64>,
    },
    /// Bound the linear objective including all penalties in this batch.
    /// A constant offset is excluded, just as in [Study::cost].
    Cost { min: Option<f64>, max: Option<f64> },
}

/// Positions in [super::Sensitivity::limits], including earlier batches.
pub struct LimitRows {
    pub metric: Metric,
    pub min: Option<usize>,
    pub max: Option<usize>,
}

impl Study {
    /// Apply a batch atomically, returning observations in request order.
    /// Penalties change the objective, so bind cost only after all other
    /// rows. A successful cost bound seals the objective against new fees.
    pub fn constrain_all(&mut self, limits: Vec<Limit>) -> Result<Vec<LimitRows>, Error> {
        // All mutations in constrain are appends. Keep no copy of the LP.
        let columns = self.base.defs.len();
        let terms = self.base.objective.len();
        let rows = self.base.rows.len();
        let scales = self.limit_scales.len();
        let bounded = self.cost_bounded;
        let result = self.append_limits(limits);
        if result.is_err() {
            self.base.defs.truncate(columns);
            self.base.objective.truncate(terms);
            self.base.rows.truncate(rows);
            self.limit_scales.truncate(scales);
            self.cost_bounded = bounded;
        }
        result
    }

    fn append_limits(&mut self, limits: Vec<Limit>) -> Result<Vec<LimitRows>, Error> {
        let mut out = Vec::with_capacity(limits.len());
        let mut costs = Vec::new();
        for limit in limits {
            match limit {
                Limit::Linear {
                    metric,
                    min,
                    max,
                    penalty,
                } => {
                    if metric.objective {
                        return Err(Error::Other("use Limit::Cost for the objective"));
                    }
                    out.push(Some(self.interval(metric, min, max, penalty)?));
                }
                Limit::Cost { min, max } => {
                    costs.push((out.len(), min, max));
                    out.push(None);
                }
            }
        }
        for (index, min, max) in costs {
            out[index] = Some(self.interval(self.cost(), min, max, None)?);
        }
        Ok(out
            .into_iter()
            .map(|r| r.expect("filled deferred cost row"))
            .collect())
    }

    fn interval(
        &mut self,
        metric: Metric,
        min: Option<f64>,
        max: Option<f64>,
        penalty: Option<f64>,
    ) -> Result<LimitRows, Error> {
        if (min.is_none() && max.is_none()) || min.zip(max).is_some_and(|(lo, hi)| lo > hi) {
            return Err(Error::Other("expected a nonempty ordered interval"));
        }
        let mut push = |bound| {
            let index = self.limit_scales.len();
            self.constrain(&metric, bound, penalty)?;
            Ok::<_, Error>(index)
        };
        let min = min.map(|v| push(Row::AtLeast(v))).transpose()?;
        let max = max.map(|v| push(Row::AtMost(v))).transpose()?;
        Ok(LimitRows { metric, min, max })
    }
}
