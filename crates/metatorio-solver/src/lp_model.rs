//! Optional algebraic notation. Compiles into the same checked sparse matrix
//! as the direct row builder. No backend or game has its own expression AST.
use crate::concept::AIndexMap;
use crate::matrix::{Bounds, Matrix};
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
        matrix.objective = matrix.collect_terms(objective.linear_coefficients())?;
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
            matrix.row(bound, expr.linear_coefficients())?;
        }
        Ok(matrix)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Expression {
    terms: AIndexMap<Variable, f64>,
    constant: f64,
}
impl Expression {
    /// Avoid allocating a temporary one-term map for every nonzero.
    pub(crate) fn add_term(&mut self, var: Variable, coef: f64) {
        *self.terms.entry(var).or_default() += coef;
    }

    pub fn constant(&self) -> f64 {
        self.constant
    }
    pub fn linear_coefficients(&self) -> impl Iterator<Item = (Variable, f64)> + '_ {
        self.terms.iter().map(|(v, a)| (*v, *a))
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
            constant,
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
        let rhs = rhs.into();
        self.constant += rhs.constant;
        for (v, a) in rhs.terms {
            self.add_term(v, a);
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
            terms: [(variable, self)].into_iter().collect(),
            constant: 0.0,
        }
    }
}
impl Mul<Expression> for f64 {
    type Output = Expression;
    fn mul(self, mut expression: Expression) -> Expression {
        for a in expression.terms.values_mut() {
            *a *= self;
        }
        expression.constant *= self;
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
    Other(&'static str),
    Str(String),
}
impl std::fmt::Display for ResolutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unbounded => f.write_str("unbounded LP"),
            Self::Infeasible => f.write_str("infeasible LP"),
            Self::UnsupportedModel(s) => write!(f, "unsupported LP model: {s}"),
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
