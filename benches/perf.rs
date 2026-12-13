#![expect(
    clippy::too_many_lines,
    reason = "one small benchmark driver covers every real handler"
)]
#![expect(
    clippy::expect_used,
    reason = "the benchmark stops when setup or serialization fails"
)]
#![expect(
    clippy::absolute_paths,
    reason = "fully qualified standard calls keep the driver compact"
)]
#![expect(
    clippy::excessive_nesting,
    reason = "the driver mirrors nested host payloads"
)]
#![expect(clippy::print_stdout, reason = "the benchmark emits one JSON report")]

//! Stable-Rust performance harness for the real plugin handlers.
//!
//! Run one case per process so process-global caches start cold:
//! `cargo bench --bench perf -- --case widget_tick`.
//! `--timers N` sets the timer count. It defaults to 50, or 100 for service cases.

use std::env;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::process;
use std::sync::Arc;
use std::time::Instant;

use noctalia_rs::compat::Parts;
use noctalia_rs::{Context, Op, Result};
use serde_json::{Value, json};

const NOW: i64 = 1_800_000_000_000;
const MAX_BATCH: usize = 10_000;
const CASES: &[&str] = &[
    "widget_tick",
    "widget_redraw",
    "panel_tick",
    "panel_redraw",
    "launcher_list",
    "launcher_start",
    "service_tick",
    "service_commit",
];

#[derive(Debug)]
struct Config {
    case: String,
    timers: Option<usize>,
    samples: usize,
    warmup: usize,
    batch: usize,
    trace_steps: usize,
    snapshot: Option<PathBuf>,
    record: Option<PathBuf>,
}

#[derive(Debug, serde::Serialize)]
struct Stats {
    median: f64,
    p95: f64,
    p99: f64,
}

#[derive(Debug, serde::Serialize)]
struct Report {
    case: String,
    timers: usize,
    samples: usize,
    batch: usize,
    warmup: usize,
    stats: Stats,
    trace_hash: String,
    trace: Value,
}

/// One benchmark case, resolved once so the measured loop never matches
/// strings.
#[derive(Clone, Copy, PartialEq)]
enum Case {
    WidgetTick,
    WidgetRedraw,
    PanelTick,
    PanelRedraw,
    LauncherList,
    LauncherStart,
    ServiceTick,
    ServiceCommit,
}

type Handler = fn(&Context) -> Result<Vec<Op>>;
struct Harness {
    ctx: Context,
    dir: PathBuf,
    step: i64,
    kind: Case,
    handler: Handler,
    commit_id: &'static str,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Harness {
    fn new(case: &str, count: usize) -> Self {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".tmp")
            .join(format!("perf-{case}-{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("benchmark scratch directory");
        let base = if case.starts_with("service") {
            30_i64.saturating_mul(86_400)
        } else {
            14_400
        };
        if case.starts_with("service") {
            fs::write(
                dir.join("timers.json"),
                serde_json::to_string(
                    &json!({ "timers": timers(count, base) }),
                )
                .expect("seed"),
            )
            .expect("seed timers");
        }
        let timers = timers(count, base);
        let state = json!({ "timers": timers });
        let host = timed::test_context::host(NOW);
        let settings = host.get("setting").cloned().unwrap_or(Value::Null);
        let query_state = json!({ "timed.colors": {
            "safe": "tertiary",
            "warning": "secondary",
            "urgent": "error",
            "idle": "primary",
            "useUrgency": true,
        }});
        let (entry, event, config, payload, handler, kind): (
            &str,
            &str,
            Value,
            Value,
            Handler,
            Case,
        ) = match case {
            "widget_tick" | "widget_redraw" => (
                "widget",
                "render",
                timed::test_context::widget_config(),
                json!({}),
                timed::widget::update,
                if case == "widget_tick" {
                    Case::WidgetTick
                } else {
                    Case::WidgetRedraw
                },
            ),
            "panel_tick" | "panel_redraw" => (
                "panel",
                "open",
                json!({}),
                json!({}),
                timed::panel::update,
                if case == "panel_tick" {
                    Case::PanelTick
                } else {
                    Case::PanelRedraw
                },
            ),
            "launcher_list" => (
                "launcher",
                "query",
                json!({}),
                json!({ "text": "stop" }),
                timed::launcher::update,
                Case::LauncherList,
            ),
            "launcher_start" => (
                "launcher",
                "query",
                json!({}),
                json!({ "text": "1h5 wake up" }),
                timed::launcher::update,
                Case::LauncherStart,
            ),
            "service_tick" | "service_commit" => (
                "service",
                "load",
                json!({}),
                json!({}),
                timed::service::update,
                if case == "service_tick" {
                    Case::ServiceTick
                } else {
                    Case::ServiceCommit
                },
            ),
            _ => process::exit(2),
        };
        let mut ctx = Context::new(
            Parts {
                entry: entry.to_owned(),
                event: event.to_owned(),
                payload,
                config,
                state,
                host,
                data_dir: dir.clone(),
            },
            timed::build_plugin().translations_value(),
        );
        let answers = query_state;
        let answer_settings = settings;
        ctx.set_op_sink(Arc::new(move |op| {
            let Op::Query {
                root,
                path,
                args,
                response,
                ..
            } = op
            else {
                return;
            };
            let value = if root == "noctalia"
                && path.iter().map(String::as_str).eq(["state", "get"])
            {
                args.first()
                    .and_then(Value::as_str)
                    .and_then(|key| answers.get(key))
                    .cloned()
                    .unwrap_or(Value::Null)
            } else if root == "noctalia"
                && path.iter().map(String::as_str).eq(["getSetting"])
            {
                args.first()
                    .and_then(Value::as_str)
                    .and_then(|key| answer_settings.get(key))
                    .cloned()
                    .unwrap_or(Value::Null)
            } else {
                Value::Null
            };
            let _ = fs::write(
                response,
                json!({ "ok": true, "value": value }).to_string(),
            );
        }));
        let mut harness = Self {
            ctx,
            dir,
            step: 0,
            kind,
            handler,
            commit_id: if count == 1 { "t0" } else { "t1" },
        };
        if matches!(
            kind,
            Case::WidgetTick
                | Case::WidgetRedraw
                | Case::PanelTick
                | Case::PanelRedraw
                | Case::ServiceTick
        ) {
            let _ = harness.dispatch();
        }
        harness
    }

    fn reset(&mut self, state: &Value) {
        self.step = 0;
        self.ctx.now_ms = NOW;
        self.ctx.state = state.clone();
        if let Some(host) = self.ctx.host.as_object_mut() {
            host.insert("timed_state_version".to_owned(), json!(0));
        }
    }

    fn update_timer_label(&mut self) {
        if let Some(timer) = self
            .ctx
            .state
            .get_mut("timers")
            .and_then(Value::as_array_mut)
            .and_then(|timers| timers.first_mut())
            && let Some(object) = timer.as_object_mut()
        {
            object.insert(
                "label".to_owned(),
                json!(format!("tick {}", self.step)),
            );
        }
    }

    fn dispatch(&mut self) -> Vec<Op> {
        self.step = self.step.saturating_add(1);
        self.ctx.now_ms = NOW.saturating_add(self.step.saturating_mul(1_000));
        if matches!(self.kind, Case::WidgetRedraw | Case::PanelRedraw)
            && let Some(host) = self.ctx.host.as_object_mut()
        {
            host.insert("timed_state_version".to_owned(), json!(self.step));
        }
        if self.step > 1 {
            match self.kind {
                Case::PanelTick | Case::PanelRedraw => {
                    "render".clone_into(&mut self.ctx.event);
                }
                Case::ServiceTick => "update".clone_into(&mut self.ctx.event),
                Case::WidgetTick
                | Case::WidgetRedraw
                | Case::LauncherList
                | Case::LauncherStart
                | Case::ServiceCommit => {}
            }
        }
        match self.kind {
            Case::WidgetRedraw | Case::PanelRedraw => self.update_timer_label(),
            Case::ServiceCommit => {
                "host_callback".clone_into(&mut self.ctx.event);
                let action = if self.step.checked_rem(2) == Some(1) {
                    "pause"
                } else {
                    "resume"
                };
                self.ctx.payload = json!({
                    "id": "command",
                    "args": [{
                        "action": action,
                        "id": self.commit_id,
                        "n": self.step,
                    }],
                });
            }
            Case::WidgetTick
            | Case::PanelTick
            | Case::LauncherList
            | Case::LauncherStart
            | Case::ServiceTick => {}
        }
        (self.handler)(&self.ctx).expect("handler")
    }
}

fn timers(count: usize, base: i64) -> Value {
    let mut running = Vec::new();
    let mut paused = Vec::new();
    for index in 0..count {
        let seconds = base.saturating_add(
            i64::try_from(index).unwrap_or(i64::MAX).saturating_mul(37),
        );
        if index.checked_rem(11) == Some(0) {
            paused.push(json!({
                "id": format!("t{index}"),
                "seconds": seconds,
                "label": format!("timer {index}"),
                "paused": true,
                "remainingMs": seconds.saturating_mul(1_000),
            }));
        } else {
            running.push(json!({
                "id": format!("t{index}"),
                "seconds": seconds,
                "label": format!("timer {index}"),
                "message": if index.checked_rem(3) == Some(0) { Some(format!("message {index}")) } else { None },
                "paused": false,
                "endsAt": NOW.saturating_add(seconds.saturating_mul(1_000)),
            }));
        }
    }
    running.extend(paused);
    Value::Array(running)
}

fn canonical(value: &mut Value, dir: &PathBuf) {
    match value {
        Value::Array(items) => {
            for item in items {
                canonical(item, dir);
            }
        }
        Value::Object(map) => {
            for item in map.values_mut() {
                canonical(item, dir);
            }
            for item in map.values_mut() {
                if let Some(text) = item.as_str() {
                    if text.contains(".noctalia-rs/query/")
                        || text.starts_with("noctalia_rs_")
                    {
                        *item = json!("<query>");
                    } else {
                        let prefix = dir.to_string_lossy();
                        if let Some(rest) = text.strip_prefix(prefix.as_ref()) {
                            *item = json!(format!("<data>{rest}"));
                        }
                    }
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn trace(ops: &[Op], dir: &PathBuf) -> Value {
    let mut value = serde_json::to_value(ops).expect("ops");
    canonical(&mut value, dir);
    value
}

fn stats(mut samples: Vec<f64>) -> Stats {
    samples.sort_by(f64::total_cmp);
    let rank = |numerator: usize| {
        let index = samples
            .len()
            .saturating_mul(numerator)
            .saturating_add(99)
            .saturating_div(100)
            .saturating_sub(1);
        samples.get(index).copied().unwrap_or(0.0)
    };
    Stats {
        median: rank(50),
        p95: rank(95),
        p99: rank(99),
    }
}

fn run(config: &Config) -> Report {
    let count = config.timers.unwrap_or_else(|| {
        if config.case.starts_with("service") {
            100
        } else {
            50
        }
    });
    let mut harness = Harness::new(&config.case, count);
    let initial_state = harness.ctx.state.clone();
    if config.case == "service_commit" {
        let _ = harness.dispatch();
    }
    for _ in 0..config.warmup {
        let _ = std::hint::black_box(harness.dispatch());
    }
    let mut captured = Vec::with_capacity(config.trace_steps);
    for _ in 0..config.trace_steps {
        captured.push(trace(&harness.dispatch(), &harness.dir));
    }
    let trace_value = Value::Array(captured);
    let mut hasher = DefaultHasher::new();
    trace_value.hash(&mut hasher);
    let trace_hash = format!("{:016x}", hasher.finish());

    let mut samples = Vec::with_capacity(config.samples);
    for _ in 0..config.samples {
        if !config.case.starts_with("service") {
            harness.reset(&initial_state);
        }
        let started = Instant::now();
        for _ in 0..config.batch {
            let _ = std::hint::black_box(harness.dispatch());
        }
        let elapsed = started.elapsed().as_secs_f64();
        let per_op = elapsed * 1_000_000.0
            / f64::from(u32::try_from(config.batch).unwrap_or(u32::MAX));
        samples.push(per_op);
    }
    if let Some(path) = &config.record {
        fs::write(path, serde_json::to_string(&samples).expect("samples"))
            .expect("record");
    }
    if let Some(path) = &config.snapshot {
        fs::write(
            path,
            serde_json::to_string_pretty(&trace_value).expect("trace"),
        )
        .expect("snapshot");
    }
    Report {
        case: config.case.clone(),
        timers: count,
        samples: config.samples,
        batch: config.batch,
        warmup: config.warmup,
        stats: stats(samples),
        trace_hash,
        trace: trace_value,
    }
}

fn number(args: &mut impl Iterator<Item = String>) -> usize {
    args.next()
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| process::exit(2))
}

fn parse() -> Config {
    let mut config = Config {
        case: "widget_tick".to_owned(),
        timers: None,
        samples: 200,
        warmup: 50,
        batch: 100,
        trace_steps: 4,
        snapshot: None,
        record: None,
    };
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--case" => {
                config.case = args.next().unwrap_or_else(|| process::exit(2));
            }
            "--timers" => config.timers = Some(number(&mut args)),
            "--samples" => config.samples = number(&mut args),
            "--warmup" => config.warmup = number(&mut args),
            "--batch" => config.batch = number(&mut args),
            "--trace-steps" => config.trace_steps = number(&mut args),
            "--snapshot" => config.snapshot = args.next().map(PathBuf::from),
            "--record" => config.record = args.next().map(PathBuf::from),
            "--bench" => {}
            _ => process::exit(2),
        }
    }
    config.batch = config.batch.min(MAX_BATCH);
    if !CASES.contains(&config.case.as_str()) {
        eprintln!("cases: {}", CASES.join(", "));
        process::exit(2);
    }
    config
}

fn main() {
    let config = parse();
    let report = run(&config);
    println!("{}", serde_json::to_string(&report).expect("report"));
}
