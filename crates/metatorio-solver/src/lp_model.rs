//! Optional algebraic notation. Compiles into the same checked sparse matrix
//! as the direct row builder. No backend or game has its own expression AST.
use crate::AIndexMap;
use crate::matrix::{Bounds, Matrix};
use crate::numerics::Sum;
use std::ops::{Add, AddAssign, Mul, Sub, SubAssign};

pub use crate::matrix::ColumnId as Variable;

pub type VariableDefinition = Bounds;

pub fn variable() -> Bounds {
    Bounds::FREE
}

impl Bounds {
    pub fn min(mut self, value: impl Into<f64>) -> Self {
        self.lower = value.into();
        self
    }
    pub fn max(mut self, value: impl Into<f64>) -> Self {
        self.upper = value.into();
        self
    }
    pub fn get_min(&self) -> f64 {
        self.lower
    }
    pub fn get_max(&self) -> f64 {
        self.upper
    }
}

#[derive(Debug, Default)]
pub struct ProblemVariables {
    matrix: Matrix,
}

impl ProblemVariables {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, definition: Bounds) -> Variable {
        let id = self.matrix.space.column(self.matrix.defs.len());
        self.matrix.defs.push(definition);
        id
    }

    pub fn iter_variables_with_def(&self) -> impl Iterator<Item = (Variable, &Bounds)> {
        self.matrix
            .defs
            .iter()
            .enumerate()
            .map(|(i, d)| (self.matrix.space.column(i), d))
    }

    pub fn minimise(
        self,
        objective: Expression,
        constraints: Vec<Constraint>,
    ) -> Result<Matrix, ResolutionError> {
        let mut matrix = self.matrix;
        for bound in &matrix.defs {
            bound.validate()?;
        }
        matrix.offset(objective.constant())?;
        matrix.objective = matrix.collect_terms(objective.terms())?;
        for constraint in constraints {
            let expr = constraint.expression();
            let rhs = -expr.constant();
            if !rhs.is_finite() {
                return Err(ResolutionError::Other("non-finite LP right hand side"));
            }
            let bound = if constraint.is_equality() {
                Bounds::fixed(rhs)
            } else {
                Bounds::at_most(rhs)
            };
            matrix.row(bound, expr.terms())?;
        }
        Ok(matrix)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Expression {
    // Keep a single c*x inline. Append terms without rounding a coordinate
    // before the rest of the expression (possibly grouped) has been seen.
    first: Option<(Variable, f64)>,
    more: Vec<(Variable, f64)>,
    constants: Vec<f64>,
}
impl Expression {
    fn terms(&self) -> impl Iterator<Item = (Variable, f64)> + '_ {
        self.first.iter().chain(&self.more).copied()
    }

    fn terms_mut(&mut self) -> impl Iterator<Item = &mut (Variable, f64)> {
        self.first.iter_mut().chain(&mut self.more)
    }

    pub fn constant(&self) -> f64 {
        self.constants.iter().copied().sum::<Sum>().value()
    }
    /// Inspect the coefficient of each variable in first-appearance order.
    /// Compilation skips this map and uses the matrix's ordinary row builder.
    pub fn linear_coefficients(&self) -> impl Iterator<Item = (Variable, f64)> + '_ {
        let mut grouped = AIndexMap::<Variable, Sum>::default();
        for (v, a) in self.terms() {
            grouped.entry(v).or_default().add(a);
        }
        grouped.into_iter().map(|(v, total)| (v, total.value()))
    }
    pub fn eq(self, rhs: f64) -> Constraint {
        Constraint {
            expression: self - rhs,
            equality: true,
        }
    }
    pub fn leq(self, rhs: f64) -> Constraint {
        Constraint {
            expression: self - rhs,
            equality: false,
        }
    }
    pub fn geq(self, rhs: f64) -> Constraint {
        (-1.0 * self).leq(-rhs)
    }
}
impl From<f64> for Expression {
    fn from(constant: f64) -> Self {
        Self {
            constants: vec![constant],
            ..Self::default()
        }
    }
}
impl From<Variable> for Expression {
    fn from(variable: Variable) -> Self {
        1.0 * variable
    }
}
pub trait IntoAffineExpression {
    fn into_expression(self) -> Expression;
}
impl IntoAffineExpression for Variable {
    fn into_expression(self) -> Expression {
        self.into()
    }
}
impl IntoAffineExpression for &Variable {
    fn into_expression(self) -> Expression {
        (*self).into()
    }
}
impl<T: Into<Expression>> AddAssign<T> for Expression {
    fn add_assign(&mut self, rhs: T) {
        let mut rhs = rhs.into();
        if self.first.is_none() {
            self.first = rhs.first;
            self.more = rhs.more;
        } else {
            self.more.extend(rhs.first);
            self.more.append(&mut rhs.more);
        }
        if self.constants.is_empty() {
            self.constants = rhs.constants;
        } else {
            self.constants.append(&mut rhs.constants);
        }
    }
}
impl<T: Into<Expression>> SubAssign<T> for Expression {
    fn sub_assign(&mut self, rhs: T) {
        *self += -1.0 * rhs.into();
    }
}
impl<T: Into<Expression>> Add<T> for Expression {
    type Output = Expression;
    fn add(mut self, rhs: T) -> Self::Output {
        self += rhs;
        self
    }
}
impl<T: Into<Expression>> Sub<T> for Expression {
    type Output = Expression;
    fn sub(mut self, rhs: T) -> Self::Output {
        self -= rhs;
        self
    }
}
impl Add<Variable> for Variable {
    type Output = Expression;
    fn add(self, rhs: Variable) -> Expression {
        Expression::from(self) + rhs
    }
}
impl Sub<Variable> for Variable {
    type Output = Expression;
    fn sub(self, rhs: Variable) -> Expression {
        Expression::from(self) - rhs
    }
}
impl Mul<Variable> for f64 {
    type Output = Expression;
    fn mul(self, variable: Variable) -> Expression {
        Expression {
            first: Some((variable, self)),
            ..Expression::default()
        }
    }
}
impl Mul<Expression> for f64 {
    type Output = Expression;
    fn mul(self, mut expression: Expression) -> Expression {
        if !self.is_finite() {
            expression.constants.push(f64::NAN);
            return expression;
        }
        let lost = |x: f64| self != 0. && x != 0. && x * self == 0.;
        // Two subnormal contributions may be representable together. Only
        // fold affected coordinates so others retain their low-order terms.
        if self.abs() != 1. {
            let at_risk = |x| lost(x) || !(x * self).is_finite();
            if expression.constants.iter().copied().any(at_risk) {
                expression.constants = vec![expression.constant()];
            }
            let mut grouped = AIndexMap::<Variable, Sum>::default();
            for (v, x) in expression.terms() {
                if at_risk(x) {
                    grouped.entry(v).or_default();
                }
            }
            if !grouped.is_empty() {
                for (v, x) in expression.terms() {
                    if let Some(sum) = grouped.get_mut(&v) {
                        sum.add(x);
                    }
                }
                for (v, x) in expression.terms_mut() {
                    if let Some(sum) = grouped.get_mut(v) {
                        *x = std::mem::take(sum).value();
                    }
                }
            }
        }
        // This infallible notation is checked when compiling into Matrix.
        let scale = |x| if lost(x) { f64::NAN } else { x * self };
        for (_, x) in expression.terms_mut() {
            *x = scale(*x);
        }
        for x in &mut expression.constants {
            *x = scale(*x);
        }
        expression
    }
}

#[derive(Debug, Clone)]
pub struct Constraint {
    expression: Expression,
    equality: bool,
}
impl Constraint {
    pub fn is_equality(&self) -> bool {
        self.equality
    }
    pub fn expression(&self) -> &Expression {
        &self.expression
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolutionError {
    Unbounded,
    Infeasible,
    /// 所选求解后端不支持该模型表示形式。
    /// 这既不是不可行证明，也不是可重试的数值失败。
    UnsupportedModel(String),
    /// Pricing stopped before the remaining directions were certified.
    IncompletePricing {
        passes: usize,
    },
    Other(&'static str),
    Str(String),
}
impl std::fmt::Display for ResolutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unbounded => f.write_str("unbounded LP"),
            Self::Infeasible => f.write_str("infeasible LP"),
            Self::UnsupportedModel(s) => write!(f, "unsupported LP model: {s}"),
            Self::IncompletePricing { passes } => {
                write!(f, "pricing incomplete after {passes} passes")
            }
            Self::Other(s) => f.write_str(s),
            Self::Str(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for ResolutionError {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn balances_combine_repeated_variables_without_discarding_tiny_flows() {
        let mut vars = ProblemVariables::new();
        let x = vars.add(variable().min(0));
        let y = vars.add(variable().min(0));
        let mut balance = 3.0 * x;
        balance += 1e-30 * y;
        balance -= 2.0 * x;
        let constraint = balance.geq(2.0);
        assert!(!constraint.is_equality());
        assert_eq!(constraint.expression().constant(), 2.0);
        let terms: Vec<_> = constraint.expression().linear_coefficients().collect();
        assert_eq!(terms, vec![(x, -1.0), (y, -1e-30)]);
    }
}
