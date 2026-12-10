//! End-to-end test of the built plugin: the same spool protocol, entry
//! dispatch, state channel, and persistence the Noctalia bridge uses.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Lines};
use std::ops::Deref;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{self, Child, ChildStdout, Command, Stdio};

use serde_json::{Value, json};
use timed::test_context;
use timed::timer::MAX_TIMERS;

const NOW: i64 = 1_800_000_000_000;

struct Helper {
    child: Child,
    lines: Lines<BufReader<ChildStdout>>,
    boot: String,
    run_dir: PathBuf,
    state: Value,
    sequence: usize,
    response: Value,
    host: Value,
    queries: usize,
}

#[expect(
    clippy::excessive_nesting,
    reason = "the spool read loops mirror the bridge protocol"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "one argument per request field the helper sends"
)]
#[expect(
    clippy::needless_pass_by_value,
    reason = "the payload is moved into the request"
)]
impl Helper {
    fn start(root: &Path) -> Self {
        Self::start_with_dirs(&root.join("data"), &root.join("spool"))
    }

    fn start_with_dirs(data: &Path, spool: &Path) -> Self {
        fs::create_dir_all(data).expect("data dir");
        fs::create_dir_all(spool).expect("spool dir");
        // A finished timer posts through the shell's CLI, so the helper gets a
        // PATH of its own: the fallback toast is what these tests see, and a
        // test that wants the CLI writes a stub into the same directory.
        let bin = data.parent().expect("root").join("bin");
        fs::create_dir_all(&bin).expect("bin dir");
        let mut child = Command::new(env!("CARGO_BIN_EXE_timed"))
            .arg("serve")
            .arg(data)
            .arg(spool)
            .env("PATH", &bin)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("helper");
        let mut lines =
            BufReader::new(child.stdout.take().expect("stdout")).lines();
        let ready: Value = loop {
            let line = lines.next().expect("ready line").expect("line");
            let value: Value = serde_json::from_str(&line).expect("json");
            if value["control"] == json!("ready") {
                break value;
            }
        };
        Self {
            child,
            lines,
            boot: ready["boot"].as_str().expect("boot").to_owned(),
            run_dir: PathBuf::from(ready["spool"].as_str().expect("spool")),
            state: json!({}),
            sequence: 0,
            response: json!({}),
            host: host(),
            queries: 0,
        }
    }

    fn state(&mut self, state: Value, response: Value) -> &mut Self {
        self.state = state;
        self.response = response;
        self
    }

    fn now(&mut self, now: i64) -> &mut Self {
        self.host = host();
        self.host["now_ms"] = json!(now);
        self
    }

    fn call(&mut self, entry: &str, event: &str, payload: Value) -> Vec<Value> {
        self.queries = 0;
        self.sequence = self.sequence.saturating_add(1);
        let name = format!("{:012}", self.sequence);
        let request = json!({
            "boot": self.boot,
            "entry": entry,
            "event": event,
            "payload": payload,
            "config": config(entry),
            "state": self.state,
            "host": self.host.clone(),
        });
        let target = self.run_dir.join(format!("{name}.json"));
        let temporary = self.run_dir.join(format!("{name}.pending"));
        fs::write(&temporary, request.to_string()).expect("request");
        fs::rename(&temporary, &target).expect("rename");

        let mut ops = Vec::new();
        loop {
            let line = self.lines.next().expect("line").expect("read");
            let value: Value = serde_json::from_str(&line).expect("json");
            if let Some(control) = value.get("control").and_then(Value::as_str)
            {
                match control {
                    "done" => return ops,
                    "error" => {
                        panic!("helper error: {}", value["message"]);
                    }
                    _ => continue,
                }
            }
            if value["op"] == json!("query") {
                self.queries = self.queries.saturating_add(1);
                self.answer(&value);
                continue;
            }
            ops.push(value);
        }
    }

    fn answer(&self, query: &Value) {
        let path = query["response"].as_str().expect("response path");
        fs::write(
            path,
            json!({ "ok": true, "value": self.response }).to_string(),
        )
        .expect("answer");
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The shared host snapshot without a state version, so these tests follow
/// the no-revision compare path in the render caches.
fn host() -> Value {
    let mut host = test_context::host(NOW);
    if let Some(object) = host.as_object_mut() {
        object.remove("timed_state_version");
    }
    host
}

fn config(entry: &str) -> Value {
    if entry == "timed" {
        return test_context::widget_config();
    }
    if entry == "launcher_global" {
        return json!({ "always_available": true });
    }
    json!({})
}

fn timers(ops: &[Value]) -> Option<Value> {
    ops.iter()
        .find(|op| {
            op["op"] == json!("state_set") && op["key"] == json!("timed.state")
        })
        .and_then(|op| op.get("value"))
        .and_then(|value| value.get("timers"))
        .cloned()
}

fn fixture() -> Value {
    json!({
        "timers": [
            {
                "id": "one",
                "seconds": 600,
                "label": "10m",
                "message": "focus",
                "paused": false,
                "endsAt": NOW + 600_000
            },
            {
                "id": "two",
                "seconds": 1800,
                "label": "30m",
                "paused": true,
                "remainingMs": 900_000
            }
        ]
    })
}

struct Scratch {
    path: PathBuf,
}

impl Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        &self.path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn scratch(name: &str) -> Scratch {
    let path =
        env::temp_dir().join(format!("timed-flow-{}-{name}", process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("scratch");
    Scratch { path }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one lifecycle: load, start, restart, snapshot, expiry"
)]
fn service_publishes_persists_and_notifies() {
    let root = scratch("service");
    let mut helper = Helper::start(&root);

    let ops = helper.call("service", "load", json!({ "source": "load" }));
    assert_eq!(timers(&ops), Some(json!([])));
    assert_eq!(helper.queries, 0);
    let watch = ops
        .iter()
        .find(|op| op["op"] == json!("host_call"))
        .expect("watch");
    assert_eq!(watch["path"], json!(["state", "watch"]));
    assert_eq!(watch["args"][0], json!("timed.command"));
    assert_eq!(
        ops.iter()
            .find(|op| op["op"] == json!("state_set"))
            .expect("state")["key"],
        json!("timed.state")
    );

    let command = json!({
        "action": "start",
        "seconds": 300,
        "message": "tea",
        "n": NOW
    });
    let ops = helper
        .state(
            json!({ "timed.command": command, "timed.lastCommand": NOW }),
            json!(null),
        )
        .call(
            "service",
            "host_callback",
            json!({ "id": "command", "args": [command] }),
        );
    let published = timers(&ops).expect("published");
    assert_eq!(published[0]["label"], json!("5m"));
    assert_eq!(published[0]["message"], json!("tea"));
    assert_eq!(published[0]["seconds"], json!(300));

    let saved: Value = serde_json::from_str(
        &fs::read_to_string(root.join("data/timers.json")).expect("saved"),
    )
    .expect("json");
    assert_eq!(saved["timers"][0]["id"], json!("1800000000000"));

    // A shell restart reloads the saved timer and does not start it again.
    drop(helper);
    let mut helper = Helper::start(&root);
    helper.host["timed_last_command"] = json!(NOW);
    let ops = helper
        .state(
            json!({ "timed.command": command, "timed.lastCommand": NOW }),
            json!(null),
        )
        .call("service", "load", json!({ "source": "load" }));
    assert_eq!(helper.queries, 0);
    assert_eq!(timers(&ops).expect("reloaded")[0]["id"], published[0]["id"]);
    assert!(!ops.iter().any(|op| op["op"] == json!("log")));

    // A pending host snapshot command applies on load without asking the shell.
    drop(helper);
    let mut helper = Helper::start(&root);
    helper.host["timed_command"] =
        json!({ "action": "start", "seconds": 300, "n": NOW + 1 });
    helper.host["timed_last_command"] = json!(0);
    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );
    assert_eq!(helper.queries, 0);
    assert_eq!(
        timers(&ops)
            .expect("published")
            .as_array()
            .expect("list")
            .len(),
        2
    );
    // The timer expires: the tick notifies with the stored message.
    let expired = json!({
        "timers": [{
            "id": "old",
            "seconds": 300,
            "label": "5m",
            "message": "tea",
            "paused": false,
            "endsAt": NOW - 1_000
        }]
    });
    fs::write(root.join("data/timers.json"), expired.to_string())
        .expect("write");
    drop(helper);
    let mut helper = Helper::start(&root);
    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );
    assert!(ops.iter().any(|op| op["op"] == json!("notify")
        && op["title"] == json!("Timed")
        && op["body"] == json!("tea")));
    assert_eq!(timers(&ops), Some(json!([])));

    drop(helper);
}
#[test]
fn service_exit_persists_an_expiry_handled_in_the_same_pass() {
    let root = scratch("service-exit-expiry");
    let mut helper = Helper::start(&root);
    helper.call("service", "load", json!({ "source": "load" }));

    let command = json!({
        "action": "start",
        "seconds": 60,
        "message": "tea",
        "n": NOW
    });
    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "host_callback",
        json!({ "id": "command", "args": [command] }),
    );
    let published = timers(&ops).expect("published");
    assert_eq!(published.as_array().expect("array").len(), 1);

    // The timer finishes in the same pass that exits. The removal must
    // reach the file before the process goes away, or the restart would
    // resurrect the timer and notify twice. This isolates the post-commit
    // flush only while the calls above land inside the 100ms write window;
    // a longer stall writes through the commit path instead and the
    // assertion still passes, just less sharply.
    let ops = helper.now(NOW + 61_000).call("service", "exit", json!({}));
    assert!(ops.iter().any(|op| op["op"] == json!("notify")
        && op["body"] == json!("tea")));
    drop(helper);

    let saved: Value = serde_json::from_str(
        &fs::read_to_string(root.join("data/timers.json")).expect("saved"),
    )
    .expect("json");
    assert_eq!(saved["timers"], json!([]));
}

#[test]
fn service_stop_persists_synchronously_inside_the_write_window() {
    let root = scratch("service-stop-sync");
    let mut helper = Helper::start(&root);
    helper.call("service", "load", json!({ "source": "load" }));

    let start = json!({
        "action": "start",
        "seconds": 300,
        "message": "tea",
        "n": NOW
    });
    helper.state(json!({}), json!(null)).call(
        "service",
        "host_callback",
        json!({ "id": "command", "args": [start] }),
    );

    // A removal inside the debounce window still writes now: shutdown may
    // end the process before the exit flush or the next event.
    let stop_all = json!({ "action": "stop-all", "n": NOW + 1 });
    helper.state(json!({}), json!(null)).call(
        "service",
        "host_callback",
        json!({ "id": "command", "args": [stop_all] }),
    );
    let saved: Value = serde_json::from_str(
        &fs::read_to_string(root.join("data/timers.json")).expect("saved"),
    )
    .expect("json");
    assert_eq!(saved["timers"], json!([]));
}

#[test]
fn service_load_applies_the_command_snapshot_without_queries() {
    let root = scratch("service-command-snapshot");
    let mut helper = Helper::start(&root);
    let command = json!({
        "action": "start",
        "seconds": 300,
        "message": "tea",
        "n": NOW
    });
    helper.host["timed_command"] = command;
    helper.host["timed_last_command"] = json!(0);

    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );

    assert_eq!(helper.queries, 0);
    let published = timers(&ops).expect("published");
    assert_eq!(published[0]["label"], json!("5m"));
    assert_eq!(published[0]["message"], json!("tea"));

    drop(helper);
}

#[test]
fn load_keeps_live_timers_over_the_limit() {
    let root = scratch("service-cap-load");
    let saved: Vec<Value> = (0..MAX_TIMERS + 4)
        .map(|index| {
            let at = i64::try_from(index).expect("index");
            json!({
                "id": at.to_string(),
                "seconds": 60,
                "label": "1m",
                "paused": false,
                "endsAt": if at < 2 {
                    NOW - 1_000
                } else {
                    NOW + 60_000 + at * 1_000
                },
            })
        })
        .collect();
    let mut helper = Helper::start(&root);
    fs::write(
        root.join("data/timers.json"),
        json!({ "timers": saved }).to_string(),
    )
    .expect("seed");

    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );

    let published = timers(&ops).expect("published");
    let list = published.as_array().expect("list");
    assert_eq!(list.len(), MAX_TIMERS);
    assert_eq!(
        list.first().and_then(|timer| timer["id"].as_str()),
        Some("2")
    );
    assert!(list.iter().all(|timer| {
        timer["id"]
            .as_str()
            .is_some_and(|id| id != "0" && id != "1")
    }));
}

#[test]
fn startup_expires_before_admitting_a_pending_start() {
    let root = scratch("service-cap-expire-command");
    let mut helper = Helper::start(&root);
    let saved: Vec<Value> = (0..MAX_TIMERS)
        .map(|index| {
            json!({
                "id": index.to_string(),
                "seconds": 60,
                "label": "1m",
                "paused": false,
                "endsAt": NOW - 1_000,
            })
        })
        .collect();
    fs::write(
        root.join("data/timers.json"),
        json!({ "timers": saved }).to_string(),
    )
    .expect("seed");
    helper.host["timed_command"] =
        json!({ "action": "start", "seconds": 300, "n": NOW });
    helper.host["timed_last_command"] = json!(0);

    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );

    let published = timers(&ops).expect("published");
    let list = published.as_array().expect("list");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["label"], json!("5m"));
}

#[test]
fn startup_sorts_before_trimming_the_loaded_list() {
    let root = scratch("service-cap-trim-command");
    let mut helper = Helper::start(&root);
    let mut saved: Vec<Value> = (0..MAX_TIMERS)
        .map(|index| {
            let at = i64::try_from(index).expect("index");
            json!({
                "id": at.to_string(),
                "seconds": 600,
                "label": "10m",
                "paused": false,
                "endsAt": NOW + (at + 1) * 10_000,
            })
        })
        .collect();
    saved.push(json!({
        "id": "paused",
        "seconds": 600,
        "label": "10m",
        "paused": true,
        "remainingMs": 1_000,
    }));
    fs::write(
        root.join("data/timers.json"),
        json!({ "timers": saved }).to_string(),
    )
    .expect("seed");
    helper.host["timed_command"] = json!({
        "action": "resume",
        "id": "paused",
        "n": NOW
    });
    helper.host["timed_last_command"] = json!(0);

    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );

    let published = timers(&ops).expect("published");
    let list = published.as_array().expect("list");
    assert_eq!(list.len(), MAX_TIMERS);
    assert_eq!(
        list.first().and_then(|timer| timer["id"].as_str()),
        Some("paused")
    );

    drop(helper);
}

#[test]
fn expiry_and_command_commit_once() {
    let root = scratch("service-expire-command");
    let mut helper = Helper::start(&root);
    fs::write(
        root.join("data/timers.json"),
        json!({ "timers": [{
            "id": "old",
            "seconds": 5,
            "label": "5s",
            "paused": false,
            "endsAt": NOW + 5_000
        }] })
        .to_string(),
    )
    .expect("seed");
    helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );

    let command = json!({
        "action": "start",
        "seconds": 300,
        "n": NOW
    });
    let ops = helper.now(NOW + 10_000).call(
        "service",
        "host_callback",
        json!({ "id": "command", "args": [command] }),
    );

    assert_eq!(
        ops.iter()
            .filter(|op| op["op"] == json!("state_set")
                && op["key"] == json!("timed.state"))
            .count(),
        1
    );
    assert_eq!(
        ops.iter()
            .filter(|op| op["op"] == json!("set_interval"))
            .count(),
        1
    );
    let notify = ops
        .iter()
        .position(|op| op["op"] == json!("notify"))
        .expect("expiry notification");
    let started = ops
        .iter()
        .position(|op| {
            op["message"] == json!("timed: started 1800000000000 for 5m")
        })
        .expect("new timer log");
    assert!(notify < started, "{ops:?}");
    let published = timers(&ops).expect("published");
    assert_eq!(published.as_array().expect("timers").len(), 1);
    assert_eq!(published[0]["id"], json!(NOW.to_string()));

    drop(helper);
}
#[test]
fn ipc_controls_the_timer_list() {
    let root = scratch("ipc");
    let mut helper = Helper::start(&root);
    helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );

    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "ipc",
        json!({ "event": "start", "payload": "1h5 focus" }),
    );
    let published = timers(&ops).expect("published");
    assert_eq!(published[0]["label"], json!("1h 5m"));
    assert_eq!(published[0]["message"], json!("focus"));

    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "ipc",
        json!({ "event": "list", "payload": "" }),
    );
    let messages = ops
        .iter()
        .filter_map(|op| op["message"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(messages[0], "timed: 1 timer(s)");
    assert!(
        messages[1].ends_with("running 1:05:00 left"),
        "{messages:?}"
    );

    let id = published[0]["id"].as_str().expect("id").to_owned();
    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "ipc",
        json!({ "event": "pause", "payload": id }),
    );
    let published = timers(&ops).expect("paused");
    assert_eq!(published[0]["paused"], json!(true));
    assert!(published[0].get("endsAt").is_none());

    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "ipc",
        json!({ "event": "stop-all", "payload": "" }),
    );
    assert_eq!(timers(&ops), Some(json!([])));

    helper.state(json!({}), json!(null)).call(
        "service",
        "ipc",
        json!({ "event": "start", "payload": "1s tea" }),
    );
    let ops = helper.now(NOW + 2_000).state(json!({}), json!(null)).call(
        "service",
        "ipc",
        json!({ "event": "list", "payload": "" }),
    );
    assert!(
        ops.iter().any(|op| op["op"] == json!("notify") && op["body"] == json!("tea")),
        "{ops:?}"
    );
    assert_eq!(timers(&ops), Some(json!([])));

    drop(helper);
}

#[test]
fn a_finished_timer_posts_a_toast_that_stays() {
    let root = scratch("notify-persistent");
    let mut helper = Helper::start(&root);

    // Stands in for `noctalia`, recording the arguments the service passes.
    let recorded = root.join("bin/recorded");
    let stub = root.join("bin/noctalia");
    fs::write(
        &stub,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
            recorded.display()
        ),
    )
    .expect("stub");
    let mut mode = fs::metadata(&stub).expect("stub").permissions();
    mode.set_mode(0o755);
    fs::set_permissions(&stub, mode).expect("mode");
    fs::write(
        root.join("data/timers.json"),
        json!({ "timers": [{
            "id": "old",
            "seconds": 300,
            "label": "5m",
            "message": "tea",
            "paused": false,
            "endsAt": NOW - 1_000
        }] })
        .to_string(),
    )
    .expect("seed");

    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );

    assert!(ops.iter().any(|op| op["op"] == json!("log")
        && op["message"] == json!("timed: finished old")));
    assert!(
        !ops.iter().any(|op| op["op"] == json!("notify")),
        "posted the plain toast instead: {ops:?}"
    );

    let arguments = fs::read_to_string(&recorded).expect("recorded");
    let lines: Vec<&str> = arguments.lines().collect();
    assert_eq!(lines[0..2], ["msg", "notification-show"], "{lines:?}");
    let payload: Value =
        serde_json::from_str(lines[2]).expect("payload is json");
    assert_eq!(payload["summary"], json!("Timed"));
    assert_eq!(payload["body"], json!("tea"));
    assert_eq!(payload["timeout_ms"], json!(0));

    drop(helper);
}

#[test]
fn widget_renders_the_published_list() {
    let root = scratch("ui-widget");
    let mut helper = Helper::start(&root);

    let ops = helper.state(fixture(), json!(null)).call(
        "timed",
        "render",
        json!({ "source": "load" }),
    );
    assert!(
        ops.iter().any(|op| op["op"] == json!("bar_visible")
            && op["visible"] == json!(true))
    );
    assert!(
        ops.iter()
            .any(|op| op["op"] == json!("bar_text")
                && op["text"] == json!("10m"))
    );
    assert!(ops.iter().any(|op| op["op"] == json!("bar_image")));
    assert!(ops.iter().any(|op| op["op"] == json!("bar_tooltip")
        && op["value"][1]["value"] == json!("Paused - 15m")));
    let image = ops
        .iter()
        .find(|op| op["op"] == json!("bar_image"))
        .and_then(|op| op["path"].as_str())
        .expect("ring path")
        .to_owned();
    assert!(Path::new(&image).exists(), "{image}");

    drop(helper);
}

#[test]
fn ring_files_do_not_collide_between_bar_processes() {
    let root = scratch("ring-unique");
    let data = root.join("data");
    let mut first = Helper::start_with_dirs(&data, &root.join("spool-a"));
    let mut second = Helper::start_with_dirs(&data, &root.join("spool-b"));
    let list = json!({ "timers": [{
        "id": "one",
        "seconds": 600,
        "label": "10m",
        "paused": false,
        "endsAt": NOW + 600_000
    }] });

    let paths: Vec<String> = [&mut first, &mut second]
        .into_iter()
        .map(|helper| {
            helper.host["bar"]["output_name"] = Value::Null;
            let ops = helper.state(list.clone(), json!(null)).call(
                "timed",
                "render",
                json!({ "source": "load" }),
            );
            ops.iter()
                .find(|op| op["op"] == json!("bar_image"))
                .and_then(|op| op["path"].as_str())
                .expect("ring path")
                .to_owned()
        })
        .collect();

    let [first_path, second_path]: [String; 2] =
        paths.try_into().expect("two ring paths");
    assert_ne!(first_path, second_path, "two helpers used one ring file");
    assert!(Path::new(&first_path).exists(), "{first_path}");
    assert!(Path::new(&second_path).exists(), "{second_path}");

    drop(first);
    drop(second);
}

#[test]
fn panel_renders_the_published_list() {
    let root = scratch("ui-panel");
    let mut helper = Helper::start(&root);

    helper.host["timed_colors"] = json!({
        "safe": "tertiary",
        "warning": "secondary",
        "urgent": "error",
        "idle": "primary",
        "useUrgency": true
    });
    let ops = helper
        .state(
            fixture(),
            json!({
                "safe": "tertiary",
                "warning": "secondary",
                "urgent": "error",
                "idle": "primary",
                "useUrgency": true
            }),
        )
        .call("panel", "open", json!({ "context": null }));
    assert_eq!(helper.queries, 0);
    let tree = ops
        .iter()
        .find(|op| op["op"] == json!("panel_render"))
        .expect("panel render");
    let text = tree["tree"].to_string();
    assert!(text.contains("focus"), "{text}");
    assert!(text.contains("Ends at"), "{text}");

    let ops = helper.now(NOW + 61_000).call("panel", "render", json!({}));
    let tree = ops
        .iter()
        .find(|op| op["op"] == json!("panel_render"))
        .expect("panel render on tick");
    assert!(tree["tree"].to_string().contains("9m"));

    drop(helper);
}

#[test]
fn panel_reports_an_invalid_duration() {
    let root = scratch("ui-panel-error");
    let mut helper = Helper::start(&root);
    let colors = json!({
        "safe": "tertiary",
        "warning": "secondary",
        "urgent": "error",
        "idle": "primary",
        "useUrgency": true
    });
    helper.state(fixture(), colors.clone()).call(
        "panel",
        "open",
        json!({ "context": null }),
    );

    let ops = helper.state(fixture(), colors).call(
        "panel",
        "action",
        json!({ "name": "submit", "args": ["nope"] }),
    );
    let tree = ops
        .iter()
        .find(|op| op["op"] == json!("panel_render"))
        .expect("panel render");
    let text = tree["tree"].to_string();
    assert!(text.contains("Invalid duration"), "{text}");

    drop(helper);
}

#[test]
fn launcher_queries_and_starts_timers() {
    let root = scratch("ui-launcher");
    let mut helper = Helper::start(&root);

    let ops = helper.state(fixture(), json!(null)).call(
        "launcher",
        "activate",
        json!({ "id": "start:3900:wake up" }),
    );
    let command = ops
        .iter()
        .find(|op| {
            op["op"] == json!("state_set")
                && op["key"] == json!("timed.command")
        })
        .expect("command");
    assert_eq!(command["value"]["action"], json!("start"));
    assert_eq!(command["value"]["seconds"], json!(3900));
    assert_eq!(command["value"]["message"], json!("wake up"));
    assert_eq!(helper.queries, 0);

    drop(helper);
}

#[test]
fn clean_exit_removes_the_ring() {
    let root = scratch("exit");
    let mut helper = Helper::start(&root);
    let list = json!({ "timers": [{
        "id": "one",
        "seconds": 600,
        "label": "10m",
        "paused": false,
        "endsAt": NOW + 600_000
    }] });
    let ops = helper.state(list.clone(), json!(null)).call(
        "timed",
        "render",
        json!({ "source": "load" }),
    );
    let image = ops
        .iter()
        .find(|op| op["op"] == json!("bar_image"))
        .and_then(|op| op["path"].as_str())
        .expect("ring path")
        .to_owned();
    assert!(Path::new(&image).exists());

    helper.state(list, json!(null)).call(
        "timed",
        "exit",
        json!({ "signal": 15, "reason": "quit" }),
    );
    assert!(!Path::new(&image).exists());

    drop(helper);
}

#[test]
fn decimal_durations_work_from_every_entry() {
    let root = scratch("decimal-inputs");
    let mut helper = Helper::start(&root);

    let ops = helper.state(fixture(), json!(null)).call(
        "panel",
        "action",
        json!({ "name": "submit", "args": ["2,19h"] }),
    );
    let command = ops
        .iter()
        .find(|op| {
            op["op"] == json!("state_set")
                && op["key"] == json!("timed.command")
        })
        .expect("panel command");
    assert_eq!(command["value"]["seconds"], json!(7_884));

    let ops = helper.state(fixture(), json!(null)).call(
        "launcher",
        "query",
        json!({ "text": "2.193h wake up" }),
    );
    let results = ops
        .iter()
        .find(|op| op["op"] == json!("launcher_results"))
        .expect("launcher results");
    assert_eq!(results["rows"][0]["id"], json!("start:7895:wake up"));

    let ops = helper.state(fixture(), json!(null)).call(
        "launcher_global",
        "query",
        json!({ "text": "2h2.5m" }),
    );
    let results = ops
        .iter()
        .find(|op| op["op"] == json!("launcher_results"))
        .expect("global results");
    assert_eq!(results["rows"][0]["id"], json!("start:7350:"));

    helper
        .state(json!({}), json!(null))
        .call("service", "load", json!({}));
    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "ipc",
        json!({ "event": "start", "payload": "2.193h test" }),
    );
    let timers = timers(&ops).expect("ipc timers");
    assert_eq!(timers[0]["seconds"], json!(7_895));
    assert_eq!(timers[0]["message"], json!("test"));

    drop(helper);
}

#[test]
fn state_channel_keys_are_stable() {
    let root = scratch("keys");
    let mut helper = Helper::start(&root);
    let ops = helper.state(json!({}), json!(null)).call(
        "service",
        "load",
        json!({ "source": "load" }),
    );
    let watch = ops
        .iter()
        .find(|op| op["op"] == json!("host_call"))
        .expect("watch");
    assert_eq!(watch["path"], json!(["state", "watch"]));
    assert_eq!(watch["args"][0], json!("timed.command"));
    assert_eq!(
        ops.iter()
            .find(|op| op["op"] == json!("state_set"))
            .expect("state")["key"],
        json!("timed.state")
    );
    drop(helper);
}

/// For arbitrary saved lists and later events, finished timers expire
/// before the event acts (#21), the list commits at most once (#36), and
/// the notifications are exactly the timers that finished in between.
#[test]
#[expect(
    clippy::excessive_nesting,
    clippy::too_many_lines,
    reason = "the property closure branches on generated cases"
)]
fn expiry_precedes_any_later_event_for_arbitrary_lists() {
    use proptest::collection;
    use proptest::prelude::*;
    use proptest::test_runner::TestRunner;
    let entry = (-10_000_i64..300_000, any::<bool>());
    let strategy = (collection::vec(entry, 0..6), 0_i64..300_000, 0_u8..3);
    let config = ProptestConfig::with_cases(24);
    TestRunner::new(config)
        .run(&strategy, |(entries, advance, kind)| {
            let root = scratch("service-expiry-property");
            let mut helper = Helper::start(&root);
            let saved: Vec<Value> = entries
                .iter()
                .enumerate()
                .map(|(index, (offset, paused))| {
                    if *paused {
                        json!({
                            "id": index.to_string(),
                            "seconds": 600,
                            "label": "10m",
                            "message": format!("m{index}"),
                            "paused": true,
                            "remainingMs": (*offset).max(0),
                        })
                    } else {
                        json!({
                            "id": index.to_string(),
                            "seconds": 600,
                            "label": "10m",
                            "message": format!("m{index}"),
                            "paused": false,
                            "endsAt": NOW + *offset,
                        })
                    }
                })
                .collect();
            fs::write(
                root.join("data/timers.json"),
                json!({ "timers": saved }).to_string(),
            )
            .expect("seed");
            helper.state(json!({}), json!(null)).call(
                "service",
                "load",
                json!({ "source": "load" }),
            );

            let survivors: Vec<usize> = entries
                .iter()
                .enumerate()
                .filter(|(_, (offset, paused))| *paused || *offset > 0)
                .map(|(index, _)| index)
                .collect();
            let finished: Vec<usize> = survivors
                .iter()
                .copied()
                .filter(|index| {
                    let (offset, paused) = entries[*index];
                    !paused && offset <= advance
                })
                .collect();
            let now = NOW.saturating_add(advance);
            let sequence = now.saturating_add(1_000_000);
            let command =
                json!({ "action": "start", "seconds": 60, "n": sequence });
            let ops = match kind {
                0 => helper.now(now).call(
                    "service",
                    "ipc",
                    json!({ "event": "list", "payload": "" }),
                ),
                1 => helper.now(now).call(
                    "service",
                    "host_callback",
                    json!({ "id": "command", "args": [command] }),
                ),
                _ => helper.now(now).call(
                    "service",
                    "update",
                    json!({ "source": "timer" }),
                ),
            };

            let expected_commits =
                usize::from(!finished.is_empty() || kind == 1);
            let commit_count = ops
                .iter()
                .filter(|op| {
                    op["op"] == json!("state_set")
                        && op["key"] == json!("timed.state")
                })
                .count();
            prop_assert_eq!(commit_count, expected_commits);
            let intervals = ops
                .iter()
                .filter(|op| op["op"] == json!("set_interval"))
                .count();
            prop_assert!(intervals <= 1);

            let mut bodies: Vec<String> = ops
                .iter()
                .filter(|op| op["op"] == json!("notify"))
                .filter_map(|op| op["body"].as_str().map(str::to_owned))
                .collect();
            bodies.sort();
            let mut expected_bodies: Vec<String> =
                finished.iter().map(|index| format!("m{index}")).collect();
            expected_bodies.sort();
            prop_assert_eq!(bodies, expected_bodies);

            if expected_commits == 1 {
                let published = timers(&ops).expect("published");
                let mut ids: Vec<String> = published
                    .as_array()
                    .expect("timers")
                    .iter()
                    .filter_map(|timer| timer["id"].as_str().map(str::to_owned))
                    .collect();
                ids.sort();
                let mut expected_ids: Vec<String> = Vec::new();
                for index in
                    survivors.iter().filter(|index| !finished.contains(index))
                {
                    expected_ids.push(index.to_string());
                }
                if kind == 1 {
                    expected_ids.push(sequence.to_string());
                }
                expected_ids.sort();
                prop_assert_eq!(ids, expected_ids);
            }
            if kind == 1 && !finished.is_empty() {
                let notify_at = ops
                    .iter()
                    .position(|op| op["op"] == json!("notify"))
                    .expect("expiry notification");
                let started_at = ops
                    .iter()
                    .position(|op| {
                        op["message"]
                            == json!(format!(
                                "timed: started {sequence} for 1m"
                            ))
                    })
                    .expect("new timer log");
                prop_assert!(notify_at < started_at);
            }
            drop(helper);
            Ok(())
        })
        .expect("expiry property");
}
