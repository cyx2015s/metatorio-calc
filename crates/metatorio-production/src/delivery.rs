//! A material order is measured *after* purchases and contracted disposals.
//! An allowed surplus is free slack, never a sale or a return to a machine.
use metatorio_solver::{
    Error,
    matrix::{Bounds, Row},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Delivery {
    pub target: f64,
    pub allow_surplus: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settlement {
    pub surplus: f64,
    /// Signed amount still outside the declared interval. The caller
    /// retains its own numerical acceptance policy in the original units.
    pub residual: f64,
}

impl Delivery {
    pub fn row(self) -> Row {
        if self.allow_surplus {
            Row::AtLeast(self.target)
        } else {
            Row::Equal(self.target)
        }
    }

    pub(crate) fn bounds(self) -> Bounds {
        if self.allow_surplus {
            Bounds::at_least(self.target)
        } else {
            Bounds::fixed(self.target)
        }
    }

    /// Read back the original row of a frozen finite activity program.
    /// A capacity limit is not a material delivery.
    pub fn from_row(row: Row) -> Result<Self, Error> {
        if matches!(row, Row::AtMost(_)) {
            return Err(Error::Other("expected a delivery, found an upper limit"));
        }
        Ok(Self {
            target: row.rhs(),
            allow_surplus: matches!(row, Row::AtLeast(_)),
        })
    }

    pub fn settle(self, delivered: f64) -> Result<Settlement, Error> {
        let delta = delivered - self.target;
        if !delta.is_finite() {
            return Err(Error::Other("non-finite delivery residual"));
        }
        let surplus = if self.allow_surplus {
            delta.max(0.)
        } else {
            0.
        };
        Ok(Settlement {
            surplus,
            residual: delta - surplus,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minimum_delivery_accepts_extra_quantity_but_retains_any_shortfall() {
        for (row, excess, residual) in [(Row::AtLeast(1.), 1., 0.), (Row::Equal(1.), 0., 1.)] {
            let delivery = Delivery::from_row(row).unwrap();
            assert_eq!(delivery.row(), row);
            assert_eq!(
                delivery.settle(2.).unwrap(),
                Settlement {
                    surplus: excess,
                    residual
                }
            );
            assert_eq!(delivery.settle(0.5).unwrap().residual, -0.5);
            assert!(delivery.settle(f64::NAN).is_err());
        }
        assert!(Delivery::from_row(Row::AtMost(1.)).is_err());
    }
}
