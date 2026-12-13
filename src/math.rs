#[must_use]
pub const fn quotient(value: i64, divisor: i64) -> i64 {
    match value.checked_div(divisor) {
        Some(result) => result,
        None => 0,
    }
}

#[must_use]
pub const fn remainder(value: i64, divisor: i64) -> i64 {
    match value.checked_rem(divisor) {
        Some(result) => result,
        None => 0,
    }
}
