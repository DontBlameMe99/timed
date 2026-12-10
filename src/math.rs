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
