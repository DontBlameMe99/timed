#!/usr/bin/env python3
"""Tests for performance.py. Run with discovery from the repository root:

python3 -m unittest discover -s .github/scripts -p 'performance_test.py'
"""

import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

import performance


def result(name, **changes):
    workload = performance.WORKLOADS[name]
    median = changes.pop("median_us", workload["budget_us"] / 10.0)
    value = {
        "name": name,
        "criterion": workload["criterion"],
        "budget_us": workload["budget_us"],
        "samples": workload["samples"],
        "batch": workload["batch"],
        "warmup": workload["warmup"],
        "median_us": median,
        "worst_median_us": changes.pop("worst_median_us", median * 1.1),
        "p95_us": changes.pop("p95_us", median * 1.2),
        "worst_p95_us": changes.pop("worst_p95_us", median * 1.3),
        "p99_us": changes.pop("p99_us", median * 1.4),
        "worst_p99_us": changes.pop("worst_p99_us", median * 1.5),
        "noise_percent": 10.0,
    }
    value.update(changes)
    return value


def aggregate(overrides=None, names=None):
    overrides = overrides or {}
    selected = names or list(performance.WORKLOADS)
    return performance.validate_aggregate({
        "method": performance.METHOD,
        "workload_hash": performance.workload_hash(),
        "results": [result(name, **overrides.get(name, {})) for name in selected],
    })


def floor_with(records, budgets=None):
    return performance.validate_floor({
        "version": performance.VERSION,
        "sha": "f" * 40,
        "method": performance.METHOD,
        "workload_hash": performance.workload_hash(),
        "budgets": budgets or {},
        "metrics": records,
    })


def record(name, sha, **changes):
    value = result(name, **changes)
    return {
        "sha": sha,
        "method": performance.METHOD,
        "samples": value["samples"],
        "batch": value["batch"],
        "warmup": value["warmup"],
        "median_us": value["median_us"],
        "worst_median_us": value["worst_median_us"],
        "budget_us": value["budget_us"],
        "updated_at": "2026-01-01T00:00:00+00:00",
    }


def row(comparison, name):
    return next(item for item in comparison["rows"] if item["name"] == name)


def raw_report(case, timers, median):
    return {
        "case": case,
        "timers": timers,
        "samples": performance.SAMPLES,
        "batch": performance.BATCH,
        "warmup": performance.WARMUP,
        "stats": {"median": median, "p95": median * 1.2, "p99": median * 1.4},
    }


class AggregateTests(unittest.TestCase):
    def test_best_and_worst_across_rounds(self):
        def one_round(scale):
            return [
                raw_report(w["case"], w["timers"], w["budget_us"] / 10.0 * scale)
                for w in performance.WORKLOADS.values()
            ]

        combined = performance.aggregate_rounds([one_round(1.2), one_round(1.0), one_round(1.4)])
        first = combined["results"][0]
        self.assertAlmostEqual(first["median_us"], first["budget_us"] / 10.0)
        self.assertAlmostEqual(first["worst_median_us"], first["budget_us"] / 10.0 * 1.4)
        self.assertAlmostEqual(first["noise_percent"], 40.0)

    def write_raw(self, directory, sha, rounds_to_skip=(), tamper=None):
        for round_number, scale in ((1, 1.0), (2, 1.1), (3, 1.2)):
            if round_number in rounds_to_skip:
                continue
            for workload in performance.WORKLOADS.values():
                report = raw_report(
                    workload["case"], workload["timers"], workload["budget_us"] / 10.0 * scale
                )
                if tamper:
                    tamper(round_number, workload, report)
                name = f"{sha}-{round_number}-{workload['case']}-{workload['timers']}.json"
                (directory / name).write_text(json.dumps(report), encoding="utf-8")

    def test_aggregate_dir(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.write_raw(root, "a" * 40)
            performance.aggregate_dir(root, root / "out")
            combined = performance.read_json(root / "out" / ("a" * 40 + ".json"))
            self.assertEqual(len(combined["results"]), len(performance.WORKLOADS))

    def test_aggregate_dir_missing_round_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            self.write_raw(root, "a" * 40, rounds_to_skip=(3,))
            with self.assertRaises(performance.Invalid):
                performance.aggregate_dir(root, root / "out")

    def test_aggregate_dir_wrong_sampling_fails(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)

            def tamper(round_number, workload, report):
                if round_number == 1 and workload["case"] == "widget_tick":
                    report["samples"] = 5

            self.write_raw(root, "a" * 40, tamper=tamper)
            with self.assertRaises(performance.Invalid):
                performance.aggregate_dir(root, root / "out")


class CompareTests(unittest.TestCase):
    def test_within_ceiling_passes(self):
        name = "panel_tick/50"
        head = aggregate()
        ceilings = {name: result(name)}
        comparison = performance.compare(head, floor=floor_with({name: record(name, "b" * 40)}), ceilings=ceilings)
        self.assertFalse(comparison["failed"])
        self.assertEqual(row(comparison, name)["status"], "ok")

    def test_over_budget_fails(self):
        name = "widget_tick/50"
        head = aggregate({name: {"median_us": 70.0, "worst_median_us": 77.0}})
        comparison = performance.compare(head, floor=floor_with({name: record(name, "b" * 40)}), ceilings={name: result(name)})
        self.assertTrue(comparison["failed"])
        kinds = [item["kind"] for item in row(comparison, name)["findings"]]
        self.assertIn("budget", kinds)

    def test_regression_over_margin_fails(self):
        name = "widget_tick/50"
        ceiling = result(name, median_us=20.0, worst_median_us=22.0)
        head = aggregate({name: {"median_us": 30.0, "worst_median_us": 33.0}})
        comparison = performance.compare(head, floor=floor_with({name: record(name, "b" * 40)}), ceilings={name: ceiling})
        self.assertTrue(comparison["failed"])
        self.assertEqual(row(comparison, name)["status"], "fail")

    def test_regression_at_half_margin_warns(self):
        name = "widget_tick/50"
        ceiling = result(name, median_us=20.0, worst_median_us=22.0)
        head = aggregate({name: {"median_us": 23.5, "worst_median_us": 25.0, "p95_us": 24.0, "worst_p95_us": 25.0, "p99_us": 28.0, "worst_p99_us": 29.0}})
        comparison = performance.compare(head, floor=floor_with({name: record(name, "b" * 40)}), ceilings={name: ceiling})
        self.assertFalse(comparison["failed"])
        self.assertEqual(row(comparison, name)["status"], "warn")

    def test_tiny_workload_still_compared_with_ceiling(self):
        name = "widget_tick/0"
        ceiling = result(name, median_us=0.2, worst_median_us=0.22)
        head = aggregate({name: {"median_us": 0.3, "worst_median_us": 0.33}})
        comparison = performance.compare(head, floor=floor_with({name: record(name, "b" * 40)}), ceilings={name: ceiling})
        self.assertTrue(comparison["failed"])
        kinds = [item["kind"] for item in row(comparison, name)["findings"]]
        self.assertIn("ceiling", kinds)

    def test_raised_budget_stays_inert(self):
        name = "widget_tick/50"
        head = aggregate({name: {"budget_us": 120.0, "median_us": 70.0, "worst_median_us": 77.0}})
        floor = floor_with({name: record(name, "b" * 40)}, budgets={name: 30.0})
        comparison = performance.compare(head, floor=floor, ceilings={name: result(name)})
        self.assertTrue(comparison["failed"])
        kinds = [item["kind"] for item in row(comparison, name)["findings"]]
        self.assertIn("budget", kinds)
        self.assertNotIn("loosened", kinds)
        self.assertEqual(row(comparison, name)["budget_us"], 30.0)

    def test_no_ceiling_and_no_base_fails(self):
        comparison = performance.compare(aggregate())
        self.assertTrue(comparison["failed"])
        self.assertEqual(comparison["global_findings"][0]["kind"], "reference")

    def test_markdown_has_marker_and_summary(self):
        comparison = performance.compare(aggregate(), base=aggregate())
        text = performance.markdown(comparison)
        self.assertTrue(text.startswith(performance.COMMENT_MARKER))
        self.assertIn("Performance audit", text)


class RecordTests(unittest.TestCase):
    def test_first_record_uses_declared_budgets(self):
        floor = performance.record_floor(performance.empty_floor(), aggregate(), "a" * 40, "now")
        self.assertEqual(floor["metrics"]["widget_tick/50"]["sha"], "a" * 40)
        self.assertEqual(floor["budgets"]["widget_tick/50"], 60.0)

    def test_record_keeps_ceiling_head_did_not_beat(self):
        name = "widget_tick/50"
        previous = floor_with({name: record(name, "b" * 40, median_us=10.0, worst_median_us=11.0)})
        ceilings = {"b" * 40: aggregate({name: {"median_us": 12.0, "worst_median_us": 13.0}})}
        head = aggregate({name: {"median_us": 12.0, "worst_median_us": 13.0}})
        floor = performance.record_floor(previous, head, "a" * 40, "now", ceilings)
        self.assertEqual(floor["metrics"][name]["sha"], "b" * 40)

    def test_record_moves_ceiling_head_beat(self):
        name = "widget_tick/50"
        previous = floor_with({name: record(name, "b" * 40, median_us=10.0, worst_median_us=11.0)})
        ceilings = {"b" * 40: aggregate({name: {"median_us": 12.0, "worst_median_us": 13.0}})}
        head = aggregate({name: {"median_us": 10.0, "worst_median_us": 11.0}})
        floor = performance.record_floor(previous, head, "a" * 40, "now", ceilings)
        self.assertEqual(floor["metrics"][name]["sha"], "a" * 40)

    def test_record_keeps_ceiling_without_anchor(self):
        name = "widget_tick/50"
        previous = floor_with({name: record(name, "b" * 40, median_us=10.0, worst_median_us=11.0)})
        head = aggregate({name: {"median_us": 8.0, "worst_median_us": 9.0}})
        floor = performance.record_floor(previous, head, "a" * 40, "now")
        self.assertEqual(floor["metrics"][name]["sha"], "b" * 40)

    def test_record_only_tightens_budgets(self):
        name = "widget_tick/50"
        previous = floor_with({}, budgets={name: 40.0})
        floor = performance.record_floor(previous, aggregate(), "a" * 40, "now")
        self.assertEqual(floor["budgets"][name], 40.0)
        self.assertEqual(floor["metrics"][name]["budget_us"], 40.0)


class PlanTests(unittest.TestCase):
    def test_plan_prints_base_and_ceiling_shas(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            floor_path = root / "floor.json"
            performance.write_json(floor_path, floor_with({"widget_tick/50": record("widget_tick/50", "b" * 40)}))
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                rc = performance.main([
                    "plan",
                    "--head", "a" * 40,
                    "--base", "c" * 40,
                    "--floor", str(floor_path),
                    "--kind", "pull_request",
                    "--out", str(root / "meta.json"),
                ])
            self.assertEqual(rc, 0)
            self.assertEqual(output.getvalue().split(), ["b" * 40, "c" * 40])
            meta = performance.read_json(root / "meta.json")
            self.assertEqual(meta["floor"], {"widget_tick/50": "b" * 40})

    def test_validate_floor_rejects_wrong_version(self):
        with self.assertRaises(performance.Invalid):
            performance.validate_floor({"version": 99, "workload_hash": "", "metrics": {}, "budgets": {}})


if __name__ == "__main__":
    unittest.main()
