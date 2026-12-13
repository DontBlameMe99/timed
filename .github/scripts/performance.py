#!/usr/bin/env python3
"""Aggregate, gate, and record Timed performance measurements.

The benchmark binary only emits one report per case run. This script owns the
rules that decide whether a pull request is allowed to merge, so the audit
workflow always loads it from the default branch rather than from the measured
commit. Every variant is measured in the same session, so runner speed cancels
out between a head result and the ceiling it is compared with.
"""

import argparse
import hashlib
import json
import re
import sys
from datetime import datetime, timezone
from pathlib import Path

VERSION = 1
METHOD = 1
FAIL_MARGIN = 0.05
NAME = re.compile(r"^[a-z0-9][a-z0-9/_-]*$")
SHA = re.compile(r"^[0-9a-f]{40}$")
COMMENT_MARKER = "<!-- timed-performance -->"

SAMPLES = 200
BATCH = 100
WARMUP = 50
CASES = (
    "widget_tick",
    "widget_redraw",
    "panel_tick",
    "panel_redraw",
    "launcher_list",
    "launcher_start",
    "service_tick",
    "service_commit",
)
# Declared median budgets in microseconds per op, keyed by timer count.
# service_commit has no 0-timer workload because there is nothing to commit.
# Budgets can only be tightened: the floor keeps the smallest budget ever
# declared or recorded for a workload.
BUDGETS_US = {
    0: {
        "widget_tick": 3,
        "widget_redraw": 8,
        "panel_tick": 2,
        "panel_redraw": 8,
        "launcher_list": 4,
        "launcher_start": 5,
        "service_tick": 0.5,
    },
    1: {
        "widget_tick": 3,
        "widget_redraw": 16,
        "panel_tick": 2,
        "panel_redraw": 20,
        "launcher_list": 3,
        "launcher_start": 5,
        "service_tick": 0.5,
        "service_commit": 6,
    },
    50: {
        "widget_tick": 60,
        "widget_redraw": 120,
        "panel_tick": 300,
        "panel_redraw": 750,
        "launcher_list": 200,
        "launcher_start": 10,
        "service_tick": 0.5,
        "service_commit": 250,
    },
}


def workload_name(case, timers):
    return f"{case}/{timers}"


def criterion(case, timers):
    noun = "timer" if timers == 1 else "timers"
    return f"{case.replace('_', ' ')} with {timers} {noun}"


WORKLOADS = {}
for _timers in sorted(BUDGETS_US):
    for _case, _budget in BUDGETS_US[_timers].items():
        WORKLOADS[workload_name(_case, _timers)] = {
            "case": _case,
            "timers": _timers,
            "criterion": criterion(_case, _timers),
            "budget_us": float(_budget),
            "samples": SAMPLES,
            "batch": BATCH,
            "warmup": WARMUP,
        }


def workload_hash():
    definitions = [
        {"name": name, **WORKLOADS[name]} for name in sorted(WORKLOADS)
    ]
    encoded = json.dumps(definitions, sort_keys=True).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


class Invalid(Exception):
    pass


def fail(message):
    raise Invalid(message)


def finite(value, label, minimum=0.0):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        fail(f"{label} must be a number")
    if not -float("inf") < value < float("inf") or value < minimum:
        fail(f"{label} must be finite and >= {minimum}")
    return float(value)


def read_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def write_json(path, value):
    Path(path).write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def validate_raw(report, label="report"):
    if not isinstance(report, dict):
        fail(f"{label} must be an object")
    case = report.get("case")
    timers = report.get("timers")
    if case not in CASES:
        fail(f"{label}.case is invalid")
    if not isinstance(timers, int) or isinstance(timers, bool) or timers < 0:
        fail(f"{label}.timers must be a non-negative integer")
    name = workload_name(case, timers)
    if name not in WORKLOADS:
        fail(f"{label} measures {name}, which is not a declared workload")
    for key in ("samples", "batch", "warmup"):
        value = report.get(key)
        if not isinstance(value, int) or isinstance(value, bool) or value < 0:
            fail(f"{label}.{key} must be a non-negative integer")
    stats = report.get("stats")
    if not isinstance(stats, dict):
        fail(f"{label}.stats must be an object")
    for key in ("median", "p95", "p99"):
        finite(stats.get(key), f"{label}.stats.{key}", 1e-9)
    return report


def validate_aggregate(value, label="aggregate"):
    if not isinstance(value, dict):
        fail(f"{label} must be an object")
    if not isinstance(value.get("method"), int) or value["method"] < 1:
        fail(f"{label}.method must be a positive integer")
    if not isinstance(value.get("workload_hash"), str) or not value["workload_hash"]:
        fail(f"{label}.workload_hash must be a string")
    results = value.get("results")
    if not isinstance(results, list) or not results:
        fail(f"{label}.results must be a non-empty array")
    names = set()
    for index, result in enumerate(results):
        prefix = f"{label}.results[{index}]"
        name = result.get("name")
        if not isinstance(name, str) or not NAME.match(name):
            fail(f"{prefix}.name is invalid")
        if name in names:
            fail(f"{label} has a duplicate metric {name}")
        names.add(name)
        if name not in WORKLOADS:
            fail(f"{prefix}.name is not a declared workload")
        finite(result.get("budget_us"), f"{prefix}.budget_us", 1e-9)
        for key in ("samples", "batch", "warmup"):
            field = result.get(key)
            if not isinstance(field, int) or isinstance(field, bool) or field < 0:
                fail(f"{prefix}.{key} must be a non-negative integer")
        for key in ("median_us", "p95_us", "p99_us"):
            finite(result.get(key), f"{prefix}.{key}", 1e-9)
        for best, worst in (
            ("median_us", "worst_median_us"),
            ("p95_us", "worst_p95_us"),
            ("p99_us", "worst_p99_us"),
        ):
            finite(result.get(worst), f"{prefix}.{worst}", 1e-9)
            if result[worst] < result[best]:
                fail(f"{prefix}.{worst} is below its {best}")
        finite(result.get("noise_percent"), f"{prefix}.noise_percent")
    return value


def validate_floor(value, label="floor"):
    if not isinstance(value, dict):
        fail(f"{label} must be an object")
    if value.get("version") != VERSION:
        fail(f"{label}.version must be {VERSION}")
    if not isinstance(value.get("workload_hash"), str):
        fail(f"{label}.workload_hash must be a string")
    if not isinstance(value.get("metrics"), dict):
        fail(f"{label}.metrics must be an object")
    budgets = value.get("budgets", {})
    if not isinstance(budgets, dict):
        fail(f"{label}.budgets must be an object")
    for name, budget in budgets.items():
        if not NAME.match(name):
            fail(f"{label}.budgets has an invalid name")
        finite(budget, f"{label}.budgets.{name}", 1e-9)
    for name, record in value["metrics"].items():
        if not NAME.match(name):
            fail(f"{label}.metrics has an invalid name")
        if not SHA.match(str(record.get("sha", ""))):
            fail(f"{label}.metrics.{name}.sha must be a full commit sha")
        if not isinstance(record.get("method"), int) or record["method"] < 1:
            fail(f"{label}.metrics.{name}.method must be a positive integer")
        finite(record.get("median_us"), f"{label}.metrics.{name}.median_us", 1e-9)
        finite(record.get("worst_median_us"), f"{label}.metrics.{name}.worst_median_us", 1e-9)
        if record["worst_median_us"] < record["median_us"]:
            fail(f"{label}.metrics.{name}.worst_median_us is below its median_us")
        finite(record.get("budget_us"), f"{label}.metrics.{name}.budget_us", 1e-9)
        for key in ("samples", "batch", "warmup"):
            field = record.get(key)
            if not isinstance(field, int) or isinstance(field, bool) or field < 0:
                fail(f"{label}.metrics.{name}.{key} must be a non-negative integer")
    return value


def empty_floor():
    return {"version": VERSION, "sha": "", "method": 0, "workload_hash": "", "budgets": {}, "metrics": {}}


def read_floor(path):
    if not path:
        return empty_floor()
    if not Path(path).is_file():
        fail(f"floor file not found: {path}")
    return validate_floor(read_json(path), path)


def trusted_budgets(floor):
    budgets = {name: float(value) for name, value in floor.get("budgets", {}).items()}
    for name, record in floor.get("metrics", {}).items():
        budgets[name] = min(budgets.get(name, record["budget_us"]), record["budget_us"])
    return budgets


def aggregate_rounds(rounds):
    """Combine one round of raw reports per workload into best and worst runs."""
    results = []
    for name, workload in WORKLOADS.items():
        values = []
        for reports in rounds:
            matches = [
                report
                for report in reports
                if workload_name(report["case"], report["timers"]) == name
            ]
            if len(matches) != 1:
                fail(f"round does not measure {name} exactly once")
            values.append(matches[0])
        medians = [item["stats"]["median"] for item in values]
        p95s = [item["stats"]["p95"] for item in values]
        p99s = [item["stats"]["p99"] for item in values]
        best = min(medians)
        results.append({
            "name": name,
            "criterion": workload["criterion"],
            "budget_us": workload["budget_us"],
            "samples": values[0]["samples"],
            "batch": values[0]["batch"],
            "warmup": values[0]["warmup"],
            "median_us": best,
            "worst_median_us": max(medians),
            "p95_us": min(p95s),
            "worst_p95_us": max(p95s),
            "p99_us": min(p99s),
            "worst_p99_us": max(p99s),
            "noise_percent": (max(medians) / best - 1.0) * 100.0,
        })
    return validate_aggregate({
        "method": METHOD,
        "workload_hash": workload_hash(),
        "results": results,
    })


RAW_NAME = re.compile(r"^([0-9a-f]{40})-(\d+)-([a-z_]+)-(\d+)\.json$")


def aggregate_dir(raw_dir, out_dir, rounds=3):
    root = Path(raw_dir)
    if not root.is_dir():
        fail(f"raw report directory not found: {raw_dir}")
    groups = {}
    for path in sorted(root.glob("*.json")):
        match = RAW_NAME.match(path.name)
        if not match:
            fail(f"unexpected raw report {path.name}")
        sha, round_text, case, timers_text = match.groups()
        report = validate_raw(read_json(path), path.name)
        if report["case"] != case or report["timers"] != int(timers_text):
            fail(f"{path.name} measures a different workload than its file name")
        workload = WORKLOADS[workload_name(case, int(timers_text))]
        for key in ("samples", "batch", "warmup"):
            if report[key] != workload[key]:
                fail(f"{path.name} uses {key} {report[key]}, expected {workload[key]}")
        groups.setdefault(sha, {}).setdefault(int(round_text), []).append(report)
    if not groups:
        fail(f"no raw reports found in {raw_dir}")
    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    for sha, by_round in groups.items():
        ordered = [by_round.get(number) for number in range(1, rounds + 1)]
        if any(round_reports is None for round_reports in ordered):
            fail(f"{sha} is missing a run")
        if sorted(by_round) != list(range(1, rounds + 1)):
            fail(f"{sha} has unexpected rounds")
        write_json(out / f"{sha}.json", aggregate_rounds(ordered))


def result_map(report):
    return {item["name"]: item for item in report["results"]} if report else {}


def regression(label, value, best, worst, own_best, own_worst):
    bound = worst if worst > 0 else best
    margin = max(bound * FAIL_MARGIN, worst - best, own_worst - own_best)
    if value > bound + margin:
        return {
            "kind": "ceiling",
            "failed": True,
            "note": f"{label} {precise(value)}us is more than {precise(margin)}us over the ceiling's worst run",
        }
    if value > bound + margin / 2.0:
        return {
            "kind": "ceiling",
            "failed": False,
            "note": f"{label} {precise(value)}us is above the ceiling's worst run",
        }
    return None


def compare(head, base=None, floor=None, ceilings=None):
    """Ceilings maps a workload name to its re-measured ceiling result."""
    validate_aggregate(head)
    floor = floor or empty_floor()
    ceilings = ceilings or {}
    after = result_map(head)
    main = result_map(base)
    budgets = trusted_budgets(floor)
    global_findings = []
    if not floor.get("metrics") and not base:
        global_findings.append({
            "kind": "reference",
            "failed": True,
            "note": "no ceiling and no base measurement to compare against",
        })
    if floor.get("method") and head["method"] != floor["method"]:
        global_findings.append({
            "kind": "method",
            "failed": True,
            "note": f"timing method changed from {floor['method']} to {head['method']} against the recorded ceiling",
        })
    if floor.get("workload_hash") and head["workload_hash"] != floor["workload_hash"]:
        global_findings.append({
            "kind": "workload",
            "failed": True,
            "note": "benchmark workload definition changed since the recorded ceiling",
        })
    names = sorted(set(after) | set(main) | set(floor.get("metrics", {})))
    rows = []
    for name in names:
        current = after.get(name)
        ceiling_result = ceilings.get(name)
        compared_with_base = ceiling_result is None and name in main
        if compared_with_base:
            ceiling_result = main[name]
        trusted = budgets.get(name)
        findings = []
        if current and ceiling_result:
            recorded = floor.get("metrics", {}).get(name)
            if recorded and any(
                current.get(key) != recorded.get(key) for key in ("samples", "batch", "warmup")
            ):
                findings.append({
                    "kind": "sampling",
                    "failed": True,
                    "note": "sampling definition differs from the recorded ceiling",
                })
        if current is None:
            findings.append({
                "kind": "missing",
                "failed": True,
                "note": "workload is not measured by this commit",
            })
        else:
            budget = min(trusted, current["budget_us"]) if trusted is not None else current["budget_us"]
            if budget <= 0:
                findings.append({"kind": "budget", "failed": True, "note": "no budget declared"})
            elif current["median_us"] > budget * (1.0 + FAIL_MARGIN):
                judgeable = ceiling_result is not None and ceiling_result["median_us"] <= budget
                findings.append({
                    "kind": "budget",
                    "failed": judgeable,
                    "note": (
                        f"median {precise(current['median_us'])}us exceeds the {precise(budget)}us budget"
                        if judgeable
                        else f"median {precise(current['median_us'])}us exceeds the {precise(budget)}us budget, and so does the ceiling"
                    ),
                })
            if ceiling_result is None:
                findings.append({
                    "kind": "baseline",
                    "failed": False,
                    "note": "no ceiling yet, so only budgets apply",
                })
            else:
                for finding in [
                    regression("median", current["median_us"], ceiling_result["median_us"], ceiling_result["worst_median_us"], current["median_us"], current["worst_median_us"]),
                    regression("p95", current["p95_us"], ceiling_result["p95_us"], ceiling_result["worst_p95_us"], current["p95_us"], current["worst_p95_us"]),
                    regression("p99", current["p99_us"], ceiling_result["p99_us"], ceiling_result["worst_p99_us"], current["p99_us"], current["worst_p99_us"]),
                ]:
                    if finding:
                        findings.append(finding)
                if compared_with_base:
                    findings.append({
                        "kind": "baseline",
                        "failed": False,
                        "note": "no ceiling yet, compared with base",
                    })
        failed = any(item["failed"] for item in findings)
        warned = any(not item["failed"] for item in findings)
        rows.append({
            "name": name,
            "criterion": current["criterion"] if current else "",
            "budget_us": (min(trusted, current["budget_us"]) if trusted is not None else current["budget_us"]) if current else trusted,
            "ceiling_us": ceiling_result["median_us"] if ceiling_result else None,
            "after_us": current["median_us"] if current else None,
            "after_p95_us": current["p95_us"] if current else None,
            "after_p99_us": current["p99_us"] if current else None,
            "noise_percent": current["noise_percent"] if current else None,
            "change": (current["median_us"] / ceiling_result["median_us"] - 1.0) * 100.0 if current and ceiling_result else None,
            "findings": findings,
            "status": "fail" if failed else "warn" if warned else "ok" if ceiling_result else "new",
        })
    return {
        "rows": rows,
        "global_findings": global_findings,
        "failed": any(item["failed"] for item in global_findings)
        or any(row["status"] == "fail" for row in rows),
    }


def precise(value):
    if value is None:
        return "n/a"
    if value < 1:
        return f"{value:.3f}"
    return f"{value:.1f}" if value < 1000 else f"{value:.0f}"


def microseconds(value):
    return "n/a" if value is None else f"{precise(value)}us"


def signed(value):
    return "n/a" if value is None else f"{value:+.1f}%"


def markdown(comparison):
    rows = comparison["rows"]
    global_findings = comparison.get("global_findings", [])
    failures = sum(row["status"] == "fail" for row in rows)
    warnings = sum(row["status"] == "warn" for row in rows)
    if any(item["failed"] for item in global_findings) and failures == 0:
        summary = "❌ The recorded workload definition no longer matches this commit."
    elif failures:
        summary = f"❌ {failures} of {len(rows)} workloads failed the performance gate."
    elif warnings:
        summary = f"⚠️ {warnings} of {len(rows)} workloads are close to a ceiling or budget."
    else:
        summary = f"✅ All {len(rows)} workloads are within their ceilings and budgets."
    notes = [f"- {item['note']}" for item in global_findings]
    output = [
        COMMENT_MARKER,
        "### Performance audit",
        "",
        summary,
    ]
    if notes:
        output.extend(["", *notes])
    output.extend([
        "",
        "| Workload | Budget | Ceiling | This PR | Tail (p95 / p99) | vs ceiling | Status |",
        "| :------- | -----: | ------: | ------: | ---------------: | ---------: | :----- |",
    ])
    icons = {"fail": "❌", "warn": "⚠️", "new": "🆕", "ok": "✅"}
    for row in rows:
        criterion_text = row["criterion"].replace("\\", "\\\\").replace("|", "\\|").replace("\n", " ")
        criterion_text = f"<br><sub>{criterion_text}</sub>" if criterion_text else ""
        notes_text = "; ".join(item["note"] for item in row["findings"])
        icon = icons[row["status"]]
        status = f"{icon} {notes_text}" if notes_text else icon
        tail = f"{precise(row['after_p95_us'])} / {precise(row['after_p99_us'])}" if row["after_us"] is not None else "n/a"
        output.append(
            f"| `{row['name']}`{criterion_text} | {microseconds(row['budget_us'])} | "
            f"{microseconds(row['ceiling_us'])} | {microseconds(row['after_us'])} | {tail} | "
            f"{signed(row['change'])} | {status} |"
        )
    output.extend([
        "",
        "Every workload is the best of three runs with warmup and repeated samples. "
        "A workload fails when its best median, p95, or p99 exceeds the ceiling's worst run "
        "by more than 5% or either side's spread between rounds, whichever is larger, "
        "Budgets can only be tightened. Ceilings come from the `floors` branch and are "
        "re-measured beside the head result in the same session.",
        "",
    ])
    return "\n".join(output)


def record_floor(previous, head, sha, now, ceilings=None):
    """Record ceilings from a head measurement made beside the old ceilings.

    ceilings maps a commit sha to its aggregate report re-measured in the same
    session. A record only moves when the head's worst run beats the recorded
    ceiling's re-measured best run, which keeps a noisy run from raising the
    ceiling. Budgets only tighten.
    """
    validate_aggregate(head)
    previous = previous or empty_floor()
    if not SHA.match(sha):
        fail("--sha must be a full commit sha")
    ceilings = ceilings or {}
    budgets = dict(previous.get("budgets", {}))
    metrics = {}
    for result in head["results"]:
        name = result["name"]
        old = previous.get("metrics", {}).get(name)
        budget = min(
            value
            for value in [budgets.get(name), old["budget_us"] if old else None, result["budget_us"]]
            if value is not None
        )
        budgets[name] = budget
        anchor = None
        if old:
            anchor_report = ceilings.get(old["sha"])
            if anchor_report:
                anchor = result_map(anchor_report).get(name)
        keep_old = bool(
            old
            and old.get("method") == head["method"]
            and all(old.get(key) == result[key] for key in ("samples", "batch", "warmup"))
            and result["worst_median_us"] >= (anchor["median_us"] if anchor else old["median_us"])
        )
        if keep_old:
            metrics[name] = {**old, "budget_us": budget}
        else:
            metrics[name] = {
                "sha": sha,
                "method": head["method"],
                "samples": result["samples"],
                "batch": result["batch"],
                "warmup": result["warmup"],
                "median_us": result["median_us"],
                "worst_median_us": result["worst_median_us"],
                "budget_us": budget,
                "updated_at": now,
            }
    return validate_floor({
        "version": VERSION,
        "sha": sha,
        "method": head["method"],
        "workload_hash": head["workload_hash"],
        "budgets": budgets,
        "metrics": metrics,
    })


def load_ceilings(floor, ceiling_dir):
    ceilings = {}
    if not ceiling_dir:
        return ceilings, []
    missing = []
    for name, record in floor.get("metrics", {}).items():
        path = Path(ceiling_dir) / f"{record['sha']}.json"
        if not path.is_file():
            if name not in missing:
                missing.append(name)
            continue
        report = validate_aggregate(read_json(path), str(path))
        result = result_map(report).get(name)
        if result:
            ceilings[name] = result
        elif name not in missing:
            missing.append(name)
    return ceilings, missing


def load_ceiling_reports(ceiling_dir):
    reports = {}
    if not ceiling_dir:
        return reports
    for path in sorted(Path(ceiling_dir).glob("*.json")):
        sha = path.stem
        if SHA.match(sha):
            reports[sha] = validate_aggregate(read_json(path), str(path))
    return reports


def parse_args(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    bootstrap = commands.add_parser("bootstrap")
    bootstrap.add_argument("--out", required=True)
    plan = commands.add_parser("plan")
    plan.add_argument("--head", required=True)
    plan.add_argument("--base")
    plan.add_argument("--floor")
    plan.add_argument("--kind", choices=("pull_request", "push"), required=True)
    plan.add_argument("--out", required=True)
    group = commands.add_parser("aggregate")
    group.add_argument("--dir", required=True)
    group.add_argument("--out", required=True)
    group.add_argument("--rounds", type=int, default=3)
    compare_command = commands.add_parser("compare")
    compare_command.add_argument("--head", required=True)
    compare_command.add_argument("--base")
    compare_command.add_argument("--ceiling-dir")
    compare_command.add_argument("--floor")
    compare_command.add_argument("--comment", required=True)
    compare_command.add_argument("--result", required=True)
    record = commands.add_parser("record")
    record.add_argument("--floor")
    record.add_argument("--head", required=True)
    record.add_argument("--sha", required=True)
    record.add_argument("--ceilings")
    record.add_argument("--out", required=True)
    return parser.parse_args(argv)


def main(argv=None):
    args = parse_args(sys.argv[1:] if argv is None else argv)
    if args.command == "bootstrap":
        write_json(args.out, empty_floor())
        return 0
    if args.command == "plan":
        if not SHA.match(args.head):
            fail("--head must be a full commit sha")
        floor = read_floor(args.floor)
        refs = sorted(
            {
                value
                for value in [args.base, *[r["sha"] for r in floor.get("metrics", {}).values()]]
                if value and SHA.match(value)
            }
            - {args.head}
        )
        write_json(args.out, {
            "kind": args.kind,
            "head_sha": args.head,
            "base_sha": args.base,
            "floor_sha": floor.get("sha") or None,
            "floor": {name: record["sha"] for name, record in floor.get("metrics", {}).items()},
            "budgets": trusted_budgets(floor),
        })
        for sha in refs:
            print(sha)
        return 0
    if args.command == "aggregate":
        aggregate_dir(args.dir, args.out, args.rounds)
        return 0
    if args.command == "compare":
        head = validate_aggregate(read_json(args.head), "head")
        base = validate_aggregate(read_json(args.base), "base") if args.base else None
        floor = read_floor(args.floor)
        ceilings, missing = load_ceilings(floor, args.ceiling_dir)
        comparison = compare(head, base, floor, ceilings)
        if args.ceiling_dir and missing:
            comparison["global_findings"].append({
                "kind": "ceiling",
                "failed": True,
                "note": f"missing re-measured ceiling for {', '.join(missing[:3])}",
            })
            comparison["failed"] = True
        Path(args.comment).write_text(markdown(comparison), encoding="utf-8")
        Path(args.result).write_text("fail\n" if comparison["failed"] else "pass\n", encoding="utf-8")
        return 1 if comparison["failed"] else 0
    if args.command == "record":
        previous = read_floor(args.floor)
        head = validate_aggregate(read_json(args.head), "head")
        ceilings = load_ceiling_reports(args.ceilings)
        now = datetime.now(timezone.utc).isoformat()
        write_json(args.out, record_floor(previous, head, args.sha, now, ceilings))
        return 0
    return 2


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Invalid, OSError, ValueError, KeyError, json.JSONDecodeError) as error:
        print(f"performance: {error}", file=sys.stderr)
        sys.exit(2)
