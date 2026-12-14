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
    assert_eq!(published[0]["id"], json!("1800000000000"));

    let saved: Value = serde_json::from_str(
        &fs::read_to_string(root.join("data/timers.json")).expect("saved"),
    )
    .expect("json");
    assert_eq!(saved["timers"][0]["id"], json!("1800000000000"));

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
fn removals_persist_inside_the_write_window() {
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

    let ops = helper.now(NOW + 61_000).call("service", "exit", json!({}));
    assert!(ops.iter().any(|op| op["op"] == json!("notify")
        && op["body"] == json!("tea")));
    drop(helper);

    let saved: Value = serde_json::from_str(
        &fs::read_to_string(root.join("data/timers.json")).expect("saved"),
    )
    .expect("json");
    assert_eq!(saved["timers"], json!([]));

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
fn service_pause_and_resume_flush_after_the_write_window() {
    use std::thread;
    use std::time::Duration;

    let root = scratch("service-pause-flush");
    let mut helper = Helper::start(&root);
    helper.call("service", "load", json!({ "source": "load" }));

    let start = json!({
        "action": "start",
        "seconds": 300,
        "n": NOW
    });
    helper.state(json!({}), json!(null)).call(
        "service",
        "host_callback",
        json!({ "id": "command", "args": [start] }),
    );

    // Pause inside the debounce window stays pending, and the wake the
    // service schedules for the window close flushes it. Without that wake
    // a crash before any unrelated event would resurrect the running
    // timer on disk, pause and all.
    let pause =
        json!({ "action": "pause", "id": NOW.to_string(), "n": NOW + 1 });
    helper.state(json!({}), json!(null)).call(
        "service",
        "host_callback",
        json!({ "id": "command", "args": [pause] }),
    );
    thread::sleep(Duration::from_millis(150));
    helper
        .state(json!({}), json!(null))
        .call("service", "update", json!({}));
    let saved: Value = serde_json::from_str(
        &fs::read_to_string(root.join("data/timers.json")).expect("saved"),
    )
    .expect("json");
    assert_eq!(saved["timers"][0]["paused"], json!(true));
    assert!(saved["timers"][0].get("endsAt").is_none());

    // Resume flushes on the same terms.
    let resume =
        json!({ "action": "resume", "id": NOW.to_string(), "n": NOW + 2 });
    helper.state(json!({}), json!(null)).call(
        "service",
        "host_callback",
        json!({ "id": "command", "args": [resume] }),
    );
    thread::sleep(Duration::from_millis(150));
    helper
        .state(json!({}), json!(null))
        .call("service", "update", json!({}));
    let saved: Value = serde_json::from_str(
        &fs::read_to_string(root.join("data/timers.json")).expect("saved"),
    )
    .expect("json");
    assert_eq!(saved["timers"][0]["paused"], json!(false));
    assert!(saved["timers"][0]["endsAt"].is_number());
}

#[test]
fn service_first_event_ipc_is_applied() {
    let root = scratch("service-first-ipc");
    let mut helper = Helper::start(&root);
    // No load first: the IPC start is the first event this process sees.
    let ops = helper.call(
        "service",
        "ipc",
        json!({ "event": "start", "payload": "5m tea" }),
    );
    // The start commit publishes first, then the IPC commit. The last
    // publish carries the new timer.
    let published = ops
        .iter()
        .rev()
        .find(|op| {
            op["op"] == json!("state_set") && op["key"] == json!("timed.state")
        })
        .expect("published");
    assert_eq!(published["value"]["timers"][0]["label"], json!("5m"));
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one startup ordering: expire, sort, trim, admit"
)]
fn startup_load_expires_sorts_and_trims_to_the_limit() {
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
    drop(helper);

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
    drop(helper);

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
        json!({
            "event": "pause",
            "payload": published[0]["id"].clone()
        }),
    );
    assert_eq!(timers(&ops), None);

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

    first.state(list, json!(null)).call(
        "timed",
        "exit",
        json!({ "signal": 15, "reason": "quit" }),
    );
    assert!(!Path::new(&first_path).exists(), "{first_path}");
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
        .call(
            "panel",
            "action",
            json!({ "name": "submit", "args": ["nope"] }),
        );
    let tree = ops
        .iter()
        .find(|op| op["op"] == json!("panel_render"))
        .expect("panel render");
    assert!(tree["tree"].to_string().contains("Invalid duration"));

    drop(helper);
}
