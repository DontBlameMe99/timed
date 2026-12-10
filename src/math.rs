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

    /// Division is the one place a tick could panic on a hostile clock or
    /// duration, so the zero and overflow cases return zero and every other
    /// pair matches truncated division exactly.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn division_matches_the_wide_oracle() {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = (any::<i64>(), any::<i64>());
        TestRunner::default()
            .run(&strategy, |(value, divisor)| {
                let wide_value = i128::from(value);
                let wide_divisor = i128::from(divisor);
                let bad = divisor == 0 || (value == i64::MIN && divisor == -1);
                if bad {
                    prop_assert_eq!(quotient(value, divisor), 0);
                    prop_assert_eq!(remainder(value, divisor), 0);
                } else {
                    let expected_q = i64::try_from(
                        wide_value.checked_div(wide_divisor).unwrap_or(0),
                    )
                    .unwrap_or(0);
                    let expected_r = i64::try_from(
                        wide_value.checked_rem(wide_divisor).unwrap_or(0),
                    )
                    .unwrap_or(0);
                    prop_assert_eq!(quotient(value, divisor), expected_q);
                    prop_assert_eq!(remainder(value, divisor), expected_r);
                    prop_assert_eq!(
                        wide_value,
                        i128::from(expected_q)
                            .saturating_mul(wide_divisor)
                            .saturating_add(i128::from(expected_r))
                    );
                }
                Ok(())
            })
            .expect("division property");
    }
}
