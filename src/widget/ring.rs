//! The progress ring the widget draws: the picture it builds, the markup it and
//! the count badge are written with, the file that picture lives in, and the
//! ops that put it on the bar.

use std::f64::consts::TAU;
use std::fs;
use std::path::Path;
use std::process;

use noctalia_rs::{Context, Op};
use serde_json::Value;

use super::Widget;
use super::label::{badge_role, color, count_text};
use crate::file;
use crate::timer::Timer;
use crate::urgency::Colors;

const RING_SIZE: u32 = 26;
const RING_VIEWBOX: u32 = 40;
const RING_RADIUS: u32 = 16;
const RING_STROKE: u32 = 4;
const ARC_FALLBACK: &str = "#CBA6F7";
const TRACK_FALLBACK: &str = "#4C4F69";
/// The arc is redrawn in `1 / RING_STEPS` of the circle. At 26 px that is a
/// third of a pixel, so quantizing saves the file write without a visible
/// change.
pub(super) const RING_STEPS: u16 = 200;

pub(super) struct Ring<'a> {
    pub(super) timer: Option<&'a Timer>,
    pub(super) count: usize,
    pub(super) show_count: bool,
    pub(super) colors: &'a Colors,
}

impl Ring<'_> {
    /// The drawn values as borrows from the context, so a pass whose
    /// picture did not move allocates nothing to find that out.
    fn values<'a>(
        &self,
        ctx: &'a Context,
    ) -> (&'a str, &'a str, &'a str, u16, Option<usize>) {
        let now = ctx.now_ms;
        let role = badge_role(self.timer, now, self.colors);
        let step = self
            .timer
            .filter(|timer| timer.seconds > 0)
            .map_or(RING_STEPS, |timer| timer.fraction_step(now, RING_STEPS));
        // Capped where the badge text caps, so 10 and 11 timers, which
        // both read "9+", share one picture instead of rewriting the file.
        let count = self.show_count.then_some(self.count.min(10));
        (
            color(ctx, role, ARC_FALLBACK),
            color(ctx, "outline_variant", TRACK_FALLBACK),
            ctx.setting("shell.font_family")
                .and_then(Value::as_str)
                .unwrap_or("sans-serif"),
            step,
            count,
        )
    }
}

/// What the ring draws. Keeping it lets a render with the same picture skip
/// the file write.
#[derive(Debug, PartialEq)]
pub(super) struct Picture {
    arc: String,
    track: String,
    font: String,
    step: u16,
    count: Option<usize>,
}

impl Picture {
    fn svg(&self) -> String {
        let circumference = TAU * f64::from(RING_RADIUS);
        let fraction = f64::from(self.step) / f64::from(RING_STEPS);
        let offset = circumference * (1.0 - fraction);
        let count = count_markup(
            &self.font,
            &self.arc,
            self.count.map(count_text).as_deref(),
        );
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{RING_VIEWBOX}\" height=\"{RING_VIEWBOX}\" viewBox=\"0 0 {RING_VIEWBOX} {RING_VIEWBOX}\">\
             <circle cx=\"20\" cy=\"20\" r=\"{RING_RADIUS}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{RING_STROKE}\"/>\
             <circle cx=\"20\" cy=\"20\" r=\"{RING_RADIUS}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{RING_STROKE}\" stroke-dasharray=\"{circumference:.2}\" stroke-dashoffset=\"{offset:.2}\" stroke-linecap=\"round\" transform=\"rotate(-90 20 20)\"/>\
             {count}</svg>",
            self.track, self.arc
        )
    }
}

impl Picture {
    #[expect(
        clippy::too_many_arguments,
        reason = "the five values a picture is compared by"
    )]
    fn matches(
        &self,
        arc: &str,
        track: &str,
        font: &str,
        step: u16,
        count: Option<usize>,
    ) -> bool {
        self.arc == arc
            && self.track == track
            && self.font == font
            && self.step == step
            && self.count == count
    }
}

/// The count badge as SVG text, or nothing when the ring shows no count.
///
/// Its coordinates sit on the same centre and inside the same view box as the
/// circles above, so they move with [`RING_VIEWBOX`] and the ring geometry.
fn count_markup(font: &str, arc: &str, count: Option<&str>) -> String {
    count.map_or_else(String::new, |total| {
        // Two characters need a smaller face to clear the ring stroke.
        let size = if total.len() > 1 { 16 } else { 19 };
        format!(
            "<text x=\"20\" y=\"26\" text-anchor=\"middle\" font-family=\"{}\" font-size=\"{size}\" font-weight=\"bold\" fill=\"{arc}\">{total}</text>",
            xml_escape(font)
        )
    })
}

/// A font name safe to put in an attribute of the ring markup.
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl Widget {
    /// Writes the ring file when the picture moved and shows the image. It
    /// returns false when the file cannot be written, so the caller draws the
    /// text tree instead.
    #[expect(
        clippy::too_many_arguments,
        reason = "the context, the render spec, and the op sink"
    )]
    pub(super) fn write_ring(
        &mut self,
        ctx: &Context,
        ring: &Ring<'_>,
        ops: &mut Vec<Op>,
    ) -> bool {
        let (arc, track, font, step, count) = ring.values(ctx);
        if self.ring.as_ref().is_some_and(|picture| {
            picture.matches(arc, track, font, step, count)
        }) {
            self.show_image(ctx, ops);
            return true;
        }
        let picture = Picture {
            arc: arc.to_owned(),
            track: track.to_owned(),
            font: font.to_owned(),
            step,
            count,
        };
        if !write_ring_file(ctx, self, &picture.svg()) {
            return false;
        }
        self.ring = Some(picture);
        self.show_image(ctx, ops);
        true
    }

    fn show_image(&mut self, ctx: &Context, ops: &mut Vec<Op>) {
        if self.image_set {
            return;
        }
        let path = ring_path(ctx, self).map_or_else(String::new, |path| {
            path.to_string_lossy().into_owned()
        });
        ops.push(Op::BarImage {
            path,
            preserve: true,
            width: RING_SIZE,
            height: RING_SIZE,
        });
        self.image_set = true;
    }
}

fn write_ring_file(ctx: &Context, widget: &mut Widget, svg: &str) -> bool {
    ring_path(ctx, widget)
        .is_some_and(|path| file::write_atomic(path, svg).is_ok())
}

/// The ring file keeps the name it got on the first render, so the image op
/// always points at the same file.
fn ring_path<'a>(ctx: &Context, widget: &'a mut Widget) -> Option<&'a Path> {
    if widget.path.is_none() {
        // Each bar runs its helper with the same data directory. When the
        // output name is unavailable at load, a clock alone can name the
        // same file for two processes starting in the same millisecond.
        let name = format!(
            "{}-{}-{}",
            ctx.bar_output_name().unwrap_or("bar"),
            process::id(),
            ctx.now_ms
        );
        widget.path =
            Some(ctx.data_dir.join(format!("ring-{}.svg", sanitize(&name))));
    }
    widget.path.as_deref()
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric()
                || character == '_'
                || character == '-'
            {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// Removes the ring file this helper wrote, so the shared data directory does
/// not collect one file per bar per session.
pub(super) fn cleanup(widget: &mut Widget) {
    if let Some(path) = widget.path.take() {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escape_matches_plugin_output() {
        assert_eq!(xml_escape("a&b\"<c>"), "a&amp;b&quot;&lt;c&gt;");
    }

    #[test]
    fn sanitize_keeps_safe_name_characters() {
        assert_eq!(sanitize("DP-1-1700"), "DP-1-1700");
        assert_eq!(sanitize("a b/c"), "a_b_c");
    }

    /// Output names come from the host (#33): whatever a bar is called, the
    /// ring file name stays one safe filename component per character.
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn sanitize_is_idempotent_and_keeps_the_char_count() {
        use proptest::collection;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = collection::vec(any::<char>(), 0..24)
            .prop_map(|chars| chars.into_iter().collect::<String>());
        TestRunner::default()
            .run(&strategy, |name| {
                let cleaned = sanitize(&name);
                prop_assert_eq!(sanitize(&cleaned), cleaned.as_str());
                prop_assert_eq!(cleaned.chars().count(), name.chars().count());
                let safe = cleaned.chars().all(|character| {
                    character.is_ascii_alphanumeric()
                        || character == '_'
                        || character == '-'
                });
                prop_assert!(safe);
                Ok(())
            })
            .expect("sanitize property");
    }

    /// Font names come from the host and land in an XML attribute: escapes
    /// must cover exactly the attribute breakers, nothing else (#15).
    #[test]
    #[expect(
        clippy::excessive_nesting,
        reason = "the property closure branches on generated cases"
    )]
    fn xml_escape_covers_exactly_the_attribute_breakers() {
        use proptest::collection;
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let strategy = collection::vec(any::<char>(), 0..24)
            .prop_map(|chars| chars.into_iter().collect::<String>());
        TestRunner::default()
            .run(&strategy, |text| {
                let mut expected = String::new();
                for character in text.chars() {
                    match character {
                        '&' => expected.push_str("&amp;"),
                        '"' => expected.push_str("&quot;"),
                        '<' => expected.push_str("&lt;"),
                        '>' => expected.push_str("&gt;"),
                        other => expected.push(other),
                    }
                }
                prop_assert_eq!(xml_escape(&text), expected);
                Ok(())
            })
            .expect("xml escape property");
    }
}
