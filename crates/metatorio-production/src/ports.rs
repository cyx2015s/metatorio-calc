//! Production boundary policy shared by the closed catalogue and the
//! incremental master. Only the latter has to outlive the seed document.
use crate::{BalanceModel, FlowSpec};
use metatorio_solver::{AIndexMap, AIndexSet, Error, IndexKey, matrix::Bounds};
use std::borrow::Cow;

impl<I: IndexKey> FlowSpec<I> {
    pub(crate) fn bounds(&self) -> Result<Bounds, Error> {
        match self.fixed {
            None => Ok(Bounds::NONNEGATIVE),
            Some(v) if v >= 0. && v.is_finite() => Ok(Bounds::fixed(v)),
            Some(v) => Err(Error::Str(format!("无效的固定流值: {v}"))),
        }
    }
}

pub(crate) enum Port<'a> {
    /// Explicit membership replaces the ordinary balance, even if every
    /// occurrence of this key has weight zero.
    Target(&'a [(usize, f64)]),
    Indicator,
    Material(Bounds),
}

pub(crate) struct Ports<'a, I: IndexKey> {
    pub targets: AIndexMap<I, Vec<(usize, f64)>>,
    pub strict_sink: bool,
    indicators: Cow<'a, AIndexSet<I>>,
    exact: Cow<'a, AIndexSet<I>>,
}

impl<'a, I: IndexKey> Ports<'a, I> {
    pub fn new<F: IndexKey>(data: &'a BalanceModel<I, F>) -> Result<Self, Error> {
        let mut targets = AIndexMap::<I, Vec<(usize, f64)>>::default();
        for (index, target) in data.target.iter().enumerate() {
            if !target.constant.is_finite() {
                return Err(Error::Other("目标常量必须是有限数"));
            }
            for (item, &coef) in &target.coefficients {
                if !coef.is_finite() {
                    return Err(Error::Other("目标权重必须是有限数"));
                }
                let terms = targets.entry(item.clone()).or_default();
                if coef != 0. {
                    terms.push((index, coef));
                }
            }
        }
        Ok(Self {
            targets,
            strict_sink: data.strict_sink,
            indicators: Cow::Borrowed(&data.unconstrained),
            exact: Cow::Borrowed(&data.exact_balance),
        })
    }

    pub fn classify(&self, item: &I) -> Port<'_> {
        if let Some(terms) = self.targets.get(item) {
            Port::Target(terms)
        } else if self.indicators.contains(item) {
            Port::Indicator
        } else if self.strict_sink || self.exact.contains(item) {
            Port::Material(Bounds::fixed(0.))
        } else {
            Port::Material(Bounds::NONNEGATIVE)
        }
    }

    #[cfg(feature = "highs")]
    pub fn into_owned(self) -> Ports<'static, I> {
        Ports {
            targets: self.targets,
            strict_sink: self.strict_sink,
            indicators: Cow::Owned(self.indicators.into_owned()),
            exact: Cow::Owned(self.exact.into_owned()),
        }
    }
}
