use std::mem;

use noctalia_rs::Context;
use serde_json::Value;

use crate::timer::{self, Timer};

#[derive(Default)]
pub struct Redraw<T> {
    shown: Vec<T>,
    filling: Vec<T>,
}

impl<T> Redraw<T> {
    /// A cache for a picture these tokens already describe, which is how a
    /// cache starts when its first pass builds rather than reuses.
    #[must_use]
    pub const fn showing(shown: Vec<T>) -> Self {
        Self {
            shown,
            filling: Vec::new(),
        }
    }
    /// The buffer this pass fills, cleared and ready for its tokens.
    pub fn begin(&mut self) -> &mut Vec<T> {
        self.filling.clear();
        &mut self.filling
    }
}

impl<T: PartialEq> Redraw<T> {
    pub fn unchanged(&mut self) -> bool {
        if self.filling == self.shown {
            return true;
        }
        mem::swap(&mut self.shown, &mut self.filling);
        false
    }
}

/// The validity window a render cache keeps: `valid` is whether the
/// picture on screen still stands, `valid_until` is when it next moves
/// (`None` means time alone moves nothing), `last_now` the last pass clock.
#[derive(Default)]
pub struct Gate {
    pub valid: bool,
    pub valid_until: Option<i64>,
    pub last_now: Option<i64>,
}

impl Gate {
    /// Forgets the picture on screen.
    pub const fn invalidate(&mut self) {
        self.valid = false;
    }

    /// Whether this pass can skip recording tokens: the picture stands
    /// and the clock is inside the recorded window. `valid` is only set
    /// after recording, which also sets the deadline and last clock.
    /// Both caches keep that invariant, so the `None` arms are
    /// unreachable while `valid` holds.
    #[must_use]
    pub fn window_open(&self, now: i64) -> bool {
        self.valid
            && self.last_now.is_none_or(|last| now >= last)
            && self.valid_until.is_none_or(|until| now < until)
    }
}

/// Stores `value` when it differs, and says whether it changed.
pub fn sync<T: PartialEq + Clone>(
    slot: &mut Option<T>,
    value: Option<&T>,
) -> bool {
    if slot.as_ref() == value {
        return false;
    }
    *slot = value.cloned();
    true
}
/// The three values a cache keeps to remember the published timer list.
///
/// The host either bumps a revision whenever the list changes, or sends no
/// revision at all and leaves the reader to compare the list itself. The
/// revision, the compared list, and the timers parsed out of it only make sense
/// together, so a cache holds all three and one method moves them.
pub struct PublishedCache<'a> {
    pub revision: &'a mut Option<i64>,
    pub state: &'a mut Option<Value>,
    pub timers: &'a mut Vec<Timer>,
}

impl PublishedCache<'_> {
    pub fn follow(self, ctx: &Context) -> bool {
        let revision = timer::state_revision(ctx);
        let changed = match (*self.revision, revision) {
            (Some(previous), Some(current)) => previous != current,
            _ => {
                self.state.as_ref() != ctx.state.get("timers")
                    || (self.revision.is_some() && revision.is_none())
            }
        };
        if changed {
            *self.revision = revision;
            *self.state = revision
                .is_none()
                .then(|| ctx.state.get("timers").cloned())
                .flatten();
            timer::list_into(ctx, self.timers);
        } else if self.revision.is_none() && revision.is_some() {
            // A revision appearing over the same list adopts without a
            // redraw, so later passes stop comparing the kept list.
            *self.revision = revision;
            *self.state = None;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_context;

    #[test]
    fn published_follow_counts_a_disappearing_revision_as_a_change() {
        let listed = json!({ "timers": [{
            "id": "one",
            "seconds": 60,
            "label": "1m",
            "paused": false,
            "endsAt": 60_000,
        }] });
        let mut revision: Option<i64> = None;
        let mut state: Option<Value> = None;
        let mut timers: Vec<Timer> = Vec::new();
        for (current, expected) in [
            (Some(1), true),
            (Some(1), false),
            (None, true),
            (None, false),
        ] {
            let host = current.map_or_else(
                || json!({}),
                |value| json!({ "timed_state_version": value }),
            );
            let ctx = test_context::context(
                "render",
                json!({}),
                listed.clone(),
                host,
            );
            let changed = PublishedCache {
                revision: &mut revision,
                state: &mut state,
                timers: &mut timers,
            }
            .follow(&ctx);
            assert_eq!(changed, expected);
        }
    }

    /// A revision appearing over the same list is adopted without counting
    /// as a change, and the kept list is dropped from then on.
    #[test]
    fn published_follow_adopts_an_appearing_revision() {
        let listed = json!({ "timers": [{
            "id": "one",
            "seconds": 60,
            "label": "1m",
            "paused": false,
            "endsAt": 60_000,
        }] });
        let mut revision: Option<i64> = None;
        let mut state: Option<Value> = None;
        let mut timers: Vec<Timer> = Vec::new();
        let ctx = test_context::context(
            "render",
            json!({}),
            listed.clone(),
            json!({}),
        );
        assert!(
            PublishedCache {
                revision: &mut revision,
                state: &mut state,
                timers: &mut timers,
            }
            .follow(&ctx)
        );
        assert!(state.is_some());
        let ctx = test_context::context(
            "render",
            json!({}),
            listed,
            json!({ "timed_state_version": 1 }),
        );
        assert!(
            !PublishedCache {
                revision: &mut revision,
                state: &mut state,
                timers: &mut timers,
            }
            .follow(&ctx)
        );
        assert_eq!(revision, Some(1));
        assert!(state.is_none());
    }
}
