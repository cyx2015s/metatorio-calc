//! SoPlex's rational MPS reader accepts integer and numerator/denominator
//! tokens. A decimal that round-trips through an f64 parser can still define
//! a different rational number and break two otherwise identical equalities.
use crate::lp_model::ResolutionError;
use std::fmt::Write as _;

// 2^1024 through 2^1074 don't fit in f64. Start with the exact decimal
// integer 2^1023, then multiply once by at most 2^51. A digit plus carry
// is always less than 10 * 2^51. Only very small coefficients take this path.
#[cold]
fn large_denominator(out: &mut String, shift: u32) -> std::fmt::Result {
    debug_assert!((1024..=1074).contains(&shift));
    let mut digits = format!("{:.0}", 2_f64.powi(1023)).into_bytes();
    let mut carry = 0;
    for digit in digits.iter_mut().rev() {
        let n = (u64::from(*digit - b'0') << (shift - 1023)) + carry;
        *digit = b'0' + (n % 10) as u8;
        carry = n / 10;
    }
    if carry != 0 {
        write!(out, "{carry}")?;
    }
    out.push_str(std::str::from_utf8(&digits).expect("decimal digits"));
    Ok(())
}

pub(super) fn write_number(out: &mut String, value: f64) -> Result<(), ResolutionError> {
    if !value.is_finite() {
        return Err(ResolutionError::Other("non-finite SoPlex MPS coefficient"));
    }
    let result = if value.fract() == 0. {
        if value.abs() < (1_u64 << 63) as f64 {
            write!(out, "{}", value as i64)
        } else {
            // This is already an exact integer. Avoid exponent notation.
            write!(out, "{value:.0}")
        }
    } else {
        let bits = value.abs().to_bits();
        let exponent = (bits >> 52) as u32;
        // Subnormal numbers have no implicit leading bit and share the
        // exponent of the smallest normal number.
        let mantissa = (u64::from(exponent != 0) << 52) | (bits & ((1_u64 << 52) - 1));
        let common = mantissa.trailing_zeros();
        let numerator = mantissa >> common;
        let shift = 1023 + 52 - exponent.max(1) - common;
        if value.is_sign_negative() {
            out.push('-');
        }
        match shift {
            1..=63 => write!(out, "{numerator}/{}", 1_u64 << shift),
            64..=127 => write!(out, "{numerator}/{}", 1_u128 << shift),
            128..=1023 => write!(out, "{numerator}/{:.0}", 2_f64.powi(shift as i32)),
            _ => write!(out, "{numerator}/").and_then(|()| large_denominator(out, shift)),
        }
    };
    result.map_err(|e| ResolutionError::Str(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_integer_and_denominator_beyond_u128() {
        let big = "1606938044258990275541962092341162602522202993782792835301376";
        for (input, expected) in [
            (0., "0".into()),
            (-0., "0".into()),
            (-3., "-3".into()),
            (2_f64.powi(200), big.to_owned()),
            (-2_f64.powi(-200), format!("-1/{big}")),
            (2_f64.powi(-64), format!("1/{}", 1_u128 << 64)),
            (2_f64.powi(-127), format!("1/{}", 1_u128 << 127)),
        ] {
            let mut text = String::new();
            write_number(&mut text, input).unwrap();
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn reject_nonfinite_coefficients() {
        for input in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(write_number(&mut String::new(), input).is_err());
        }
    }

    #[test]
    fn smallest_subnormal_and_largest_integer_fit_the_vendored_reader() {
        let denominator = concat!(
            "202402253307310618352495346718917307049556649764142118356901358027430339",
            "567995346891960383701437124495187077864316811911389808737385793476867013",
            "399940738509921517424276566361364466907742093216341239767678472745068562",
            "007483424692698618103355649159556340810056512358769552333414615230502532",
            "186327508646006263307707741093494784",
        );
        let mut token = String::new();
        write_number(&mut token, f64::from_bits(1)).unwrap();
        assert_eq!(token, format!("1/{denominator}"));

        for x in [-f64::MAX, -f64::from_bits((1_u64 << 53) - 1)] {
            let mut line = format!("    X{}  R{}  ", usize::MAX, usize::MAX);
            write_number(&mut line, x).unwrap();
            assert!(line.len() > 255 && line.len() < 400, "{line}");
        }
    }
}
