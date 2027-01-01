//! A cheap change detector for reviewed, compiled input, not a signature.
//! Feed the sparse program in the same order as the preview. No expansion
//! into a second catalog or serialization of the terms is needed to solve.
use crate::{Failure, Model, Row, check_cancelled};
use metatorio_production::IndexKey;
use metatorio_production::Program;
use xxhash_rust::xxh3::Xxh3;

pub(super) struct Revision<'a> {
    digest: Xxh3,
    expected: Option<&'a str>,
}

impl<'a> Revision<'a> {
    pub fn new(model: &Model, expected: Option<&'a str>) -> Result<Self, Failure> {
        let mut digest = Xxh3::new();
        digest.update(b"metatorio/activity/v1");
        let mut state = Self { digest, expected };
        state.bytes(&serde_json::to_vec(model).map_err(|e| Failure::invalid(e.to_string()))?);
        Ok(state)
    }

    fn bytes(&mut self, value: &[u8]) {
        self.count(value.len());
        self.digest.update(value);
    }

    fn count(&mut self, n: usize) {
        self.digest.update(&(n as u64).to_le_bytes());
    }

    fn label<S: AsRef<str>>(&mut self, (key, unit): (S, S)) {
        self.bytes(key.as_ref().as_bytes());
        self.bytes(unit.as_ref().as_bytes());
    }

    pub fn verify<'p, I: IndexKey, A: IndexKey, S: AsRef<str>>(
        mut self,
        program: &'p Program<I, A>,
        row: impl Fn(usize, &'p I) -> (S, S),
        activity: impl Fn(usize, &'p A) -> (S, S),
    ) -> Result<String, Failure> {
        self.count(program.rows().len());
        for (i, (key, bound)) in program.rows().iter().enumerate() {
            if i.is_multiple_of(4096) {
                check_cancelled()?;
            }
            self.label(row(i, key));
            self.digest.update(&[match bound {
                Row::Equal(_) => 0,
                Row::AtLeast(_) => 1,
                Row::AtMost(_) => 2,
            }]);
            self.digest.update(&bound.rhs().to_le_bytes());
        }
        self.count(program.activities().len());
        for (i, column) in program.activities().enumerate() {
            if i.is_multiple_of(4096) {
                check_cancelled()?;
            }
            self.label(activity(i, column.key));
            self.digest.update(&column.cost.to_le_bytes());
            self.count(column.indexed_terms().len());
            for &(r, rate) in column.indexed_terms() {
                self.count(r);
                self.digest.update(&rate.to_le_bytes());
            }
        }
        let actual = format!("{:032x}", self.digest.digest128());
        if self.expected.is_some_and(|e| e != actual) {
            return Err(Failure::new(
                "stale-preview",
                "编译后的模型或规则已变化，请重新预览并核对假设",
            ));
        }
        Ok(actual)
    }
}
