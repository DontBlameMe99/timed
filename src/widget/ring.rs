use std::f64::consts::TAU;
use std::fs;
use std::path::Path;
use std::process;

use noctalia_rs::{Context, Op};
use serde_json::Value;

use super::Widget;
use super::label::{color, count_text};
use crate::file;
use crate::timer::Timer;

const RING_SIZE: u32 = 26;
const RING_VIEWBOX: u32 = 40;
const RING_RADIUS: u32 = 16;
const RING_STROKE: u32 = 4;
const ARC_FALLBACK: &str = "#CBA6F7";
const TRACK_FALLBACK: &str = "#4C4F69";
pub(super) const RING_STEPS: u16 = 200;

pub(super) struct Ring<'a> {
    pub(super) timer: Option<&'a Timer>,
    pub(super) count: usize,
    pub(super) show_count: bool,
    pub(super) badge: &'a str,
}

impl Ring<'_> {
    fn values<'a>(
        &self,
        ctx: &'a Context,
    ) -> (&'a str, &'a str, &'a str, u16, Option<usize>) {
        let now = ctx.now_ms;
        let role = self.badge;
        let step = self
            .timer
            .filter(|timer| timer.seconds > 0)
            .map_or(RING_STEPS, |timer| {
                timer.fraction_step_ms(timer.remaining_ms(now), RING_STEPS)
            });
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

fn count_markup(font: &str, arc: &str, count: Option<&str>) -> String {
    count.map_or_else(String::new, |total| {
        let size = if total.len() > 1 { 16 } else { 19 };
        format!(
            "<text x=\"20\" y=\"26\" text-anchor=\"middle\" font-family=\"{}\" font-size=\"{size}\" font-weight=\"bold\" fill=\"{arc}\">{total}</text>",
            xml_escape(font)
        )
    })
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl Widget {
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

fn ring_path<'a>(ctx: &Context, widget: &'a mut Widget) -> Option<&'a Path> {
    if widget.path.is_none() {
        // Every bar helper shares one data directory. Output name and pid keep two bars
        // starting in the same millisecond from naming the same file.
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

pub(super) fn cleanup(widget: &mut Widget) {
    if let Some(path) = widget.path.take() {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_markup_escapes_sanitizes_and_caps_the_count() {
        assert_eq!(xml_escape("a&b\"<c>"), "a&amp;b&quot;&lt;c&gt;");
        assert_eq!(sanitize("DP-1-1700"), "DP-1-1700");
        assert_eq!(sanitize("a b/c"), "a_b_c");
        assert_eq!(count_text(1), "1");
        assert_eq!(count_text(9), "9");
        assert_eq!(count_text(10), "9+");
    }
}
