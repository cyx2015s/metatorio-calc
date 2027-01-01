//! Production boundary policy shared by the closed catalogue and the
//! incremental master. Only the latter has to outlive the seed document.
use crate::IndexKey;
use crate::{Activity, BalanceModel, Delivery};
use metatorio_solver::{AIndexMap, AIndexSet, Error, matrix::Bounds};
use std::borrow::Cow;

impl<I: IndexKey, A> Activity<'_, I, A, ()> {
    pub(crate) fn bounds(&self) -> Result<Bounds, Error> {
        match self.fixed {
            None => Ok(Bounds::NONNEGATIVE),
            Some(v) if v >= 0. && v.is_finite() => Ok(Bounds::fixed(v)),
            Some(v) => Err(Error::Str(format!("无效的固定流值: {v}"))),
        }
    }
}

pub(crate) enum Port<'a> {
    /// Only a nonzero term replaces the ordinary material balance.
    /// An all-zero equation still constrains its own right hand side.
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
                if coef != 0. {
                    targets.entry(item.clone()).or_default().push((index, coef));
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
        } else {
            Port::Material(
                Delivery {
                    target: 0.,
                    allow_surplus: !(self.strict_sink || self.exact.contains(item)),
                }
                .row()
                .bounds(),
            )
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
