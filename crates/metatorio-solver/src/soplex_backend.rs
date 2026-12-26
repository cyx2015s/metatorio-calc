//! 可选 SoPlex 后端（通过本地打了补丁的 `soplex-sys` 接入）。
//!
//! 安全绑定的逐列添加接口为稠密向量，因此这里将模型写为稀疏 MPS 文件再交由
//! SoPlex 的文件读取器加载。本地补丁启用了 Boost.Multiprecision，适配器会请求
//! 零容差的精确有理数读取/求解/检查模式。送入的有理数精确表示已有的 `f64`
//! 系数，不反推游戏数据原本的十进制值。求解后仍将原始解转为 `f64` 返回。
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::lp_model::{ResolutionError, VariableDefinition};

use super::ParsedRow;

mod number;
use number::write_number;

static SERIAL: AtomicU64 = AtomicU64::new(0);

struct TempMps(PathBuf);
impl Drop for TempMps {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn time_limit_seconds() -> f64 {
    std::env::var("METATORIO_LP_SEARCH_SECONDS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .unwrap_or(900.0)
}

fn write_mps(
    path: &Path,
    defs: &[VariableDefinition],
    objective: &[(usize, f64)],
    rows: &[ParsedRow],
) -> Result<(), ResolutionError> {
    use std::fmt::Write as _;

    let mut costs = vec![0.0f64; defs.len()];
    for &(index, cost) in objective {
        costs[index] += cost;
    }
    let mut columns: Vec<Vec<(usize, f64)>> = vec![Vec::new(); defs.len()];
    for (row_index, row) in rows.iter().enumerate() {
        for &(column, coefficient) in &row.terms {
            columns[column].push((row_index, coefficient));
        }
    }

    let approx_capacity = (defs.len() + rows.len())
        .saturating_mul(128)
        .min(64 * 1024 * 1024);
    let mut out = String::with_capacity(approx_capacity);
    writeln!(out, "NAME          METATORIO").map_err(|e| ResolutionError::Str(e.to_string()))?;
    writeln!(out, "ROWS").map_err(|e| ResolutionError::Str(e.to_string()))?;
    writeln!(out, " N  OBJ").map_err(|e| ResolutionError::Str(e.to_string()))?;
    for (index, row) in rows.iter().enumerate() {
        let kind = if row.is_equality { "E" } else { "L" };
        writeln!(out, " {kind}  R{index}").map_err(|e| ResolutionError::Str(e.to_string()))?;
    }
    writeln!(out, "COLUMNS").map_err(|e| ResolutionError::Str(e.to_string()))?;
    for (column, cost) in costs.into_iter().enumerate() {
        write!(out, "    X{column}  OBJ  ").map_err(|e| ResolutionError::Str(e.to_string()))?;
        write_number(&mut out, cost)?;
        out.push('\n');
        for &(row, coefficient) in &columns[column] {
            write!(out, "    X{column}  R{row}  ")
                .map_err(|e| ResolutionError::Str(e.to_string()))?;
            write_number(&mut out, coefficient)?;
            out.push('\n');
        }
    }
    // SoPlex's rational MPS reader requires the section marker even when
    // every RHS is zero (for example a homogeneous production cycle).
    writeln!(out, "RHS").map_err(|e| ResolutionError::Str(e.to_string()))?;
    for (index, row) in rows.iter().enumerate() {
        if row.rhs == 0.0 {
            continue;
        }
        write!(out, "    RHS  R{index}  ").map_err(|e| ResolutionError::Str(e.to_string()))?;
        write_number(&mut out, row.rhs)?;
        out.push('\n');
    }
    let mut bounds = String::new();
    for (index, definition) in defs.iter().enumerate() {
        let lower = definition.get_min();
        let upper = definition.get_max();
        let mut bound = |kind: &str, value: Option<f64>| -> Result<(), ResolutionError> {
            write!(bounds, " {kind} BND  X{index}")
                .map_err(|e| ResolutionError::Str(e.to_string()))?;
            if let Some(value) = value {
                bounds.push_str("  ");
                write_number(&mut bounds, value)?;
            }
            bounds.push('\n');
            Ok(())
        };
        if lower.is_finite() && lower == upper {
            bound("FX", Some(lower))?;
            continue;
        }
        if lower == f64::NEG_INFINITY {
            bound("FR", None)?;
        } else if lower != 0.0 {
            bound("LO", Some(lower))?;
        }
        // Only positive infinity means there is no upper bound. The numeric
        // writer must reject NaN or negative infinity rather than drop them.
        if upper != f64::INFINITY {
            bound("UP", Some(upper))?;
        }
    }
    if !bounds.is_empty() {
        out.push_str("BOUNDS\n");
        out.push_str(&bounds);
    }
    out.push_str("ENDATA\n");
    std::fs::write(path, out).map_err(|e| ResolutionError::Str(format!("SoPlex MPS write: {e}")))
}

fn status_error(status: soplex_rs::Status) -> ResolutionError {
    use soplex_rs::Status;
    match status {
        Status::Unbounded => ResolutionError::Unbounded,
        Status::Infeasible => ResolutionError::Infeasible,
        Status::AbortTime => ResolutionError::Str("SoPlex time limit reached".into()),
        Status::AbortIter => ResolutionError::Str("SoPlex iteration limit reached".into()),
        Status::AbortCycling => ResolutionError::Str("SoPlex aborted on cycling".into()),
        Status::InfOrUnbd => ResolutionError::Str("SoPlex reports infeasible or unbounded".into()),
        Status::OptimalUnscaledViolations => ResolutionError::Str(
            "SoPlex optimal solution has unscaled constraint violations".into(),
        ),
        other => ResolutionError::Str(format!("SoPlex status: {other:?}")),
    }
}

pub(crate) fn solve(
    defs: &[VariableDefinition],
    objective: &[(usize, f64)],
    rows: &[ParsedRow],
) -> Result<Vec<f64>, ResolutionError> {
    for row in rows {
        if row.terms.is_empty()
            && ((row.is_equality && row.rhs != 0.0) || (!row.is_equality && row.rhs < 0.0))
        {
            return Err(ResolutionError::Infeasible);
        }
    }
    let path = std::env::temp_dir().join(format!(
        "metatorio-soplex-{}-{}-{}.mps",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |value| value.as_nanos())
    ));
    let _guard = TempMps(path.clone());
    write_mps(&path, defs, objective, rows)?;

    let solved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        use soplex_rs::{
            BoolParam, CheckMode, Model, ReadMode, RealParam, SolveMode, SyncMode, Verbosity,
        };
        let mut model = Model::new();
        model.set_verbosity(Verbosity::Error);
        model.set_bool_param(BoolParam::ForceBasic, true);
        model.set_read_mode(ReadMode::Rational);
        model.set_solve_mode(SolveMode::Rational);
        model.set_check_mode(CheckMode::Rational);
        model.set_sync_mode(SyncMode::Auto);
        model.set_real_param(RealParam::FeasTol, 0.0);
        model.set_real_param(RealParam::OptTol, 0.0);
        model.set_real_param(RealParam::TimeLimit, time_limit_seconds());
        let path = path
            .to_str()
            .ok_or_else(|| "non-UTF-8 MPS path".to_string())?;
        model.read_file(path);
        Ok::<_, String>(model.optimize())
    }))
    .map_err(|_| ResolutionError::Str("SoPlex panicked while reading or solving".into()))?
    .map_err(ResolutionError::Str)?;

    let status = solved.status();
    if status != soplex_rs::Status::Optimal {
        return Err(status_error(status));
    }
    let values = solved.primal_solution();
    if values.len() != defs.len() {
        return Err(ResolutionError::Str(format!(
            "SoPlex returned {} values for {} columns",
            values.len(),
            defs.len()
        )));
    }
    eprintln!(
        "[LP-SOPLEX] columns={} rows={} iters={}",
        defs.len(),
        rows.len(),
        solved.num_iterations()
    );
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lp_model::variable;

    #[test]
    fn consistent_binary_equalities_remain_identical_in_the_rational_model() {
        for e in [20, 25, 32, 45, 50] {
            let c = 1. + 2_f64.powi(-e);
            let rows = [1., c].map(|a| ParsedRow {
                is_equality: true,
                rhs: 3. * a,
                terms: vec![(0, a)],
            });
            // At e=20, independent .17e rounding introduces a discrepancy
            // of 10^-17, although both products are exactly representable.
            assert_eq!(
                solve(&[variable().min(0.)], &[(0, 1.)], &rows).unwrap(),
                [3.],
                "e={e}"
            );
        }
    }

    #[test]
    fn reader_keeps_long_rational_fields_in_columns_and_rhs() {
        // The second coefficient and RHS need more than 320 decimal digits.
        // A truncated MPS line cannot express even this simple x=1 model.
        let rows = [1., f64::from_bits(1)].map(|rate| ParsedRow {
            is_equality: true,
            rhs: rate,
            terms: vec![(0, rate)],
        });
        assert_eq!(
            solve(&[variable().min(0.)], &[(0, 1.)], &rows).unwrap(),
            [1.]
        );
    }

    #[test]
    fn small_differences_between_rows_determine_the_optimal_mix() {
        // x+y=1 and x+(1+d)y >= 1+d/2 imply y >= 1/2 exactly.
        let d = 2_f64.powi(-48);
        for scale in [1., 2_f64.powi(20)] {
            let rows = [
                ParsedRow {
                    is_equality: true,
                    rhs: scale,
                    terms: vec![(0, scale), (1, scale)],
                },
                ParsedRow {
                    is_equality: false,
                    rhs: -scale * (1. + d / 2.),
                    terms: vec![(0, -scale), (1, -scale * (1. + d))],
                },
            ];
            let defs = [variable().min(0.), variable().min(0.)];
            assert_eq!(solve(&defs, &[(1, 1.)], &rows).unwrap(), [0.5, 0.5]);
        }
    }

    #[test]
    fn costs_coefficients_rhs_and_bounds_use_the_same_fraction_format() {
        let path = TempMps(std::env::temp_dir().join(format!(
            "metatorio-mps-fractions-{}.mps",
            std::process::id()
        )));
        let defs = [
            variable().min(0.125).max(0.125),
            variable().min(-0.25).max(0.875),
            variable().max(0.625),
        ];
        let rows = [ParsedRow {
            is_equality: true,
            rhs: -0.375,
            terms: vec![(0, -0.1), (1, 1.)],
        }];
        write_mps(&path.0, &defs, &[(1, 0.75)], &rows).unwrap();
        let text = std::fs::read_to_string(&path.0).unwrap();
        for line in [
            "    X0  R0  -3602879701896397/36028797018963968",
            "    X1  OBJ  3/4",
            "    RHS  R0  -3/8",
            " FX BND  X0  1/8",
            " LO BND  X1  -1/4",
            " UP BND  X1  7/8",
            " UP BND  X2  5/8",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} missing in {text}");
        }
    }

    #[test]
    fn invalid_bounds_cannot_disappear_as_unbounded_sides() {
        let path = TempMps(
            std::env::temp_dir().join(format!("metatorio-mps-invalid-{}.mps", std::process::id())),
        );
        for def in [
            variable().max(f64::NAN),
            variable().min(0.).max(f64::NEG_INFINITY),
            variable().min(f64::NAN),
            variable().min(f64::INFINITY),
        ] {
            assert!(write_mps(&path.0, &[def], &[], &[]).is_err());
        }
    }

    #[test]
    fn write_mps_emits_standard_bounds_for_fixed_free_and_half_bounded_vars() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("metatorio-mps-bounds-{}.mps", std::process::id()));
        let defs = vec![
            variable().min(3.0).max(3.0),  // FX
            variable(),                    // FR (-inf..+inf)
            variable().max(5.0),           // FR + UP (-inf..5)
            variable().min(1.0).max(10.0), // LO + UP
        ];
        let rows = vec![ParsedRow {
            is_equality: false,
            rhs: 10.0,
            terms: vec![(0, 1.0), (1, 1.0), (2, 1.0), (3, 1.0)],
        }];
        write_mps(&path, &defs, &[(1, 1.0)], &rows).expect("write_mps");
        let text = std::fs::read_to_string(&path).expect("read mps");
        let _ = std::fs::remove_file(&path);

        assert!(text.contains(" FX BND  X0  "), "{text}");
        assert!(text.contains(" FR BND  X1\n"), "{text}");
        assert!(text.contains(" FR BND  X2\n"), "{text}");
        assert!(text.contains(" UP BND  X2  "), "{text}");
        assert!(text.contains(" LO BND  X3  "), "{text}");
        assert!(text.contains(" UP BND  X3  "), "{text}");
        assert!(!text.contains("-inf"), "MPS 不应出现字面量 -inf:\n{text}");
    }
}
