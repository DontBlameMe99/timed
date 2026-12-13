mod format;
mod parse;
mod schedule;

use crate::math::quotient;

pub use self::format::{approx, approx_detailed, clock, human};
pub use self::parse::{parse, split};
pub use self::schedule::{approx_detailed_token_ms, approx_token_ms};
pub(crate) use self::schedule::{
    next_coarse_change_ms, next_detailed_change_ms,
};

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
pub const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;
const MONTH: i64 = 30 * DAY;
const YEAR: i64 = 365 * DAY;
const DAYS_PER_YEAR: i64 = quotient(YEAR, DAY);
const DAYS_PER_MONTH: i64 = quotient(MONTH, DAY);
const DAYS_PER_WEEK: i64 = quotient(WEEK, DAY);
/// Bound every creation path enforces. It keeps parsed input clear of overflow
/// and the packed `schedule` tokens injective.
pub(crate) const MAX_SECONDS: i64 = 100 * YEAR;

pub const WITHIN_A_DAY_MS: i64 = DAY.saturating_sub(1).saturating_mul(1_000);
