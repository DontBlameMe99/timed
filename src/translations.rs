//! User-facing strings, keyed by the ids the manifest and the entries
//! read.

const DURATION_TIMER: &str = "{duration} timer";
const INVALID_DURATION: &str = "Invalid duration";
const PAUSE: &str = "Pause";
const RESUME: &str = "Resume";
const STOP: &str = "Stop";
const TIMED: &str = "Timed";

pub const TRANSLATIONS: &[(&str, &str)] = &[
    ("notify.title", TIMED),
    ("notify.body", "{duration} timer finished"),
    ("bar.empty", "No timers"),
    ("bar.timer", DURATION_TIMER),
    ("bar.paused", "Paused - {time}"),
    ("settings.show_text.label", "Show time"),
    (
        "settings.show_text.description",
        "Show the estimated remaining time next to the ring.",
    ),
    (
        "settings.always_available.label",
        "Always available in launcher",
    ),
    (
        "settings.always_available.description",
        "Show timer suggestions in unprefixed launcher search, so 2h5m works without /timer.",
    ),
    ("settings.show_count.label", "Show count"),
    (
        "settings.show_count.description",
        "Show the number of timers inside the ring.",
    ),
    ("settings.show_progress.label", "Show progress ring"),
    (
        "settings.show_progress.description",
        "Draw a progress ring for the nearest timer.",
    ),
    ("settings.use_urgency_colors.label", "Timer colors"),
    (
        "settings.use_urgency_colors.description",
        "Switch the ring from the safe color to warning and urgent as the timer runs out.",
    ),
    ("settings.safe_color.label", "Safe color"),
    (
        "settings.safe_color.description",
        "Ring color while more than half the timer remains, or the only color when timer colors are off.",
    ),
    ("settings.warning_color.label", "Warning color"),
    (
        "settings.warning_color.description",
        "Ring color when half or less of the timer remains.",
    ),
    ("settings.urgent_color.label", "Urgent color"),
    (
        "settings.urgent_color.description",
        "Ring color when a fifth or less of the timer remains.",
    ),
    ("settings.idle_color.label", "Idle color"),
    (
        "settings.idle_color.description",
        "Ring color when no timers are running.",
    ),
    ("settings.hide_when_idle.label", "Hide when idle"),
    (
        "settings.hide_when_idle.description",
        "Hide the widget when no timers are running.",
    ),
    ("settings.color.primary", "Primary"),
    ("settings.color.secondary", "Secondary"),
    ("settings.color.tertiary", "Tertiary"),
    ("settings.color.error", "Error"),
    ("settings.color.on_surface", "Text"),
    ("settings.color.on_surface_variant", "Muted text"),
    ("panel.title", TIMED),
    ("panel.empty", "No timers running"),
    ("panel.timer", DURATION_TIMER),
    ("panel.ends_at", "Ends at {time}"),
    ("panel.paused_left", "Paused"),
    ("panel.pause", PAUSE),
    ("panel.resume", RESUME),
    ("panel.stop", STOP),
    ("panel.stop_all", "Stop all"),
    ("panel.placeholder", "Duration - e.g. 5m or 2.5h"),
    ("panel.start", "Start"),
    ("panel.invalid", INVALID_DURATION),
    ("panel.full", "Timer limit reached"),
    (
        "launcher.hint",
        "Try 1h5, 1y, 4s10h3m, 2.5h, or 5 for 5 minutes",
    ),
    ("launcher.start", "Start timer {time}"),
    ("launcher.start_new", "Start a new timer"),
    ("launcher.timer", DURATION_TIMER),
    ("launcher.message", "{duration} - {message}"),
    ("launcher.stop", STOP),
    ("launcher.pause", PAUSE),
    ("launcher.resume", RESUME),
    ("launcher.no_matching", "No timers here"),
    ("launcher.ends_at", "Ends at {time} - {duration}"),
    ("launcher.paused_at", "Paused - {duration} left"),
    ("launcher.stop_all", "Stop all timers"),
    ("launcher.one_timer", "1 timer"),
    ("launcher.active_count", "{count} timers"),
    ("launcher.invalid", INVALID_DURATION),
];
