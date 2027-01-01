//! Join a finite explicit program to a resource ledger in native units.
//! At a one-way boundary with zero balance the transfer is the signed
//! throughput of the program row. Substitute it into the ledger, retaining
//! the other rows exactly and keeping the two activity namespaces disjoint.

use super::{BalanceModel, Error, IndexKey, Metric, Model, Row};
use crate::Program;
use metatorio_solver::{AIndexMap, AIndexSet, Sparse};
use metatorio_tasks::check_cancelled;

/// Direction as seen by the attached program.
pub enum Link<I> {
    Input(I),
    Output(I),
}

impl<I> Link<I> {
    fn resource(&self) -> &I {
        match self {
            Self::Input(i) | Self::Output(i) => i,
        }
    }
    fn accepts(&self, weight: f64) -> bool {
        match self {
            Self::Input(_) => weight < 0.,
            Self::Output(_) => weight > 0.,
        }
    }
}

impl<I: IndexKey, R: IndexKey> Model<I, R> {
    /// Attach every activity, including ones that only touch private rows.
    /// The returned meters follow the program's row order. At a linked row
    /// a meter reads the signed transfer *before* external settlement.
    pub fn connect<'a, J: IndexKey + 'a, B: IndexKey>(
        mut data: BalanceModel<I, R>,
        program: &Program<J, B>,
        mut label: impl FnMut(usize) -> R,
        ports: impl IntoIterator<Item = (&'a J, Link<I>)>,
    ) -> Result<(Self, Vec<Metric>), Error> {
        let mut links = AIndexMap::default();
        let mut resources = AIndexSet::default();
        for (row, link) in ports {
            let Some((i, _, Row::Equal(0.))) = program.rows().get_full(row) else {
                return Err(Error::Str(format!(
                    "端口 {row:?} 必须引用已声明的零平衡等式行"
                )));
            };
            if links.contains_key(&i) || !resources.insert(link.resource().clone()) {
                return Err(Error::Str(format!("端口 {row:?} 重复关联活动行或资源")));
            }
            links.insert(i, (link, false));
        }
        if resources.is_empty() {
            return Err(Error::Other("至少需要一个交换端口"));
        }

        let start = data.activities.len();
        data.activities.reserve(program.activities().len());
        for (i, activity) in program.activities().enumerate() {
            if i.is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            let mut terms = Sparse::default();
            for &(j, rate) in activity.indexed_terms() {
                if let Some((link, used)) = links.get_mut(&j) {
                    *used = true;
                    if !link.accepts(rate) {
                        let row = program.rows().get_index(j).unwrap().0;
                        return Err(Error::Str(format!("端口 {row:?} 的活动不符合单向交换方向")));
                    }
                    terms.insert(link.resource().clone(), rate);
                }
            }
            data.activities.activity(label(i), activity.cost, terms)?;
        }

        let mut model = Self::new(data)?;
        let mut rows: Vec<_> = program
            .rows()
            .iter()
            .map(|_| model.study.sparse_row())
            .collect();
        for (i, activity) in program.activities().enumerate() {
            if i.is_multiple_of(4096) {
                check_cancelled().map_err(Error::Str)?;
            }
            let column = model
                .columns
                .activities
                .get(start + i)
                .expect("joined column");
            for &(j, rate) in activity.indexed_terms() {
                rows[j].add(column, rate)?;
            }
        }
        let mut metrics = Vec::with_capacity(rows.len());
        for (i, ((key, &bound), row)) in program.rows().iter().zip(rows).enumerate() {
            let link = links.get(&i);
            if matches!(link, Some((_, false))) {
                return Err(Error::Str(format!("端口 {key:?} 没有非零流量")));
            }
            let metric = model.study.metric_from_row(row)?;
            if link.is_none() {
                model.study.constrain(&metric, bound, None)?;
            }
            metrics.push(metric);
        }
        Ok((model, metrics))
    }
}
