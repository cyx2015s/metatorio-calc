//! Interrupt HiGHS at its own simplex and IPM checkpoints. Presolve may
//! still take time. A cancelled answer is never returned, even if the
//! optimality check finished before the next checkpoint.

use super::{CancellationToken, check_cancelled, current_token};
use crate::lp_model::ResolutionError;
use highs::{Model, SolvedModel};
use highs_sys::{
    Highs_setCallback, Highs_startCallback, HighsCallbackDataIn, HighsCallbackDataOut, STATUS_OK,
    kHighsCallbackIpmInterrupt, kHighsCallbackSimplexInterrupt,
};
use std::ffi::{c_char, c_int, c_void};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

// No allocation, unwinding, TLS access or locks on solver threads.
unsafe extern "C" fn interrupt(
    _: c_int,
    _: *const c_char,
    _: *const HighsCallbackDataOut,
    input: *mut HighsCallbackDataIn,
    flag: *mut c_void,
) {
    if input.is_null() || flag.is_null() {
        return;
    }
    // SAFETY: run_with_token retains the shared atomic throughout this run.
    // HiGHS supplies writable input for the duration of this callback.
    unsafe {
        if (*flag.cast::<AtomicBool>()).load(Ordering::Relaxed) {
            (*input).user_interrupt = 1;
        }
    }
}

fn run_with_token(
    mut model: Model,
    token: &CancellationToken,
) -> Result<SolvedModel, ResolutionError> {
    let flag = Arc::as_ptr(&token.0).cast_mut().cast::<c_void>();
    // SAFETY: the model is owned by this call and does not escape with a
    // borrowed flag. All HiGHS worker callbacks are synchronous with run().
    // Every error path drops the native instance before returning.
    let installed = unsafe {
        let ptr = model.as_mut_ptr();
        Highs_setCallback(ptr, Some(interrupt), flag) == STATUS_OK
            && Highs_startCallback(ptr, kHighsCallbackSimplexInterrupt) == STATUS_OK
            && Highs_startCallback(ptr, kHighsCallbackIpmInterrupt) == STATUS_OK
    };
    if !installed {
        return Err(ResolutionError::Other("HiGHS callback setup failed"));
    }
    let mut solved = run(model)?;
    // SAFETY: If the model is cached, it may be used by a later request.
    // setCallback clears existing subscriptions. Keep a valid function
    // pointer because the C wrapper can call it without a null check.
    let reset =
        unsafe { Highs_setCallback(solved.as_mut_ptr(), Some(interrupt), std::ptr::null_mut()) };
    if reset != STATUS_OK {
        return Err(ResolutionError::Other("HiGHS callback reset failed"));
    }
    Ok(solved)
}

fn run(model: Model) -> Result<SolvedModel, ResolutionError> {
    model
        .try_solve()
        .map_err(|e| ResolutionError::Str(format!("HiGHS: {e:?}")))
}

pub(crate) fn run_highs(model: Model) -> Result<SolvedModel, ResolutionError> {
    let Some(token) = current_token() else {
        return run(model);
    };
    check_cancelled().map_err(ResolutionError::Str)?;
    let result = run_with_token(model, &token);
    check_cancelled().map_err(ResolutionError::Str)?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use highs::{ColProblem, HighsModelStatus, Sense};

    #[test]
    fn native_interrupt_reaches_simplex_and_does_not_leak_into_a_warm_run() {
        let mut pb = ColProblem::new();
        let rows = (0..256).map(|_| pb.add_row(1.0..)).collect::<Vec<_>>();
        for (i, &r) in rows.iter().enumerate() {
            pb.add_column(1., 0.0.., [(r, 1.), (rows[(i + 1) % rows.len()], 0.25)]);
        }
        let mut model = pb.optimise(Sense::Minimise);
        model.make_quiet();
        model.set_option("presolve", "off");
        model.set_option("solver", "simplex");
        // Bypass the entry check to exercise the actual native callback.
        let token = CancellationToken::default();
        token.cancel();
        let stopped = run_with_token(model, &token).unwrap();
        assert_eq!(stopped.status(), HighsModelStatus::ReachedInterrupt);
        let resumed = run_highs(Model::from(stopped)).unwrap();
        assert_eq!(resumed.status(), HighsModelStatus::Optimal);
        assert!((resumed.objective_value() - 204.8).abs() < 1e-8);
    }
}
