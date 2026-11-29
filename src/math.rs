//! Integer division that cannot panic or overflow.

/// Integer division that returns 0 when `divisor` is zero or when `value` is
/// `i64::MIN` and `divisor` is `-1`, the only overflowing division.
#[must_use]
pub fn quotient(value: i64, divisor: i64) -> i64 {
    value.checked_div(divisor).unwrap_or(0)
}

/// Integer remainder that returns 0 when `divisor` is zero or when `value` is
/// `i64::MIN` and `divisor` is `-1`, the only overflowing division.
#[must_use]
pub fn remainder(value: i64, divisor: i64) -> i64 {
    value.checked_rem(divisor).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotient_returns_zero_for_zero_divisor() {
        assert_eq!(quotient(7, 0), 0);
    }

    #[test]
    fn quotient_returns_zero_for_overflowing_division() {
        assert_eq!(quotient(i64::MIN, -1), 0);
    }

    #[test]
    fn remainder_returns_zero_for_zero_divisor() {
        assert_eq!(remainder(7, 0), 0);
    }

    #[test]
    fn remainder_returns_zero_for_overflowing_division() {
        assert_eq!(remainder(i64::MIN, -1), 0);
    }
}
