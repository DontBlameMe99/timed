//! Integer division that cannot panic or overflow.

/// Integer division that returns 0 when `divisor` is zero or when `value` is
/// `i64::MIN` and `divisor` is `-1`, the only overflowing division.
#[must_use]
pub const fn quotient(value: i64, divisor: i64) -> i64 {
    match value.checked_div(divisor) {
        Some(result) => result,
        None => 0,
    }
}

/// Integer remainder that returns 0 when `divisor` is zero or when `value` is
/// `i64::MIN` and `divisor` is `-1`, the only overflowing division.
#[must_use]
pub const fn remainder(value: i64, divisor: i64) -> i64 {
    match value.checked_rem(divisor) {
        Some(result) => result,
        None => 0,
    }
}
