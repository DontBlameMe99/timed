//! The pair of buffers a render cache compares to decide whether a pass would
//! draw the same picture again.
//!
//! Every view is rebuilt from scratch on each event, but events arrive far more
//! often than the picture changes: one per tick, one per keystroke. The cheap
//! answer is to remember, for everything drawn, the few numbers that decided
//! it, then compare the numbers this pass would draw with the ones behind the
//! picture on screen. Two buffers keep that comparison allocation-free: a pass
//! fills the spare buffer while the other keeps the numbers the visible picture
//! was built from, and a miss swaps the two instead of copying.
//!
//! A cache keeps its own other fields, and its own rule for when a change of
//! state or settings forces a redraw. Two pieces live here: the two-buffer
//! compare and swap, which is generic over the tokens because the panel and the
//! widget count in `u64` while the launcher's rows also carry a "runs past a
//! day" flag, and the check that follows the published timer list, which the
//! widget and the panel run before they look at their tokens. The launcher's
//! row cache keeps its own variant of that check, because it holds the list
//! even while a revision answers for it; see `launcher::rows`.

use std::mem;

use noctalia_rs::Context;
use serde_json::Value;

use crate::timer::{self, Timer};

/// The tokens that decided the drawn picture, plus the buffer the current pass
/// fills.
#[derive(Default)]
pub struct Redraw<T> {
    /// The tokens behind the picture that is on screen.
    shown: Vec<T>,
    /// The buffer this pass fills.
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
    /// Whether this pass would draw exactly what is already on screen.
    ///
    /// A miss makes this pass's tokens the picture, so the next pass compares
    /// against what this one drew.
    pub fn unchanged(&mut self) -> bool {
        if self.filling == self.shown {
            return true;
        }
        mem::swap(&mut self.shown, &mut self.filling);
        false
    }
}

/// The three values a cache keeps to remember the published timer list.
///
/// The host either bumps a revision whenever the list changes, or sends no
/// revision at all and leaves the reader to compare the list itself. The
/// revision, the compared list, and the timers parsed out of it only make sense
/// together, so a cache holds all three and one method moves them.
pub struct PublishedCache<'a> {
    /// The revision the last pass saw, when the host sends one.
    pub revision: &'a mut Option<i64>,
    /// The compared list, kept only while no revision answers for it.
    pub state: &'a mut Option<Value>,
    /// The timers parsed from the last list that changed.
    pub timers: &'a mut Vec<Timer>,
}

impl PublishedCache<'_> {
    /// Follows the published timer list, and says whether it changed since the
    /// last pass.
    ///
    /// The change is the revision, when both passes have one, and the list
    /// itself otherwise. A revision that disappears counts as a change even
    /// when the list reads the same, because a cache stops keeping the list
    /// while a revision answers for it, so it has nothing left to compare
    /// against.
    ///
    /// A change moves the revision, the kept list, and the parsed timers
    /// together.
    pub fn follow(self, ctx: &Context) -> bool {
        let state = ctx.state.get("timers");
        let revision = timer::state_revision(ctx);
        let changed = match (*self.revision, revision) {
            (Some(previous), Some(current)) => previous != current,
            _ => {
                self.state.as_ref() != state
                    || (self.revision.is_some() && revision.is_none())
            }
        };
        if changed {
            *self.revision = revision;
            *self.state = revision.is_none().then(|| state.cloned()).flatten();
            timer::list_into(ctx, self.timers);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use proptest::test_runner::TestRunner;
    use proptest::{collection, option};
    use serde_json::json;

    use super::*;
    use crate::test_context;

    /// A cache pass that draws the same tokens twice must hit the second
    /// time (#22, #39): the first pass records them, the repeat compares
    /// equal, and any different list misses exactly once.
    #[test]
    fn redraw_converges_on_the_second_identical_pass() {
        let strategy = (
            collection::vec(any::<u64>(), 0..6),
            collection::vec(any::<u64>(), 0..6),
        );
        TestRunner::default()
            .run(&strategy, |(first, second)| {
                let mut cache: Redraw<u64> = Redraw::default();
                cache.begin().extend(first.iter().copied());
                prop_assert_eq!(cache.unchanged(), first.is_empty());
                cache.begin().extend(first.iter().copied());
                prop_assert!(cache.unchanged());
                cache.begin().extend(second.iter().copied());
                prop_assert_eq!(cache.unchanged(), first == second);
                cache.begin().extend(second.iter().copied());
                prop_assert!(cache.unchanged());
                Ok(())
            })
            .expect("redraw property");
    }

    /// Caches went stale when the host stopped sending a revision (#39):
    /// while a revision answers for the list the cache keeps no copy, so a
    /// revision that disappears must count as a change even when the list
    /// reads the same, and the kept copy takes over from there.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn published_follow_matches_the_revision_or_list_rule() {
        let step = (option::of(-2_i64..2), 0_u8..4);
        let strategy = collection::vec(step, 0..8);
        TestRunner::default()
            .run(&strategy, |steps| {
                let mut revision: Option<i64> = None;
                let mut state: Option<Value> = None;
                let mut timers: Vec<Timer> = Vec::new();
                let mut model_revision: Option<i64> = None;
                let mut model_state: Option<Value> = None;
                let mut model_timers: Vec<Timer> = Vec::new();
                for (current_revision, label) in &steps {
                    let listed = json!({ "timers": [{
                        "id": label.to_string(),
                        "seconds": 60,
                        "label": "1m",
                        "paused": false,
                        "endsAt": 60_000,
                    }] });
                    let host = current_revision.as_ref().map_or_else(|| json!({}), |revision_value| json!({ "timed_state_version": revision_value }));
                    let ctx = test_context::context(
                        "render",
                        json!({}),
                        listed.clone(),
                        host,
                    );
                    let expected = match (model_revision, *current_revision) {
                        (Some(previous), Some(current)) => previous != current,
                        _ => {
                            model_state.as_ref() != Some(&listed["timers"])
                                || (model_revision.is_some()
                                    && current_revision.is_none())
                        }
                    };
                    if expected {
                        model_revision = *current_revision;
                        model_state = current_revision
                            .is_none()
                            .then(|| listed["timers"].clone());
                        model_timers = serde_json::from_value(
                            listed["timers"].clone(),
                        )
                        .expect("timers");
                    }
                    let changed = PublishedCache {
                        revision: &mut revision,
                        state: &mut state,
                        timers: &mut timers,
                    }
                    .follow(&ctx);
                    prop_assert_eq!(changed, expected);
                    prop_assert_eq!(&revision, &model_revision);
                    prop_assert_eq!(&state, &model_state);
                    prop_assert_eq!(&timers, &model_timers);
                }
                Ok(())
            })
            .expect("published follow property");
    }
}
